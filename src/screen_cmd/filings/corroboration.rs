//! Check the accession's own SEC records against the issuer index and the
//! actual submitted files. A count variance remains explicit after verification.
use super::*;
use screener::dossier::ixbrl;
use screener::model::{FilingEvidence, PayloadRef};
use std::io::{Cursor, Read};

#[derive(Serialize)]
pub(super) struct Evidence<'a> {
    // Already bound to a successful attempt and exact SEC path in review().
    #[serde(skip)]
    pub primary: &'a PayloadRef,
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

use screener::dossier::filing::uudecode;

fn same_body(block: &str, bytes: &[u8]) -> Option<bool> {
    let (_, text) = block.split_once("<TEXT>")?;
    let body = text.strip_suffix("</TEXT>")?.trim();
    let body = body
        .strip_prefix("<PDF>")
        .and_then(|s| s.strip_suffix("</PDF>"))
        .map_or(body, str::trim);
    if body.starts_with("begin ") {
        return Some(uudecode(body)? == bytes);
    }
    let member = std::str::from_utf8(bytes).ok()?.replace("\r\n", "\n");
    let target = member.trim();
    if target.is_empty() {
        return Some(false);
    }
    if let Some(inner) = target
        .strip_prefix("<DOCUMENT>")
        .and_then(|s| s.strip_suffix("</DOCUMENT>"))
    {
        return Some(inner.trim() == block);
    }
    for tag in ["XBRL", "XML"] {
        if let Some(inner) = body
            .strip_prefix(&format!("<{tag}>"))
            .and_then(|s| s.strip_suffix(&format!("</{tag}>")))
        {
            return Some(inner.trim() == target);
        }
    }
    Some(body == target)
}

fn verify_members(package: &[u8], submission: &[u8], names: &BTreeSet<String>) -> Option<usize> {
    let mut zip = zip::ZipArchive::new(Cursor::new(package)).ok()?;
    let text = std::str::from_utf8(submission).ok()?.replace("\r\n", "\n");
    let mut remaining = model::MAX_PAYLOAD_BYTES;
    let mut seen = BTreeSet::new();
    for piece in text.split("<DOCUMENT>").skip(1) {
        let block = piece.split_once("</DOCUMENT>")?.0.trim();
        let header = block.split_once("<TEXT>")?.0;
        let mut filenames = header.lines().filter_map(|l| l.strip_prefix("<FILENAME>"));
        let name = filenames.next()?.trim();
        if filenames.next().is_some() || !names.contains(name) || !seen.insert(name) {
            return None;
        }
        let file = zip.by_name(name).ok()?;
        let size = file.size();
        remaining = remaining.checked_sub(size)?;
        let mut member = Vec::new();
        file.take(size.checked_add(1)?)
            .read_to_end(&mut member)
            .ok()?;
        if u64::try_from(member.len()).ok()? != size || !same_body(block, &member)? {
            return None;
        }
    }
    (seen.len() == names.len() && !seen.is_empty()).then_some(seen.len())
}

fn reconciled_exhibit(report: &filing::Filing, index: &str) -> bool {
    let codes = index.split(',').map(str::trim).collect::<BTreeSet<_>>();
    let primary = report
        .items
        .iter()
        .map(|i| i.item.as_str())
        .filter(|s| *s != "9.01")
        .collect::<BTreeSet<_>>();
    if primary != codes
        || codes.contains("")
        || primary.is_empty()
        || report.items.iter().any(|i| i.occurrences.len() != 1)
    {
        return false;
    }
    let Some(item) = report.items.iter().find(|i| i.item == "9.01") else {
        return false;
    };
    if item.heading != "Item 9.01 Financial Statements and Exhibits" {
        return false;
    }
    if cover_only(report) {
        return true;
    }
    let Some([row, heading, num, description, tail @ ..]) =
        report.lines.get(item.heading_line..item.end_line_inclusive)
    else {
        return false;
    };
    let Some(kind) = num
        .strip_suffix(" | |")
        .filter(|s| matches!(*s, "3.2" | "99.1"))
    else {
        return false;
    };
    let mut covers = vec![row.clone(), heading.clone()];
    covers.extend_from_slice(tail);
    let mut exhibits = report.attachments.iter().filter(|a| {
        !a.kind.starts_with("EX-101.")
            && !matches!(a.kind.as_str(), "GRAPHIC" | "XML" | "JSON" | "ZIP")
    });
    let Some(ex) = exhibits.next() else {
        return false;
    };
    !description.trim().is_empty()
        && !description.contains('|')
        && cover_list(&covers)
        && report
            .inline_xbrl
            .as_ref()
            .is_some_and(|doc| !doc.truncated && !doc.facts.is_empty())
        && report.attachments.iter().any(|a| a.kind == "EX-101.SCH")
        && exhibits.next().is_none()
        && ex.kind == format!("EX-{kind}")
        && ex
            .lines
            .as_ref()
            .is_some_and(|l| l.iter().any(|s| !s.trim().is_empty()))
        && report.links.len() == 1
        && ex
            .filename
            .as_ref()
            .is_some_and(|f| report.links.first() == Some(f))
}

// A standalone HTML primary has no embedded filename. Use its successful
// receipt only when its bytes match, and never override a conflicting name.
fn legacy_primary_matches(
    report: &filing::Filing,
    f: &FilingEvidence,
    primary: &PayloadRef,
) -> bool {
    let filename = primary.source.rsplit_once('/').map(|(_, file)| file);
    primary.hash == report.sha256
        && filename == Some(f.primary_document.as_str())
        && report
            .filename
            .as_ref()
            .is_none_or(|name| name == &f.primary_document)
        && report
            .accession
            .as_ref()
            .is_none_or(|acc| acc == &f.accession)
        && report.report_period_end.is_some()
        && report.report_period_end == f.report_date
        && filing::fiscal_cover(&report.lines) == f.report_date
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
            const MISSING_CIK: &str = "expected issuer CIK cannot be verified from document";
            if report.issues.contains(MISSING_CIK)
                && legacy_primary_matches(report, f, self.primary)
                && (report.filename.is_some()
                    || !submission
                        .windows(b"<DOCUMENT>".len())
                        .any(|w| w == b"<DOCUMENT>"))
            {
                report.issues.remove(MISSING_CIK);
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
        let mut verified_members = None;
        let bundle = if let Some(receipt) = self.bundle {
            let bytes = store.payload_bytes(&receipt.hash)?;
            Some(names.as_ref().is_some_and(|n| {
                let same = same_submission(&bytes, &f.accession, n, submission) == Some(true);
                if same {
                    verified_members = verify_members(&bytes, submission, n);
                }
                same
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
        let aligned = consistent
            && report.accession.as_ref() == Some(&f.accession)
            && report.filename.as_ref() == Some(&f.primary_document)
            && report.report_period_end.is_some()
            && report.report_period_end == f.report_date
            && declared.is_some()
            && declared == indexed;
        let count_issue = "declared document count differs from included DOCUMENT blocks";
        let item_issue = "index and primary text disagree on item 9.01";
        let inventory_verified = aligned
            && bundle == Some(true)
            && verified_members.and_then(|n| u64::try_from(n).ok()?.checked_add(1)) == declared;
        if inventory_verified && report.issues.remove(count_issue) {
            report.alerts.insert("Header count exceeds the public inventory by one. All published members match individually, including binary exhibits. The reason for the count difference is unknown.".into());
        }
        if bundle == Some(true) && verified_members.is_none() {
            report
                .issues
                .insert("SEC ZIP individual member contents unverified".into());
        }
        let exhibit_verified = aligned
            && report.issues.len() == 1
            && report.issues.contains(item_issue)
            && f.items
                .as_deref()
                .is_some_and(|s| reconciled_exhibit(report, s));
        if exhibit_verified {
            report.issues.remove(item_issue);
            report.alerts.insert("SEC index omits Item 9.01. The primary lists it explicitly and its exhibit list reconciles. All other items match.".into());
        }
        Ok(
            json!({"sources":self,"identity":true,"directory_matches":consistent,
            "verified_members":verified_members,"count_variance_reconciled":inventory_verified,"extra_exhibit_item_reconciled":exhibit_verified,"bundle_matches":bundle,"declared":declared,"embedded":names.map(|v|v.len())}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn standalone_annual_requires_matching_receipt_and_fiscal_cover() -> Result<()> {
        let mut f = FilingEvidence {
            form: "10-K".into(),
            accession: "0000000001-26-000001".into(),
            filing_date: "2026-01-04".into(),
            report_date: Some("2025-12-31".into()),
            primary_document: "annual.htm".into(),
            items: None,
            amended_annual: false,
            non_reliance: false,
        };
        let bytes = b"<html><body><p>For the fiscal year ended December 31, 2025</p><p>Item 1. Business</p></body></html>";
        let mut report = filing::parse(bytes, Some("10-K"), Some("0000000001"), None)?;
        let mut receipt = model::RawPayload::new(
            "sec/Archives/edgar/data/1/000000000126000001/annual.htm",
            Dataset::AnnualReport,
            Some("cik:0000000001".into()),
            "2026-01-05T00:00:00Z",
            bytes.to_vec(),
        )?
        .reference;
        if report.filename.is_some()
            || !report
                .issues
                .contains("expected issuer CIK cannot be verified from document")
            || !legacy_primary_matches(&report, &f, &receipt)
        {
            return Err(Error::Invalid(
                "matching standalone primary rejected".into(),
            ));
        }
        let reject = |r: &filing::Filing, f: &FilingEvidence, p: &PayloadRef| -> Result<()> {
            if legacy_primary_matches(r, f, p) {
                return Err(Error::Invalid("conflicting primary accepted".into()));
            }
            Ok(())
        };
        report.filename = Some("other.htm".into());
        reject(&report, &f, &receipt)?;
        report.filename = None;
        f.report_date = Some("2024-12-31".into());
        reject(&report, &f, &receipt)?;
        f.report_date = Some("2025-12-31".into());
        receipt.source.push('x');
        reject(&report, &f, &receipt)?;
        receipt.source.pop();
        receipt.hash.clear();
        reject(&report, &f, &receipt)?;
        Ok(())
    }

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

pub(super) fn images(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Vec::new();
    };
    text.split("<DOCUMENT>")
        .skip(1)
        .take(512)
        .filter_map(|b| {
            let (header, body) = b.split_once("<TEXT>")?;
            if !header.lines().any(|s| s == "<TYPE>GRAPHIC") {
                return None;
            }
            let name = header.lines().find_map(|l| l.strip_prefix("<FILENAME>"))?;
            let data = uudecode(body.split_once("</TEXT>")?.0.trim())?;
            (data.starts_with(&[255, 216, 255]) && data.ends_with(&[255, 217]))
                .then(|| (name.to_owned(), data))
        })
        .collect()
}

#[cfg(test)]
mod member_tests {
    use super::*;
    #[test]
    fn check_each_standalone_file() {
        let xml = "<TYPE>XML\n<TEXT>\n<XML>\n<root/>\n</XML>\n</TEXT>";
        assert_eq!(same_body(xml, b"<root/>\r\n"), Some(true));
        assert_eq!(same_body(xml, b"<other/>"), Some(false));
        assert_eq!(
            same_body(xml, format!("<DOCUMENT>\n{xml}\n</DOCUMENT>").as_bytes()),
            Some(true)
        );
        assert_eq!(
            same_body(xml, b"<DOCUMENT>\n<TYPE>XML\n</DOCUMENT>"),
            Some(false)
        );
    }
    #[test]
    fn uuencoded_binary_checks_content_and_length() {
        assert_eq!(uudecode("begin 644 a\n#0V%T\n\nend"), Some(b"Cat".to_vec()));
        assert_eq!(uudecode("begin 644 a\n#\nend"), Some(vec![0; 3]));
        assert_eq!(uudecode("begin 644 a\n#0V%T"), None);
        assert_eq!(uudecode("begin 644 a\n#0V%TT\nend"), None);
        assert_eq!(uudecode("begin 644 a\n#0V%T\nend\nextra"), None);
    }
}
