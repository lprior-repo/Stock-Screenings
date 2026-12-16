//! Bind parsed text to successful, indexed receipts, never to ticker text alone.
use super::*;
use screener::{
    dossier::filing,
    model::{AttemptState, Dataset},
};
use serde_json::Value;

#[derive(Default, Serialize)]
pub(super) struct Review {
    pub(super) blockers: BTreeSet<String>,
    documents: Vec<Value>,
}

impl Review {
    fn event(&mut self, accession: &str, code: &str) {
        match code {
            "4.02" => {
                self.blockers.insert(format!(
                    "{accession} non-reliance notice requires reconciliation"
                ));
            }
            "1.03" | "1.05" | "2.04" | "2.06" | "3.01" | "4.01" => {
                self.blockers
                    .insert(format!("{accession} material event {code} requires review"));
            }
            _ => {}
        }
    }

    fn index_events(&mut self, f: &model::FilingEvidence) {
        if f.non_reliance {
            self.event(&f.accession, "4.02");
        }
        for code in f.items.as_deref().unwrap_or_default().split(',') {
            self.event(&f.accession, code.trim());
        }
    }
}

pub(super) fn review(store: &Store, s: &Snapshot, dir: &Path) -> Result<BTreeMap<String, Review>> {
    fs::create_dir(dir)?;
    let since = sources::current_report_since(&s.as_of)?;
    let mut reviews = BTreeMap::new();
    let successful = s
        .attempts
        .iter()
        .filter(|a| a.state == AttemptState::Success)
        .filter_map(|a| {
            Some((
                a.subject.as_ref()?,
                &a.dataset,
                &a.source,
                a.payload_hash.as_ref()?,
            ))
        })
        .collect::<BTreeSet<_>>();
    let mut entries = BTreeMap::new();
    for p in &s.payloads {
        if matches!(
            p.dataset,
            Dataset::AnnualReport | Dataset::AnnualReportAmendment | Dataset::CurrentReport
        ) && let Some(subject) = p.subject.as_ref()
            && successful.contains(&(subject, &p.dataset, &p.source, &p.hash))
        {
            let key = (
                subject,
                &p.dataset,
                p.source.strip_prefix("synthetic:").unwrap_or(&p.source),
            );
            if entries
                .insert(key, p)
                .is_some_and(|previous| previous.hash != p.hash)
            {
                return Err(Error::Integrity(
                    "multiple bodies for a single filing".into(),
                ));
            }
        }
    }
    let mut written = BTreeSet::new();
    for issuer in &s.issuers {
        let mut review = Review::default();
        let id = &issuer.id;
        let cik = issuer.cik.as_deref().unwrap_or_default();
        let latest = issuer
            .filings
            .iter()
            .filter(|f| matches!(f.form.as_str(), "10-K" | "10-KT") && f.filing_date <= s.as_of)
            .map(|f| &f.filing_date)
            .max();
        if latest.is_none() {
            review.blockers.insert("no indexed 10-K available".into());
        }
        if issuer.filing_history_complete != Some(true) {
            review
                .blockers
                .insert("SEC filing history incomplete".into());
        }
        for f in issuer
            .filings
            .iter()
            .filter(|f| filing::supported(&f.form) && f.filing_date <= s.as_of)
        {
            let current = f.form.starts_with("8-");
            let dataset = if current {
                Dataset::CurrentReport
            } else if f.amended_annual {
                Dataset::AnnualReportAmendment
            } else {
                Dataset::AnnualReport
            };
            let name = if current {
                format!("{}.txt", f.accession)
            } else {
                f.primary_document.clone()
            };
            let source = format!(
                "sec/Archives/edgar/data/{}/{}/{name}",
                cik.trim_start_matches('0'),
                f.accession.replace('-', "")
            );
            let required = if current {
                f.filing_date >= since
            } else {
                latest.is_some_and(|d| &f.filing_date >= d)
            };
            // Preserve indexed warnings even if acquisition or text parsing fails.
            if current && required {
                review.index_events(f);
            }
            let Some(payload) = entries.get(&(id, &dataset, source.as_str())) else {
                if required {
                    review
                        .blockers
                        .insert(format!("{} {} document unavailable", f.form, f.accession));
                    review
                        .documents
                        .push(json!({"filing":f,"status":"missing"}));
                }
                continue;
            };
            let parsed = filing::parse(
                &store.payload_bytes(&payload.hash)?,
                Some(&f.form),
                Some(cik),
                f.items.as_deref().filter(|_| current),
            );
            let mut report = match parsed {
                Ok(v) => v,
                Err(e) => {
                    review
                        .blockers
                        .insert(format!("{} {} parse failed", f.form, f.accession));
                    review
                        .documents
                        .push(json!({"filing":f,"source":payload,"error":e.to_string()}));
                    continue;
                }
            };
            if let Some(expected) = &f.report_date
                && report.report_period_end.as_ref() != Some(expected)
            {
                report
                    .issues
                    .insert("report period missing or inconsistent with SEC index".into());
            }
            if current {
                if report.accession.as_ref() != Some(&f.accession)
                    || report.filename.as_ref() != Some(&f.primary_document)
                {
                    report
                        .issues
                        .insert("submission accession or primary filename mismatch".into());
                }
                if f.items.as_deref().is_none_or(str::is_empty) {
                    report.issues.insert("8-K item metadata missing".into());
                }
                review.index_events(f);
                for item in &report.items {
                    review.event(&f.accession, &item.item);
                }
            }
            if !report.issues.is_empty() {
                review.blockers.insert(format!(
                    "{} {} parsing requires review",
                    f.form, f.accession
                ));
            }
            let bytes = serde_json::to_vec_pretty(&report)?;
            let hash = model::sha256(&bytes);
            if written.insert(hash.clone()) {
                super::super::write_atomic(&dir.join(format!("{hash}.json")), &bytes)?;
            }
            review.documents.push(json!({"filing":f,"source":payload,"parsed_sha256":hash,
                "items":report.items.iter().map(|i|&i.item).collect::<Vec<_>>(),"alerts":report.alerts,"issues":report.issues,
                "inline_facts":report.inline_xbrl.as_ref().map(|d|d.facts.len()),"attachments":report.attachments.len()}));
        }
        reviews.insert(id.clone(), review);
    }
    save(dir, "index.json", &reviews)?;
    Ok(reviews)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_preserves_material_events_without_primary_text() {
        let mut review = Review::default();
        review.index_events(&model::FilingEvidence {
            form: "8-K/A".into(),
            accession: "ref".into(),
            filing_date: "2026-01-01".into(),
            report_date: None,
            primary_document: "missing.htm".into(),
            items: Some("2.02, 4.02, 1.03".into()),
            amended_annual: false,
            non_reliance: false,
        });
        assert!(
            review
                .blockers
                .contains("ref non-reliance notice requires reconciliation")
        );
        assert!(
            review
                .blockers
                .contains("ref material event 1.03 requires review")
        );
        assert_eq!(review.blockers.len(), 2);
    }
}
