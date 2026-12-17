//! Check the accession's own SEC records against the issuer index and the
//! actual submitted files. A count variance remains explicit after verification.
use super::*;
use screener::dossier::ixbrl;
use screener::model::{FilingEvidence, PayloadRef};
use std::io::{Cursor, Read};

#[derive(Serialize)]
pub(super) struct Evidence<'a> {
    pub detail: Option<&'a PayloadRef>,
    pub directory: Option<&'a PayloadRef>,
    pub bundle: Option<&'a PayloadRef>,
}

fn inventory(report: &filing::Filing) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::from([report.filename.clone()?]);
    for attachment in &report.attachments {
        let name = attachment.filename.as_ref()?;
        if name.is_empty() || !names.insert(name.clone()) {
            return None;
        }
    }
    Some(names)
}

fn same_directory(
    data: &Value,
    detail: &Value,
    folder: &str,
    acc: &str,
    names: &BTreeSet<String>,
) -> Option<bool> {
    if data.pointer("/directory/name")?.as_str()? != folder {
        return Some(false);
    }
    let mut found = BTreeSet::new();
    for row in data.pointer("/directory/item")?.as_array()? {
        if !found.insert(row.get("name")?.as_str()?.to_owned()) {
            return Some(false);
        }
    }
    if !found.contains(&format!("{acc}.txt")) {
        return Some(false);
    }
    for suffix in [
        ".txt",
        ".zip",
        "-index.htm",
        "-index.html",
        "-index-headers.html",
        "-index.json",
    ] {
        found.remove(&format!("{acc}{suffix}"));
    }
    if &found != names {
        return Some(false);
    }
    for row in detail
        .pointer("/filingDocs/format-files/files")?
        .as_array()?
    {
        let name = row.get("doc")?.as_str()?;
        if name != format!("{acc}.txt") && name != format!("{acc}.zip") && !names.contains(name) {
            return Some(false);
        }
    }
    for row in detail.pointer("/filingDocs/data-files/files")?.as_array()? {
        if !names.contains(row.pointer("/file/doc")?.as_str()?) {
            return Some(false);
        }
    }
    Some(true)
}

fn same_submission(
    package: &[u8],
    acc: &str,
    names: &BTreeSet<String>,
    submission: &[u8],
) -> Option<bool> {
    let mut zip = zip::ZipArchive::new(Cursor::new(package)).ok()?;
    let mut entries = zip.file_names().map(String::from).collect::<BTreeSet<_>>();
    if entries.len() != zip.len() {
        return Some(false);
    }
    let text = format!("{acc}.txt");
    for name in [
        &text,
        &format!("{acc}-index.htm"),
        &format!("{acc}-index.json"),
    ] {
        entries.remove(name);
    }
    if &entries != names {
        return Some(false);
    }
    let file = zip.by_name(&text).ok()?;
    let limit = model::MAX_PAYLOAD_BYTES;
    if file.size() > limit {
        return Some(false);
    }
    let mut raw = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut raw)
        .ok()?;
    let lf = |bytes: &[u8]| {
        bytes
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                (*b != b'\r' || bytes.get(i.saturating_add(1)) != Some(&b'\n')).then_some(*b)
            })
            .collect::<Vec<_>>()
    };
    Some(u64::try_from(raw.len()).ok()? <= limit && lf(&raw) == lf(submission))
}

// A narrow cover-only exhibit list. Unrecognized rows, links or external
// exhibits must still trigger manual review.
fn cover_list(lines: &[String]) -> bool {
    let mut rows = lines.iter().map(|s| s.as_str());
    rows.next() == Some("(d) Exhibit")
        && rows.next() == Some("Exhibit No. | | Description of Exhibit")
        && rows.next()
            == Some(
                "101 | | Pursuant to Rule 406 of Regulation S-T, the cover page is formatted in Inline XBRL (Inline eXtensible Business Reporting Language).",
            )
        && rows.next()
            == Some(
                "104 | | Cover Page Interactive Data File (embedded within the Inline XBRL document and included in Exhibit 101).",
            )
        && rows.next().is_none_or(|s| s.parse::<u16>().is_ok())
        && rows.next().is_none()
}

fn cover_only(report: &filing::Filing) -> bool {
    let mut items = report.items.iter().filter(|item| item.item == "9.01");
    let Some(item) = items.next() else {
        return false;
    };
    items.next().is_none()
        && item.occurrences.len() == 1
        && report.links.is_empty()
        && report
            .inline_xbrl
            .as_ref()
            .is_some_and(|doc| !doc.truncated && !doc.facts.is_empty())
        && report.cover_facts.contains_key("dei:EntityCentralIndexKey")
        && report.attachments.iter().any(|a| a.kind == "EX-101.SCH")
        && report.attachments.iter().all(|a| {
            a.kind.starts_with("EX-101.") || matches!(a.kind.as_str(), "XML" | "JSON" | "ZIP")
        })
        && report
            .lines
            .get(item.heading_line..item.end_line_inclusive)
            .is_some_and(cover_list)
}

impl Evidence<'_> {
    pub(super) fn check(
        &self,
        store: &Store,
        f: &FilingEvidence,
        cik: &str,
        report: &mut filing::Filing,
        submission: &[u8],
        full: bool,
    ) -> Result<Value> {
        let read = |p: &PayloadRef| -> Result<Option<Value>> {
            Ok(serde_json::from_slice(&store.payload_bytes(&p.hash)?).ok())
        };
        let detail = self.detail.map(read).transpose()?.flatten();
        let matched = detail
            .as_ref()
            .is_some_and(|d| filing::matches_detail(d, f, cik));
        if !matched {
            if full || self.detail.is_some() {
                report.issues.insert(
                    "SEC accession detail missing or inconsistent with the filing index".into(),
                );
            }
            return Ok(json!({"sources":self,"identity":false}));
        }
        if !f.form.starts_with("8-") {
            if report.filename.as_ref() == Some(&f.primary_document)
                && report.report_period_end.is_some()
                && report.report_period_end == f.report_date
                && filing::fiscal_cover(&report.lines) == f.report_date
                && report
                    .issues
                    .remove("expected issuer CIK cannot be verified from document")
            {
                report.alerts.insert("Legacy primary. Issuer verified from SEC accession detail and indexed primary filename. Fiscal period confirmed on the cover.".into());
            }
            let mut instance = None;
            if let Some(data) = detail.as_ref()
                && let Some(name) = ixbrl::instance_name(data)
            {
                if let Some(p) = self.bundle {
                    let package = store.payload_bytes(&p.hash)?;
                    match ixbrl::instance::from_bundle(&package, data, f, cik) {
                        Ok(doc) => {
                            instance = Some(
                                json!({"filename":name,"facts":doc.facts.len(),"contexts":doc.contexts.len()}),
                            )
                        }
                        Err(e) => {
                            report
                                .issues
                                .insert(format!("standalone XBRL unavailable: {e}"));
                        }
                    }
                } else if full {
                    report
                        .issues
                        .insert("indexed standalone XBRL exhibit not captured".into());
                }
            }
            return Ok(json!({"sources":self,"identity":true,"standalone":instance}));
        }
        let names = inventory(report);
        let folder = format!(
            "/Archives/edgar/data/{}/{}",
            cik.trim_start_matches('0'),
            f.accession.replace('-', "")
        );
        let directory = self.directory.map(read).transpose()?.flatten();
        let consistent = names
            .as_ref()
            .zip(directory.as_ref())
            .zip(detail.as_ref())
            .is_some_and(|((n, d), m)| {
                same_directory(d, m, &folder, &f.accession, n) == Some(true)
            });
        if !consistent && (full || self.directory.is_some()) {
            report
                .issues
                .insert("SEC directory or listed exhibits missing or inconsistent".into());
        }
        if consistent
            && cover_only(report)
            && report
                .issues
                .remove("Item 9.01 present without embedded readable exhibits")
        {
            report.alerts.insert("Item 9.01 lists only inline cover exhibits 101 and 104. Inline facts and the schema are present.".into());
        }
        let declared = report
            .submission_header
            .get("document_count")
            .and_then(|s| s.parse::<u64>().ok());
        let indexed = detail
            .as_ref()
            .and_then(|d| d.pointer("/filingInfo/public-document-count"))
            .and_then(Value::as_u64);
        if declared.is_none() || declared != indexed {
            report
                .issues
                .insert("SEC detail and header document counts missing or inconsistent".into());
        }
        let bundle = if let Some(receipt) = self.bundle {
            let bytes = store.payload_bytes(&receipt.hash)?;
            Some(names.as_ref().is_some_and(|n| {
                same_submission(&bytes, &f.accession, n, submission) == Some(true)
            }))
        } else {
            None
        };
        if bundle == Some(false)
            || (full && filing::count_disagrees(submission) && bundle.is_none())
        {
            report
                .issues
                .insert("SEC ZIP submission not verified".into());
        }
        if consistent && bundle == Some(true) {
            report.alerts.insert("Every embedded filename matches the SEC directory and ZIP. The ZIP submission matches after line-ending normalization. The declared count variance remains open.".into());
        }
        Ok(
            json!({"sources":self,"identity":true,"directory_matches":consistent,
            "bundle_matches":bundle,"declared":declared,"embedded":names.map(|v|v.len())}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn detail_rejects_withdrawals_other_filers_and_wrong_periods() {
        let filing = FilingEvidence {
            form: "8-K".into(),
            accession: "a".into(),
            filing_date: "2026-01-04".into(),
            report_date: Some("2026-01-03".into()),
            primary_document: "a.htm".into(),
            items: Some("5.02".into()),
            amended_annual: false,
            non_reliance: false,
        };
        let data = json!({"filersInfo":{"filers":[{"cik":"0000000001"}],"count":1},
            "filingInfo":{"accno":"a","type":"8-K","withdrawn-flag":"N","filing-date":"2026-01-04",
            "period":"2026-01-03","items":"5.02"},
            "filingDocs":{"format-files":{"files":[{"seq":1,"type":"8-K","doc":"a.htm"}]}}});
        let valid = |d: &Value| filing::matches_detail(d, &filing, "0000000001");
        assert!(valid(&data));
        for path in [
            "/filersInfo/filers/0/cik",
            "/filingInfo/period",
            "/filingInfo/items",
            "/filingInfo/withdrawn-flag",
            "/filingInfo/accno",
            "/filingDocs/format-files/files/0/doc",
        ] {
            let mut altered = data.clone();
            if let Some(v) = altered.pointer_mut(path) {
                *v = json!("Y");
            }
            assert!(!valid(&altered));
        }
    }

    #[test]
    fn directory_requires_exact_set_and_all_detail_attachments() {
        let dir = json!({"directory":{"name":"path","item":[{"name":"a.txt"},{"name":"a.htm"},{"name":"x.xml"}]}});
        let detail = json!({"filingDocs":{"format-files":{"files":[{"doc":"a.htm"}]},
            "data-files":{"files":[{"file":{"doc":"x.xml"}}]}}});
        let names = BTreeSet::from(["a.htm".into(), "x.xml".into()]);
        assert_eq!(
            same_directory(&dir, &detail, "path", "a", &names),
            Some(true)
        );
        assert_eq!(
            same_directory(&dir, &detail, "other", "a", &names),
            Some(false)
        );
        let mut more = names.clone();
        more.insert("missing".into());
        assert_eq!(
            same_directory(&dir, &detail, "path", "a", &more),
            Some(false)
        );
        let other = json!({"filingDocs":{"format-files":{"files":[{"doc":"ex99.htm"}]},"data-files":{"files":[]}}});
        assert_eq!(
            same_directory(&dir, &other, "path", "a", &names),
            Some(false)
        );
    }

    #[test]
    fn zip_requires_text_and_inventory_allowing_only_crlf_changes()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let mut package = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in [
            ("a.txt", "primary\r\nexhibit"),
            ("p.htm", "primary"),
            ("ex.htm", "exhibit"),
        ] {
            package.start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )?;
            package.write_all(body.as_bytes())?;
        }
        let bytes = package.finish()?.into_inner();
        let mut names = BTreeSet::from(["p.htm".into(), "ex.htm".into()]);
        assert_eq!(
            same_submission(&bytes, "a", &names, b"primary\nexhibit"),
            Some(true)
        );
        assert_eq!(
            same_submission(&bytes, "a", &names, b"primary\nchanged"),
            Some(false)
        );
        assert_eq!(same_submission(b"invalid", "a", &names, b""), None);
        names.remove("ex.htm");
        assert_eq!(
            same_submission(&bytes, "a", &names, b"primary\nexhibit"),
            Some(false)
        );
        Ok(())
    }

    #[test]
    fn cover_list_rejects_mixed_or_missing_exhibits() {
        let mut lines = vec!["(d) Exhibit".to_string(),"Exhibit No. | | Description of Exhibit".into(),
            "101 | | Pursuant to Rule 406 of Regulation S-T, the cover page is formatted in Inline XBRL (Inline eXtensible Business Reporting Language).".into(),
            "104 | | Cover Page Interactive Data File (embedded within the Inline XBRL document and included in Exhibit 101).".into()];
        assert!(cover_list(&lines));
        lines.push("99.1 | | Results".into());
        assert!(!cover_list(&lines));
        lines.truncate(3);
        assert!(!cover_list(&lines));
    }
}
