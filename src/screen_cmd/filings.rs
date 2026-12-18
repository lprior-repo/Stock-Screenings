//! Bind parsed text to successful, indexed receipts, never to ticker text alone.
mod corroboration;
use super::*;
use screener::{
    dossier::filing,
    model::{AttemptState, Dataset},
};
use serde_json::Value;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Counts {
    pub(super) indexed: usize,
    pub(super) parsed: usize,
    pub(super) flagged: usize,
    pub(super) missing: usize,
    pub(super) failed: usize,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Coverage {
    pub(super) annual: Counts,
    pub(super) current: Counts,
    pub(super) index_complete: bool,
}

#[derive(Default, Serialize)]
pub(super) struct Review {
    pub(super) blockers: BTreeSet<String>,
    documents: Vec<Value>,
    coverage: Coverage,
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

pub(super) fn review(
    store: &Store,
    s: &Snapshot,
    dir: &Path,
    full: bool,
) -> Result<BTreeMap<String, Review>> {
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
            Dataset::AnnualReport
                | Dataset::AnnualReportAmendment
                | Dataset::CurrentReport
                | Dataset::SecFilingDetail
                | Dataset::SecFilingDirectory
                | Dataset::SecFilingBundle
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
        review.coverage.index_complete = issuer.filing_history_complete == Some(true);
        if !review.coverage.index_complete {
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
            if current && f.filing_date < since {
                continue;
            }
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
            let required = current || full || latest.is_some_and(|d| &f.filing_date >= d);
            // Preserve indexed warnings even if acquisition or text parsing fails.
            if current {
                review.index_events(f);
            }
            let counts = if current {
                &mut review.coverage.current
            } else {
                &mut review.coverage.annual
            };
            counts.indexed = counts.indexed.saturating_add(1);
            let Some(payload) = entries.get(&(id, &dataset, source.as_str())) else {
                counts.missing = counts.missing.saturating_add(1);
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
            let bytes = store.payload_bytes(&payload.hash)?;
            let parsed = filing::parse(
                &bytes,
                Some(&f.form),
                Some(cik),
                f.items.as_deref().filter(|_| current),
            );
            let mut report = match parsed {
                Ok(v) => v,
                Err(e) => {
                    counts.failed = counts.failed.saturating_add(1);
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
            counts.parsed = counts.parsed.saturating_add(1);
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
                for item in &report.items {
                    review.event(&f.accession, &item.item);
                }
            }
            let folder = source
                .rsplit_once('/')
                .ok_or_else(|| Error::Integrity("SEC path".into()))?
                .0;
            let lookup = |dataset: &Dataset, filename: &str| {
                entries
                    .get(&(id, dataset, format!("{folder}/{filename}").as_str()))
                    .copied()
            };
            let evidence = corroboration::Evidence {
                primary: payload,
                detail: lookup(
                    &Dataset::SecFilingDetail,
                    &format!("{}-index.json", f.accession),
                ),
                directory: lookup(&Dataset::SecFilingDirectory, "index.json"),
                bundle: lookup(&Dataset::SecFilingBundle, &format!("{}.zip", f.accession)),
            };
            let original_issues = report.issues.clone();
            let verification = evidence.check(store, f, cik, &mut report, &bytes, full)?;
            if !report.issues.is_empty() {
                let counts = if current {
                    &mut review.coverage.current
                } else {
                    &mut review.coverage.annual
                };
                counts.flagged = counts.flagged.saturating_add(1);
                review.blockers.insert(format!(
                    "{} {} parsing requires review",
                    f.form, f.accession
                ));
            }
            let original = cited_original(&issuer.filings, f, &report);
            let mut graphics = Vec::new();
            if report
                .issues
                .iter()
                .any(|s| s.ends_with("exhibit text unavailable"))
            {
                for (name, image) in corroboration::images(&bytes) {
                    let hash = model::sha256(&image);
                    let folder = dir.join("graphics");
                    fs::create_dir_all(&folder)?;
                    if written.insert(hash.clone()) {
                        super::super::write_atomic(&folder.join(format!("{hash}.jpg")), &image)?;
                    }
                    graphics
                        .push(json!({"filename":name,"sha256":hash,"status":"unverified_graphic"}));
                }
            }
            let bytes = serde_json::to_vec_pretty(&report)?;
            let hash = model::sha256(&bytes);
            if written.insert(hash.clone()) {
                super::super::write_atomic(&dir.join(format!("{hash}.json")), &bytes)?;
            }
            review.documents.push(json!({"filing":f,"source":payload,"cited_original":original,"review_images":graphics,"original_issues":original_issues,"corroboration":verification,"parsed_sha256":hash,
                "items":report.items.iter().map(|i|&i.item).collect::<Vec<_>>(),"alerts":report.alerts,"issues":report.issues,
                "inline_facts":report.inline_xbrl.as_ref().map(|d|d.facts.len()),"attachments":report.attachments.len()}));
        }
        reviews.insert(id.clone(), review);
    }
    save(dir, "index.json", &reviews)?;
    Ok(reviews)
}

/// Resolve only a unique indexed same-issuer original explicitly cited by
/// filing date. Keep an inconsistent XBRL amendment flag as a blocking issue.
fn cited_original<'a>(
    filings: &'a [model::FilingEvidence],
    f: &model::FilingEvidence,
    report: &filing::Filing,
) -> Option<&'a str> {
    if f.form != "8-K/A"
        || f.report_date.is_none()
        || f.items.as_deref().is_none_or(str::is_empty)
        || !report.amendment
    {
        return None;
    }
    let fmt = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?;
    let mut originals = filings.iter().filter(|orig| {
        if orig.form != "8-K"
            || orig.filing_date >= f.filing_date
            || orig.report_date != f.report_date
            || orig.items != f.items
        {
            return false;
        }
        let Ok(d) = time::Date::parse(&orig.filing_date, &fmt) else {
            return false;
        };
        let citation = format!("Form 8-K filed on {} {}, {}", d.month(), d.day(), d.year());
        report
            .lines
            .iter()
            .any(|s| s.contains(&citation) && s.contains("Original Form 8-K"))
    });
    let original = originals.next()?;
    originals
        .next()
        .is_none()
        .then_some(original.accession.as_str())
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
