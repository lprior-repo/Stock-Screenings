//! Full-text 10-K / 8-K review. All offsets refer to the exported lines,
//! never to raw EDGAR bytes. Repeated headings remain visible for review.
use super::{ixbrl::parse_ixbrl, sections::render_document, types::IxbrlDocument};
use crate::{
    error::{Error, Result},
    model::{MAX_PAYLOAD_BYTES, sha256},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const ANNUAL: &[&str] = &[
    "1", "1A", "1B", "1C", "2", "3", "4", "5", "6", "7", "7A", "8", "9", "9A", "9B", "9C", "10",
    "11", "12", "13", "14", "15", "16",
];
const REQUIRED: &[&str] = &["1", "1A", "7", "8", "9A", "15"];
const MAX_DOCS: usize = 512;

#[derive(Serialize)]
pub struct Filing {
    pub sha256: String,
    pub form: String,
    pub amendment: bool,
    pub accession: Option<String>,
    pub submission_header: BTreeMap<String, String>,
    pub cover_facts: BTreeMap<String, BTreeSet<String>>,
    pub filename: Option<String>,
    pub primary_sha256: String,
    pub lines: Vec<String>,
    pub items: Vec<Item>,
    pub unlocated_annual_items: Vec<String>,
    pub links: Vec<String>,
    pub attachments: Vec<Attachment>,
    pub inline_xbrl: Option<IxbrlDocument>,
    pub issues: BTreeSet<String>,
    pub alerts: BTreeSet<String>,
}
#[derive(Serialize)]
pub struct Item {
    pub item: String,
    pub heading: String,
    pub event: Option<&'static str>,
    pub heading_line: usize,
    pub end_line_inclusive: usize,
    pub body_sha256: String,
    pub occurrences: Vec<usize>,
    pub incorporated_by_reference: bool,
}
#[derive(Serialize)]
pub struct Attachment {
    pub kind: String,
    pub filename: Option<String>,
    pub sha256: String,
    pub lines: Option<Vec<String>>,
}

pub fn event(code: &str) -> Option<&'static str> {
    Some(match code {
        "1.01" => "Material definitive agreement",
        "1.02" => "Termination of material agreement",
        "1.03" => "Bankruptcy or receivership",
        "1.04" => "Mine safety",
        "1.05" => "Material cybersecurity incident",
        "2.01" => "Acquisition or disposition of assets",
        "2.02" => "Results of operations and financial condition",
        "2.03" => "Direct or off-balance-sheet obligation",
        "2.04" => "Triggering event affecting obligations",
        "2.05" => "Exit or disposal costs",
        "2.06" => "Material impairment",
        "3.01" => "Listing or delisting notice",
        "3.02" => "Unregistered equity sales",
        "3.03" => "Changes to security holder rights",
        "4.01" => "Change in certifying accountant",
        "4.02" => "Non-reliance on prior financial statements or audit report",
        "5.01" => "Change in control",
        "5.02" => "Directors, officers or compensation arrangements",
        "5.03" => "Charter, bylaws or fiscal year change",
        "5.04" => "Benefit plan trading suspension",
        "5.05" => "Code of ethics amendment or waiver",
        "5.06" => "Shell company status",
        "5.07" => "Shareholder vote",
        "5.08" => "Shareholder director nominations",
        "6.01" => "ABS informational or computational material",
        "6.02" => "Servicer or trustee change",
        "6.03" => "ABS credit enhancement or support change",
        "6.04" => "Required distribution failure",
        "6.05" => "Securities Act updating disclosure",
        "7.01" => "Regulation FD disclosure",
        "8.01" => "Other events",
        "9.01" => "Financial statements and exhibits",
        _ => return None,
    })
}

pub fn supported(form: &str) -> bool {
    matches!(
        form,
        "10-K" | "10-K/A" | "10-KT" | "10-KT/A" | "8-K" | "8-K/A"
    )
}

fn field<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    s.lines()
        .find_map(|line| line.trim().strip_prefix(tag).map(str::trim))
        .filter(|v| !v.is_empty())
}
struct Part<'a> {
    kind: &'a str,
    name: Option<&'a str>,
    body: &'a str,
}

fn split<'a>(text: &'a str, form: Option<&'a str>) -> Result<(Part<'a>, Vec<Part<'a>>)> {
    let mut chunks = text.split("<DOCUMENT>");
    let header = chunks.next().unwrap_or_default();
    if header.len() == text.len() {
        let kind = form.filter(|f| supported(f)).ok_or_else(|| {
            Error::Invalid("provide --form for a standalone primary document".into())
        })?;
        return Ok((
            Part {
                kind,
                name: None,
                body: text,
            },
            vec![],
        ));
    }
    let mut primary = None;
    let mut attachments = Vec::new();
    for (i, chunk) in chunks.enumerate() {
        if i >= MAX_DOCS {
            return Err(Error::Limit("SEC submission document count".into()));
        }
        let (doc, _) = chunk
            .split_once("</DOCUMENT>")
            .ok_or_else(|| Error::Invalid("unterminated DOCUMENT".into()))?;
        let (meta, body) = doc
            .split_once("<TEXT>")
            .ok_or_else(|| Error::Invalid("missing TEXT".into()))?;
        let (body, _) = body
            .rsplit_once("</TEXT>")
            .ok_or_else(|| Error::Invalid("unterminated TEXT".into()))?;
        let kind =
            field(meta, "<TYPE>").ok_or_else(|| Error::Invalid("missing document type".into()))?;
        let part = Part {
            kind,
            name: field(meta, "<FILENAME>"),
            body,
        };
        if supported(kind) {
            if primary.is_some() || form.is_some_and(|f| f != kind) {
                return Err(Error::Invalid("conflicting primary form".into()));
            }
            primary = Some(part);
        } else {
            attachments.push(part);
        }
    }
    Ok((
        primary.ok_or_else(|| Error::Invalid("no 10-K or 8-K in submission".into()))?,
        attachments,
    ))
}

fn visible(doc: &str) -> Result<(Vec<String>, Vec<String>)> {
    if !doc.contains('<') {
        let lines: Vec<_> = doc
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .take(2_000_001)
            .map(String::from)
            .collect();
        if lines.len() > 2_000_000 {
            return Err(Error::Limit("filing lines".into()));
        }
        return Ok((lines, vec![]));
    }
    render_document(doc)
}

fn heading(line: &str, annual: bool, pattern: &regex::Regex) -> Option<String> {
    if line.len() > 1024 {
        return None;
    }
    let captures = pattern.captures(line)?;
    let label = captures.get(1)?.as_str().to_ascii_uppercase();
    if annual && !ANNUAL.contains(&label.as_str()) {
        return None;
    }
    let tail = captures.get(2)?.as_str();
    if tail.starts_with(char::is_alphanumeric)
        || tail
            .strip_prefix('.')
            .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
    {
        return None;
    }
    let title = tail
        .trim_start_matches([' ', '.', '|', ':', '-', '–', '—'])
        .to_ascii_lowercase();
    if [
        "of ",
        "in ",
        "is ",
        "above",
        "below",
        "herein",
        "to this ",
        "and item ",
        "was ",
        "does ",
        "has been ",
    ]
    .iter()
    .any(|v| title.starts_with(v))
    {
        return None;
    }
    Some(label)
}

fn items(lines: &[String], annual: bool, issues: &mut BTreeSet<String>) -> Result<Vec<Item>> {
    let pattern = regex::Regex::new(if annual {
        r"(?i)^[\s|]*item[\s|]*([0-9]{1,2}[a-c]?)(.*)$"
    } else {
        r"(?i)^[\s|]*item[\s|]*([0-9]\.[0-9]{2})(.*)$"
    })
    .map_err(|e| Error::Invalid(format!("item pattern: {e}")))?;
    let mut cuts = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let mut label = heading(line, annual, &pattern);
        if line.eq_ignore_ascii_case("item")
            && let Some(next) = lines.get(idx.saturating_add(1))
        {
            label = heading(&format!("Item {next}"), annual, &pattern);
        }
        if label.is_some()
            || (line.len() < 24
                && matches!(
                    line.trim_end_matches('.').to_ascii_uppercase().as_str(),
                    "SIGNATURES" | "SIGNATURE" | "PART I" | "PART II" | "PART III" | "PART IV"
                ))
        {
            if cuts.len() >= 10_000 {
                return Err(Error::Limit("filing item boundaries".into()));
            }
            cuts.push((idx, label));
        }
    }
    let mut candidates = BTreeMap::<String, Vec<(usize, usize, Option<usize>)>>::new();
    for (i, (start, code)) in cuts.iter().enumerate() {
        let Some(code) = code else { continue };
        let end = cuts.get(i.saturating_add(1)).map_or(lines.len(), |c| c.0);
        let body = lines.get(start.saturating_add(1)..end).unwrap_or_default();
        // A title followed by a stand-alone page number in a contents
        // table can be longer than an actual "None." disclosure.
        let page = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|c| c.is_ascii_digit());
        let toc = annual
            && ((lines.get(*start).is_some_and(|l| l.len() <= 12)
                && body.iter().take(2).any(|l| page(l)))
                || lines
                    .get(*start)
                    .and_then(|l| l.rsplit_once('|'))
                    .is_some_and(|(_, n)| page(n.trim())));
        let score = if toc {
            None
        } else {
            Some(body.iter().fold(0usize, |n, l| n.saturating_add(l.len())))
        };

        candidates
            .entry(code.clone())
            .or_default()
            .push((*start, end, score));
    }
    let mut out = Vec::new();
    for (code, entries) in candidates {
        let Some(&(start, end, Some(size))) = entries.iter().max_by_key(|v| v.2) else {
            continue;
        };
        let title = lines
            .get(start)
            .ok_or_else(|| Error::Integrity("item start".into()))?;
        let body = lines
            .get(start.saturating_add(1)..end)
            .unwrap_or_default()
            .join("\n");
        if entries
            .iter()
            .filter(|v| v.2.is_some_and(|n| n >= 40))
            .count()
            > 1
        {
            issues.insert(format!("Item {code} has multiple substantive candidates"));
        }
        if size == 0
            && !["none", "reserved", "not applicable"]
                .iter()
                .any(|t| title.to_ascii_lowercase().contains(t))
        {
            issues.insert(format!("Item {code} has no separate body"));
        }
        let event = if annual { None } else { event(&code) };
        if !annual && event.is_none() {
            issues.insert(format!("unrecognized current report item {code}"));
        }
        out.push(Item {
            item: code,
            heading: title.clone(),
            event,
            heading_line: start.saturating_add(1),
            end_line_inclusive: end,
            body_sha256: sha256(body.as_bytes()),
            occurrences: entries.iter().map(|v| v.0.saturating_add(1)).collect(),
            incorporated_by_reference: body
                .to_ascii_lowercase()
                .contains("incorporated by reference"),
        });
    }
    out.sort_by_key(|s| s.heading_line);
    Ok(out)
}

/// Parse HTML, text or a complete EDGAR submission. Visible lines include the
/// cover, signatures, tables and material outside recognized item boundaries.
pub fn parse(
    bytes: &[u8],
    form: Option<&str>,
    cik: Option<&str>,
    expected: Option<&str>,
) -> Result<Filing> {
    if bytes.is_empty() || u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_PAYLOAD_BYTES {
        return Err(Error::Limit("filing size".into()));
    }
    let mut issues = BTreeSet::new();
    let mut alerts = BTreeSet::new();
    let text = match std::str::from_utf8(bytes) {
        Ok(v) => std::borrow::Cow::Borrowed(v),
        Err(_) => {
            issues.insert("non-UTF8 source decoded as Windows-1252".into());
            encoding_rs::WINDOWS_1252.decode(bytes).0
        }
    };
    if cik.is_some_and(|id| {
        id.is_empty()
            || id.len() > 10
            || !id.bytes().all(|c| c.is_ascii_digit())
            || id.trim_start_matches('0').is_empty()
    }) {
        return Err(Error::Invalid(
            "CIK must contain 1 to 10 digits and be nonzero".into(),
        ));
    }
    let (part, others) = split(&text, form)?;
    let mut submission_header = BTreeMap::new();
    if let Some((header, _)) = text.split_once("<DOCUMENT>") {
        for (key, label) in [
            ("company", "COMPANY CONFORMED NAME:"),
            ("cik", "CENTRAL INDEX KEY:"),
            ("form", "CONFORMED SUBMISSION TYPE:"),
            ("filed", "FILED AS OF DATE:"),
            ("accepted", "<ACCEPTANCE-DATETIME>"),
            ("period_end", "CONFORMED PERIOD OF REPORT:"),
            ("document_count", "PUBLIC DOCUMENT COUNT:"),
        ] {
            if let Some(value) = field(header, label) {
                if value.len() > 1024 {
                    return Err(Error::Limit("submission header value".into()));
                }
                submission_header.insert(key.to_owned(), value.to_owned());
            }
        }
        if submission_header
            .get("form")
            .is_some_and(|v| v != part.kind)
        {
            issues.insert("submission type disagrees with primary form".into());
        }
        if submission_header
            .get("cik")
            .zip(cik)
            .is_some_and(|(a, b)| a.trim_start_matches('0') != b.trim_start_matches('0'))
        {
            issues.insert("submission issuer CIK mismatch".into());
        }
        if submission_header
            .get("document_count")
            .is_some_and(|v| v.parse::<usize>().ok() != Some(others.len().saturating_add(1)))
        {
            issues.insert("declared document count differs from included DOCUMENT blocks".into());
        }
    }
    let mut cover_facts = BTreeMap::<String, BTreeSet<String>>::new();
    let annual = part.kind.starts_with("10-");
    let amendment = part.kind.ends_with("/A");
    if annual && expected.is_some() {
        return Err(Error::Invalid(
            "expected item metadata applies only to an 8-K".into(),
        ));
    }
    if amendment {
        alerts.insert("Amendment. Compare against the original accession.".into());
    }
    let (lines, links) = visible(part.body)?;
    let items = items(&lines, annual, &mut issues)?;
    if items.is_empty() {
        issues.insert("no item boundaries recognized".into());
    }
    let labels: BTreeSet<_> = items.iter().map(|item| item.item.as_str()).collect();
    let mut unlocated_annual_items = Vec::new();
    if annual && !amendment {
        for &code in ANNUAL {
            if !labels.contains(code) {
                unlocated_annual_items.push(code.to_owned());
                if REQUIRED.contains(&code) {
                    issues.insert(format!("key annual item {code} not located"));
                }
            }
        }
    }
    if !annual {
        if let Some(index) = expected {
            let codes: BTreeSet<_> = index
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            for code in labels.symmetric_difference(&codes) {
                issues.insert(format!("index and primary text disagree on item {code}"));
            }
        }
        for item in &items {
            if let Some(description) = item.event {
                alerts.insert(format!("Item {} {description}", item.item));
            }
        }
    }
    let inline_xbrl = match parse_ixbrl(part.body.as_bytes()) {
        Ok(doc) => {
            if doc.truncated {
                issues.insert("inline XBRL parser limit reached".into());
            }
            for fact in &doc.facts {
                if fact.concept.starts_with("dei:") && !fact.nil {
                    cover_facts
                        .entry(fact.concept.clone())
                        .or_default()
                        .insert(fact.text.clone());
                }
                if fact.concept == "dei:DocumentType"
                    && !fact.text.trim().eq_ignore_ascii_case(part.kind)
                {
                    issues.insert("inline form type mismatch".into());
                }
                if fact.concept == "dei:EntityCentralIndexKey"
                    && cik.is_some_and(|id| {
                        id.trim_start_matches('0') != fact.text.trim().trim_start_matches('0')
                    })
                {
                    issues.insert("inline issuer CIK mismatch".into());
                }
            }
            if doc.facts.is_empty() {
                None
            } else {
                Some(doc)
            }
        }
        Err(e) => {
            issues.insert(format!("inline XBRL unavailable: {e}"));
            None
        }
    };
    let mut attachments = Vec::new();
    for other in others {
        let mut rendered = None;
        if other.kind.starts_with("EX-") && !other.kind.starts_with("EX-101") {
            let name = other.name.unwrap_or_default().to_ascii_lowercase();
            if name.ends_with(".htm") || name.ends_with(".html") || name.ends_with(".txt") {
                match visible(other.body) {
                    Ok((lines, _)) => rendered = Some(lines),
                    Err(e) => {
                        issues.insert(format!("{} rendering failed: {e}", other.kind));
                    }
                }
            } else {
                issues.insert(format!("{} attachment format not rendered", other.kind));
            }
        }
        attachments.push(Attachment {
            kind: other.kind.into(),
            filename: other.name.map(String::from),
            sha256: sha256(other.body.as_bytes()),
            lines: rendered,
        });
    }
    if cik.is_some()
        && !submission_header.contains_key("cik")
        && !cover_facts.contains_key("dei:EntityCentralIndexKey")
    {
        issues.insert("expected issuer CIK cannot be verified from document".into());
    }
    if !annual && labels.contains("9.01") && attachments.is_empty() {
        issues.insert("Item 9.01 present without embedded attachments".into());
    }
    let accession = text
        .split_once("<DOCUMENT>")
        .and_then(|(header, _)| {
            field(header, "ACCESSION NUMBER:").or_else(|| field(header, "<ACCESSION-NUMBER>"))
        })
        .map(String::from);
    Ok(Filing {
        sha256: sha256(bytes),
        form: part.kind.into(),
        filename: part.name.map(String::from),
        primary_sha256: sha256(part.body.as_bytes()),
        accession,
        submission_header,
        cover_facts,
        amendment,
        lines,
        items,
        unlocated_annual_items,
        links,
        attachments,
        inline_xbrl,
        issues,
        alerts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_submission_keeps_amendment_alerts_exhibit_and_identity() -> Result<()> {
        let raw = br#"ACCESSION NUMBER: 0000000001-25-000001
CENTRAL INDEX KEY: 0000000001
CONFORMED SUBMISSION TYPE: 8-K/A
PUBLIC DOCUMENT COUNT: 2
<DOCUMENT>
<TYPE>8-K/A
<FILENAME>report.htm
<TEXT><body><ix:header><div>Item 1.03 Bankruptcy</div></ix:header>
<table><tr><td>Item 4.02</td><td>Non-Reliance</td></tr></table>
<p>Revised audit opinion.</p><p>Item&nbsp;9.01 Exhibits</p>
<a href="news.htm">Exhibit 99.1</a><div>SIGNATURES</div><p>Officer</p>
</body></TEXT></DOCUMENT>
<DOCUMENT>
<TYPE>EX-99.1
<FILENAME>news.htm
<TEXT><p>Financial results</p></TEXT>
</DOCUMENT>"#;
        let parsed = parse(raw, None, Some("1"), Some("4.02,9.01"))?;
        assert!(parsed.issues.is_empty(), "{:?}", parsed.issues);
        assert!(parsed.amendment && parsed.items.len() == 2);
        assert_eq!(parsed.items.first().map(|i| i.item.as_str()), Some("4.02"));
        assert_eq!(
            parsed
                .attachments
                .first()
                .and_then(|e| e.lines.as_ref())
                .and_then(|v| v.first())
                .map(String::as_str),
            Some("Financial results")
        );
        assert_eq!(parsed.links, ["news.htm"]);
        assert!(parse(raw, Some("10-K"), None, None).is_err());
        let wrong = parse(raw, None, Some("2"), Some("8.01"))?;
        assert!(wrong.issues.iter().any(|s| s.contains("CIK mismatch")));
        assert!(wrong.issues.iter().any(|s| s.contains("on item 4.02")));
        Ok(())
    }

    #[test]
    fn toc_page_loses_to_short_body_and_no_header_is_invented() -> Result<()> {
        let doc=b"Table of contents\nItem 9.\nChanges and disagreements with accountants\n77\nPART II\nItem 9. Changes\nNone.\n77\nItem 9A. Controls\nEffective.\nSignatures\nCEO";
        let parsed = parse(doc, Some("10-K"), None, None)?;
        let first = parsed
            .items
            .first()
            .ok_or_else(|| Error::Source("missing item".into()))?;
        assert_eq!(first.heading_line, 6);
        assert_eq!(first.occurrences, [2, 6]);
        assert_eq!(parsed.items.last().map(|i| i.end_line_inclusive), Some(10));
        assert!(parsed.unlocated_annual_items.iter().any(|s| s == "7"));
        assert!(parse(doc, None, None, None).is_err());
        assert!(
            parse(
                b"<DOCUMENT>\n<TYPE>8-K\n<TEXT>missing close",
                None,
                None,
                None
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn conflicting_headings_missing_exhibits_and_wrong_scope_are_flagged() -> Result<()> {
        let text=b"Item 2.02 Results\nOriginal disclosure with enough words to be a section.\nItem 2.02 Results\nDifferent disclosure with enough words to be a section.\nItem 9.01 Exhibits\nSee attachment.";
        let v = parse(text, Some("8-K"), None, None)?;
        assert!(v.issues.iter().any(|s| s.contains("multiple substantive")));
        assert!(v.issues.iter().any(|s| s.contains("without embedded")));
        assert!(parse(text, Some("8-K"), Some("0"), None).is_err());
        assert!(parse(text, Some("10-K"), None, Some("2.02")).is_err());
        Ok(())
    }
}
