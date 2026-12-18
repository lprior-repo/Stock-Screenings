//! Full-text 10-K / 8-K review. All offsets refer to the exported lines,
//! never to raw EDGAR bytes. Repeated headings remain visible for review.
mod annual;
mod evidence;
mod indexed;
mod review;
use super::{sections::render_document, types::IxbrlDocument};
use crate::{
    error::{Error, Result},
    model::{MAX_PAYLOAD_BYTES, sha256},
};
pub use review::{SectionReview, reviewed_sections};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const ANNUAL: &[&str] = &[
    "1", "1A", "1B", "1C", "2", "3", "4", "5", "6", "7", "7A", "8", "9", "9A", "9B", "9C", "10",
    "11", "12", "13", "14", "15", "16",
];
const REQUIRED: &[&str] = &["1", "1A", "7", "8", "9A", "15"];
const MAX_DOCS: usize = 512;

/// Return the one-based cover line bearing the checked smaller reporting
/// company box. Do not infer status from the list of categories or prose.
pub fn smaller_reporting_company(lines: &[String]) -> Option<usize> {
    let mut found = None;
    let clean = |c| matches!(c, ' ' | '|' | ':');
    for (i, line) in lines.iter().take(100).enumerate() {
        if line.len() > 220 {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let Some((prefix, value)) = lower.split_once("smaller reporting company") else {
            continue;
        };
        let leading = prefix.trim_matches(clean);
        if !(leading.is_empty()
            || leading.starts_with("non-accelerated filer")
                && leading
                    .trim_start_matches("non-accelerated filer")
                    .trim_matches(clean)
                    .chars()
                    .all(|c| matches!(c, '☑' | '☒' | '☐' | 'x' | '¨')))
        {
            continue;
        }
        if found.is_some() {
            return None;
        }
        let mut at = i;
        let mut check = value.trim_matches(clean);
        if check.is_empty() {
            at = i.checked_add(1)?;
            check = lines.get(at)?.trim_matches(clean);
            if !lines
                .get(i.checked_sub(2)?)?
                .trim_matches(clean)
                .eq_ignore_ascii_case("non-accelerated filer")
                || !matches!(
                    lines.get(i.checked_sub(1)?)?.trim_matches(clean),
                    "☑" | "☒" | "☐"
                )
            {
                return None;
            }
        }
        if !matches!(check, "☑" | "☒") {
            return None;
        }
        found = Some(at.checked_add(1)?);
    }
    found
}

#[derive(Serialize)]
pub struct Filing {
    pub sha256: String,
    pub form: String,
    pub amendment: bool,
    pub report_period_end: Option<String>,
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
    /// One-based source lines of an earlier Item 8 pointer or a shared Part III notice.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reference_lines: Vec<usize>,
    /// Independently hashed Item 15 appendices or indexed registrant sections.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subsections: Vec<Subsection>,
    pub incorporated_by_reference: bool,
}
#[derive(Serialize)]
pub struct Subsection {
    pub heading_line: usize,
    pub end_line_inclusive: usize,
    pub body_sha256: String,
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
pub fn matches_detail(
    data: &serde_json::Value,
    f: &crate::model::FilingEvidence,
    cik: &str,
) -> bool {
    use serde_json::Value;
    let Some(period) = f.report_date.as_deref().filter(|v| !v.is_empty()) else {
        return false;
    };
    let matches = |path: &str, want: &str| data.pointer(path).and_then(Value::as_str) == Some(want);
    let only_filer = data
        .pointer("/filersInfo/filers")
        .and_then(Value::as_array)
        .is_some_and(|v| v.len() == 1);
    only_filer
        && data.pointer("/filersInfo/count").and_then(Value::as_u64) == Some(1)
        && matches("/filersInfo/filers/0/cik", cik)
        && matches("/filingInfo/accno", &f.accession)
        && matches("/filingInfo/type", &f.form)
        && matches("/filingInfo/withdrawn-flag", "N")
        && matches("/filingInfo/filing-date", &f.filing_date)
        && matches("/filingInfo/period", period)
        && data
            .pointer("/filingDocs/format-files/files/0/seq")
            .and_then(Value::as_u64)
            == Some(1)
        && matches("/filingDocs/format-files/files/0/type", &f.form)
        && matches("/filingDocs/format-files/files/0/doc", &f.primary_document)
        && (!f.form.starts_with("8-")
            || data.pointer("/filingInfo/items").and_then(Value::as_str) == f.items.as_deref())
}

pub fn count_disagrees(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let Some((header, _)) = text.split_once("<DOCUMENT>") else {
        return false;
    };
    field(header, "PUBLIC DOCUMENT COUNT:")
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|count| count != text.matches("<DOCUMENT>").count())
}

struct Part<'a> {
    kind: &'a str,
    name: Option<&'a str>,
    body: &'a str,
}

// EDGAR strips trailing spaces (zero sextets) from some uuencoded rows.
// The length byte fixes the decoded length. Never strip bytes from a binary.
pub fn uudecode(text: &str) -> Option<Vec<u8>> {
    let mut lines = text.lines();
    let header = lines.next()?.strip_prefix("begin 644 ")?;
    if header.is_empty() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(line) = lines.next() {
        if line == "end" {
            return lines.next().is_none().then_some(bytes);
        }
        if line.is_empty() {
            continue;
        }
        let (&count, rest) = line.as_bytes().split_first()?;
        let n = usize::from(count.checked_sub(32)?);
        if n > 45
            || rest.len() > n.div_ceil(3).checked_mul(4)?
            || !rest.iter().all(|c| (32..=96).contains(c))
        {
            return None;
        }
        let mut sextets = rest
            .iter()
            .map(|v| v.saturating_sub(32) & 63)
            .chain(std::iter::repeat(0));
        let mut row = Vec::with_capacity(45);
        for _ in 0..n.div_ceil(3) {
            let (a, b, c, d) = (
                sextets.next()?,
                sextets.next()?,
                sextets.next()?,
                sextets.next()?,
            );
            row.extend([(a << 2) | (b >> 4), (b << 4) | (c >> 2), (c << 6) | d]);
        }
        if u64::try_from(bytes.len().checked_add(n)?).ok()? > MAX_PAYLOAD_BYTES {
            return None;
        }
        bytes.extend_from_slice(row.get(..n)?);
    }
    None
}

/// EDGAR binary attachments have an outer PDF wrapper and a uuencoded body.
/// Do not infer an exhibit number or a signed classification from a filename.
pub fn pdf_body(name: &str, body: &str) -> Option<Vec<u8>> {
    if !name.to_ascii_lowercase().ends_with(".pdf") {
        return None;
    }
    let text = body
        .trim()
        .strip_prefix("<PDF>")?
        .strip_suffix("</PDF>")?
        .trim();
    if text.lines().next()?.strip_prefix("begin 644 ")? != name {
        return None;
    }
    let bytes = uudecode(text)?;
    (bytes.starts_with(b"%PDF-") && bytes.trim_ascii_end().ends_with(b"%%EOF")).then_some(bytes)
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
    let mut primary: Option<Part<'a>> = None;
    let mut first_html = false;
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
            // Some filers repeat the form code on a PDF attachment. Accept
            // that layout only after an unambiguous sequence-one HTML primary.
            if first_html
                && primary.as_ref().is_some_and(|p| p.kind == kind)
                && field(meta, "<SEQUENCE>").and_then(|v| v.parse::<usize>().ok())
                    == i.checked_add(1)
                && part.name.is_some_and(|name| pdf_body(name, body).is_some())
            {
                attachments.push(part);
                continue;
            }
            first_html = i == 0
                && field(meta, "<SEQUENCE>") == Some("1")
                && part.name.is_some_and(|n| {
                    matches!(
                        n.to_ascii_lowercase().rsplit('.').next(),
                        Some("htm" | "html")
                    )
                })
                && !body.trim_start().starts_with("<PDF>");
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

fn markup(doc: &str) -> bool {
    doc.as_bytes()
        .windows(2)
        .any(|pair| matches!(pair, [b'<', b'a'..=b'z' | b'A'..=b'Z' | b'!' | b'?' | b'/']))
}

fn visible(doc: &str) -> Result<(Vec<String>, Vec<String>)> {
    if !markup(doc) {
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
    // Adjacent HTML spans can join the number and title. A complete
    // standard title must match before accepting an unseparated caption.
    if !annual && tail.starts_with(char::is_alphabetic) {
        let expected = match label.as_str() {
            "4.02" => {
                "Non-Reliance on Previously Issued Financial Statements or a Related Audit Report or Completed Interim Review"
            }
            "7.01" => "Regulation FD Disclosure",
            "9.01" => "Financial Statements and Exhibits",
            _ => return None,
        };
        return tail
            .trim_end_matches('.')
            .eq_ignore_ascii_case(expected)
            .then_some(label);
    }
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
    // A quarterly-style label embedded in the financial statements is
    // not the annual business section, even when the statements are longer.
    if annual
        && title
            .rsplit_once(", on page ")
            .is_some_and(|(_, page)| page_number(page.trim_end_matches('.')))
    {
        return None;
    }
    if annual
        && label == "1"
        && (title.starts_with("financial statements")
            || title.starts_with("consolidated financial statements"))
    {
        return None;
    }
    if [
        "of ",
        "in ",
        "is ",
        "above",
        "below",
        "herein",
        "to this ",
        "was ",
        "does ",
        "has been ",
    ]
    .iter()
    .any(|v| title.starts_with(v))
        || (annual && title.starts_with("and item "))
    {
        return None;
    }
    if annual
        && label == "7"
        && (tail.starts_with(".A.") || tail.starts_with(".a."))
        && title.contains("market risk")
    {
        return Some("7A".into());
    }
    Some(label)
}

// Some annual reports print a bare "PART II" and "Item 8" on every page.
// Suppress those boundaries only in reports that also contain a titled heading
// for the same item. The lines remain visible and part of the section hash.
fn remove_running_heads(
    lines: &[String],
    cuts: &mut Vec<(usize, Vec<String>)>,
    pattern: &regex::Regex,
) {
    let mut titled = BTreeSet::new();
    let mut pairs = BTreeMap::<String, Vec<(usize, usize)>>::new();
    for (idx, codes) in cuts.iter() {
        let [label] = codes.as_slice() else { continue };
        let Some(line) = lines.get(*idx) else {
            continue;
        };
        let Some(tail) = pattern.captures(line).and_then(|c| c.get(2)) else {
            continue;
        };
        let list = tail.as_str().trim().strip_prefix(',').is_some_and(|rest| {
            rest.split(',')
                .all(|v| ANNUAL.contains(&v.trim().to_ascii_uppercase().as_str()))
        });
        if !list && tail.as_str().contains(char::is_alphabetic) {
            titled.insert(label.clone());
        } else if (list || tail.as_str().trim().is_empty())
            && let Some(prev) = idx.checked_sub(1)
            && lines.get(prev).is_some_and(|l| {
                l.len() <= 10
                    && matches!(
                        l.to_ascii_uppercase().as_str(),
                        "PART I" | "PART II" | "PART III" | "PART IV"
                    )
            })
        {
            pairs.entry(label.clone()).or_default().push((prev, *idx));
        }
    }
    let mut skip = BTreeSet::new();
    let repeated = pairs.values().any(|v| v.len() > 1);
    for (label, positions) in pairs {
        if repeated && titled.contains(&label) {
            for (part, item) in positions {
                skip.insert(part);
                skip.insert(item);
            }
        }
    }
    // A page break can also repeat just "Part I". Keep the first
    // boundary and any real transition between different parts.
    let mut last_part = None;
    cuts.retain(|(i, codes)| {
        if skip.contains(i) {
            return false;
        }
        if codes.is_empty()
            && let Some(line) = lines.get(*i)
        {
            let header = line.trim_end_matches('.').to_ascii_uppercase();
            if header.starts_with("PART ") {
                let repeated = last_part.as_ref() == Some(&header);
                last_part = Some(header);
                return !repeated;
            }
        }
        true
    });
}

fn page_number(s: &str) -> bool {
    let s = s.trim_matches([' ', '|']);
    let number = |v: &str| !v.is_empty() && v.len() <= 4 && v.bytes().all(|c| c.is_ascii_digit());
    let financial = |v: &str| {
        v.strip_prefix(['F', 'f', 'S', 's'])
            .and_then(|v| v.trim_start().strip_prefix(['-', '–', '—']))
            .is_some_and(|v| number(v.trim()))
    };
    number(s)
        || financial(s)
        || s.split_once(['-', '–', '—'])
            .is_some_and(|(a, b)| number(a.trim()) && number(b.trim()))
}

// The schedule or statement page in a contents table may sit in
// its own cell, on the next line, or after a trailing empty column.
fn toc_page(line: &str) -> bool {
    line.trim_end_matches([' ', '|'])
        .rsplit_once('|')
        .is_some_and(|(_, v)| page_number(v))
}

fn annual_subheadings(
    lines: &[String],
    cuts: &mut Vec<(usize, Vec<String>)>,
    pattern: &regex::Regex,
) {
    let mut previous_title = None;
    let mut page_heads = BTreeMap::<String, usize>::new();
    let at_page = |i: usize| {
        lines.get(..i).is_some_and(|before| {
            before.iter().rev().take(3).any(|s| {
                s.eq_ignore_ascii_case("table of contents") || s.eq_ignore_ascii_case("part ii")
            })
        })
    };
    for (i, labels) in cuts.iter() {
        if labels.len() == 1
            && at_page(*i)
            && let Some(line) = lines.get(*i)
        {
            let count = page_heads.entry(line.to_ascii_lowercase()).or_default();
            *count = count.saturating_add(1);
        }
    }
    let mut last = String::new();
    let mut previous_heading = 0;
    cuts.retain(|(idx, codes)| {
        let Some(line) = lines.get(*idx) else {
            return true;
        };
        let [label] = codes.as_slice() else {
            last.clear();
            return true;
        };
        if label == &last && evidence::continuation(lines, *idx, label, previous_heading) {
            return false;
        }
        previous_heading = *idx;
        let current = annual::continuation_title(line, lines.get(idx.saturating_add(1)), pattern);
        if let Some((ref key, continued)) = current
            && label == &last
        {
            let same = Some(key) == previous_title.as_ref();
            let numbered = idx
                .checked_sub(1)
                .and_then(|i| lines.get(i))
                .is_some_and(|s| page_number(s));
            if key == "table of contents"
                || (key == "index" || key == "a index") && at_page(*idx)
                || (numbered
                    && same
                    && lines.get(idx.saturating_add(1)).is_some_and(|s| {
                        s.eq_ignore_ascii_case("director independence. (continued)")
                    }))
                || (numbered
                    && same
                    && key.ends_with("related stock")
                    && lines.get(idx.saturating_add(1)).is_some_and(|s| {
                        s.trim_end_matches(" (Continued)").eq_ignore_ascii_case(
                            "holder matters and issuer purchases of equity securities.",
                        )
                    }))
                || (numbered
                    && continued
                    && key == "managements discussion and analysis"
                    && previous_title.as_deref().is_some_and(|s: &str| {
                        s.starts_with("managements discussion and analysis of financial")
                    }))
            {
                return false;
            }
        }
        if label == &last
            && let Some((ref key, true)) = current
            && Some(key) == previous_title.as_ref()
        {
            return false;
        }
        // Recurring navigation headers must appear at three page breaks
        // and match the immediately active section title.
        if label == &last
            && at_page(*idx)
            && current
                .as_ref()
                .is_some_and(|(key, _)| Some(key) == previous_title.as_ref())
            && page_heads
                .get(&line.to_ascii_lowercase())
                .is_some_and(|n| *n >= 3)
        {
            return false;
        }
        previous_title = current.map(|v| v.0);
        let lower = line.to_ascii_lowercase();
        let rest = lower
            .trim_start_matches([' ', '|'])
            .strip_prefix("item")
            .map(|s| s.trim_start_matches([' ', '|']))
            .unwrap_or_default();
        // Item 15(b) continues Item 15. A standalone amendment may only
        // have the subsection, so require its parent in the same section.
        if label == &last
            && rest
                .strip_prefix(&label.to_ascii_lowercase())
                .is_some_and(|s| {
                    ["(a)", "(b)", "(c)", "(d)"]
                        .iter()
                        .any(|p| s.trim_start_matches([' ', '.']).starts_with(p))
                })
        {
            return false;
        }
        if label == "1"
            && rest.trim_end_matches(['.', ' ', '|']) == "1"
            && lines.get(idx.saturating_add(1)).is_some_and(|v| {
                let t = v.to_ascii_lowercase();
                t.starts_with("financial statements")
                    || t.starts_with("consolidated financial statements")
            })
        {
            return false;
        }
        last.clone_from(label);
        true
    });
}

fn statement_pointer(lines: &[String]) -> bool {
    let text = lines
        .iter()
        .filter(|s| !page_number(s))
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let text = text.strip_suffix(" as a smaller reporting company, we are not required to provide supplementary financial information.").unwrap_or(&text);
    let text = text
        .strip_suffix(" see also index to financial statements below.")
        .unwrap_or(text);
    let points_to = [
        "page f-",
        "pages f-",
        "following item 15",
        "following item 16",
        "see the index to financial statements",
        "index to consolidated financial statements",
        "in a separate section of this report following part iv",
        "following the signature page",
        "set forth on pages ",
        "listed in the index appearing under item 15(a)(1)",
        "contained in part iv, item 15 of this form 10-k",
        "contained in part iv of this form 10-k and is hereby incorporated herein by reference",
        "set forth immediately following the signature pages",
        "beginning on page",
        "commencing on page",
        "begin on page",
        "see pages ",
    ]
    .iter()
    .any(|s| text.contains(s));
    let label = text.contains("financial statements")
        || text.starts_with("see pages ")
        || text.starts_with("the information required by this item")
        || text.starts_with("the information called for by item 8")
        || text.starts_with("this information appears following");
    // Avoid swallowing an additional disclosure alongside the reference.
    (points_to
        && label
        && !text.contains(['$', '%', '|', ';'])
        && !text.trim_end_matches('.').contains(". ")
        && ![
            "except",
            "however",
            "restat",
            "material",
            "going concern",
            "disagree",
            "omitted",
            "not included",
            "non-reliance",
        ]
        .iter()
        .any(|s| text.contains(s)))
        || text == "the response to this item is submitted as a separate section of this report."
        || text=="the response to this item is submitted in a separate section of this form 10-k."
        || (text.starts_with("the report of independent registered public accounting firm, our consolidated financial statements, and the accompanying notes to consolidated financial statements that are filed as part of this annual report are listed under ") && text.ends_with("and are set forth immediately following the signature pages of this annual report.") && text.contains("item 15. exhibits, financial statement schedules"))
}

fn items(lines: &[String], annual: bool, issues: &mut BTreeSet<String>) -> Result<Vec<Item>> {
    let pattern = regex::Regex::new(if annual {
        r"(?i)^[\s|]*item[\s|]*([0-9]{1,2}[a-c]?)(.*)$"
    } else {
        r"(?i)^[\s|]*items?[\s|]*([0-9]\.[0-9]{2})(.*)$"
    })
    .map_err(|e| Error::Invalid(format!("item pattern: {e}")))?;
    let continuation = regex::Regex::new(
        r"(?i)^\s*(?:,|;|/|&|\band\b)\s*(?:and\s+)?(?:items?\s+)?([0-9]\.[0-9]{2})\b",
    )
    .map_err(|e| Error::Invalid(format!("item continuation pattern: {e}")))?;
    let business_properties =
        regex::Regex::new(r"(?i)^[\s|]*items?\s+1\.?\s*(?:and|&)\s*(?:item\s+)?2\b")
            .map_err(|e| Error::Invalid(e.to_string()))?;
    let variant_pattern = annual.then(annual::variants).transpose()?;
    let mut cuts = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let combined;
        let text = if (line.eq_ignore_ascii_case("item") || line.eq_ignore_ascii_case("items"))
            && let Some(next) = lines.get(idx.saturating_add(1)).filter(|s| s.len() <= 1024)
        {
            combined = format!("{line} {next}");
            combined.as_str()
        } else {
            line.as_str()
        };
        let mut labels = Vec::new();
        if annual && indexed::combined_discussion(text) {
            labels.extend(["7".to_string(), "7A".to_string()]);
        } else if annual
            && (business_properties.is_match(text)
                || text
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case("Item 1. Business and Item 2. Properties"))
        {
            labels.extend(["1".to_string(), "2".to_string()]);
        } else if let Some(label) = variant_pattern
            .as_ref()
            .and_then(|p| annual::variant(text, lines.get(idx.saturating_add(1)), p))
            .or_else(|| heading(text, annual, &pattern))
        {
            labels.push(label);
            if !annual
                && let Some(mut rest) = pattern
                    .captures(text)
                    .and_then(|c| c.get(2))
                    .map(|m| m.as_str())
            {
                for _ in 0..32 {
                    let Some(code) = continuation.captures(rest).and_then(|c| c.get(1)) else {
                        break;
                    };
                    labels.push(code.as_str().to_owned());
                    rest = rest.get(code.end()..).unwrap_or_default();
                }
                if continuation.is_match(rest) {
                    return Err(Error::Limit("combined 8-K items".into()));
                }
                if labels.len() > 1 {
                    issues.insert(format!(
                        "combined 8-K heading on line {} shares one body across items {}",
                        idx.saturating_add(1),
                        labels.join(", ")
                    ));
                }
            }
        }
        if annual
            && !labels.is_empty()
            && (indexed::embedded(lines, idx, &labels, &cuts)
                || evidence::cross_reference(lines, idx))
        {
            continue;
        }
        if annual
            && !labels.is_empty()
            && annual::citation(text, idx.checked_sub(1).and_then(|i| lines.get(i)))
        {
            continue;
        }
        // A quarterly caption embedded in a 10-K still terminates the preceding
        // section, but cannot stand in for the differently titled annual item.
        let quarterly = annual && !labels.is_empty() && indexed::quarterly_caption(lines, idx);
        if quarterly {
            labels.clear();
        }
        if quarterly
            || !labels.is_empty()
            || (annual && indexed::entity_cover(lines, idx))
            || (line.len() < 24
                && matches!(
                    line.trim_end_matches('.').to_ascii_uppercase().as_str(),
                    "SIGNATURES" | "SIGNATURE" | "PART I" | "PART II" | "PART III" | "PART IV"
                ))
        {
            if cuts.len() >= 10_000 {
                return Err(Error::Limit("filing item boundaries".into()));
            }
            cuts.push((idx, labels));
        }
    }
    if let Some(variants) = &variant_pattern {
        remove_running_heads(lines, &mut cuts, &pattern);
        evidence::running_heads(lines, &mut cuts);
        annual_subheadings(lines, &mut cuts, variants);
        indexed::correct_captions(lines, &mut cuts);
        indexed::recover(lines, &mut cuts);
        indexed::paired_statements(lines, &mut cuts);
        evidence::paired_reference(lines, &mut cuts);
        evidence::recover(lines, &mut cuts);
        if cuts.len() > 10_000 {
            return Err(Error::Limit("filing item boundaries".into()));
        }
    }
    let mut candidates = BTreeMap::<String, Vec<(usize, usize, Option<usize>)>>::new();
    for (i, (start, codes)) in cuts.iter().enumerate() {
        let end = cuts.get(i.saturating_add(1)).map_or(lines.len(), |c| c.0);
        let body = lines.get(start.saturating_add(1)..end).unwrap_or_default();
        // A title followed by a stand-alone page number in a contents
        // table can be longer than an actual "None." disclosure.
        let repeated_later = |code: &String| {
            cuts.iter()
                .skip(i.saturating_add(1))
                .any(|(_, labels)| labels.contains(code))
        };
        let toc = annual
            && lines.get(*start).is_some_and(|title| {
                let split_title = title.trim_end_matches(['|', ' ', '—', '–', '-']).len() <= 12
                    || (title.len() <= 17 && codes.len() == 2);
                if *start < 400
                    && codes.iter().any(|c| c == "16")
                    && title
                        .trim_end_matches([' ', '.', '|'])
                        .eq_ignore_ascii_case("item 16")
                    && lines
                        .get(start.saturating_add(1))
                        .is_some_and(|s| s.eq_ignore_ascii_case("signatures"))
                    && lines
                        .get(start.saturating_add(2))
                        .is_some_and(|s| page_number(s))
                    && start
                        .checked_sub(1)
                        .and_then(|i| lines.get(i))
                        .is_some_and(|s| page_number(s))
                {
                    return true;
                }
                if *start < 400 && indexed::empty_index_cell(lines, *start, body, &pattern) {
                    return true;
                }
                if ((*start < 600
                    && title.to_ascii_lowercase().contains("form 10-k summary")
                    && title.ends_with('|')
                    && body.first().is_some_and(|s| {
                        page_number(s)
                            || s.starts_with("Signatures |")
                            || s.starts_with("You should rely only on the information")
                    }))
                    || (title.contains("........")
                        && title.ends_with(|c: char| c.is_ascii_digit())))
                    && codes.iter().any(repeated_later)
                {
                    return true;
                }
                if *start < 200
                && body.is_empty()
                && title.eq_ignore_ascii_case(
                    "item 9c. disclosure regarding foreign jurisdictions that prevent inspections",
                )
                && lines
                    .get(start.saturating_add(1))
                    .is_some_and(|s| s.eq_ignore_ascii_case("part iii"))
                && lines.get(..*start).is_some_and(|prior| {
                    prior
                        .iter()
                        .rev()
                        .take(12)
                        .filter(|s| annual::contents_number(s))
                        .count()
                        >= 4
                })
            {
                return true;
            }
                if title.eq_ignore_ascii_case("item 1: business")
                    && body
                        .first()
                        .is_some_and(|l| l.eq_ignore_ascii_case("contents of item 1 | page"))
                    && body.iter().filter(|l| page_number(l)).count() >= 20
                    && codes.iter().any(repeated_later)
                {
                    return true;
                }
                if toc_page(title) {
                    return true;
                }
                // A legitimate split Item 8 can end a page, immediately
                // before the audit report on the next page.
                if split_title
                    && codes.iter().any(|c| c == "8")
                    && body.get(1).is_some_and(|l| page_number(l))
                    && annual::starts_statements(body)
                {
                    return false;
                }
                (split_title && body.iter().take(2).any(|l| page_number(l)))
                    || (*start < 400
                        && codes.iter().any(repeated_later)
                        && (body.first().is_some_and(|l| annual::contents_number(l))
                            || indexed::directory(lines, *start, body, &pattern)
                            || title
                                .trim_end_matches([' ', '|'])
                                .rsplit_once('|')
                                .is_some_and(|(_, n)| annual::contents_number(n))
                            || (split_title
                                && annual::title_only_index(lines, *start, body, &pattern))
                            || (split_title
                                && body
                                    .iter()
                                    .take(3)
                                    .any(|l| toc_page(l) || annual::contents_number(l)))
                            || (body.get(2).is_some_and(|l| page_number(l))
                                && body.iter().take(2).all(|l| l.len() < 140))))
            });
        let score = if toc {
            None
        } else {
            Some(body.iter().fold(0usize, |n, l| n.saturating_add(l.len())))
        };

        for code in codes {
            candidates
                .entry(code.clone())
                .or_default()
                .push((*start, end, score));
        }
    }
    let mut out = Vec::new();
    for (code, entries) in candidates {
        let mut selected = entries.iter().max_by_key(|v| v.2);
        let mut subsections = Vec::new();
        if annual
            && matches!(code.as_str(), "7" | "7A" | "8")
            && let Some(sections) = indexed::registrants(lines, &entries)
        {
            selected = entries.iter().find(|v| v.2.is_some());
            subsections = sections;
        }
        if annual && code == "15" {
            let mut substantive = entries.iter().filter(|e| e.2.is_some_and(|n| n >= 40));
            if let (Some(parent), Some(child), None) =
                (substantive.next(), substantive.next(), substantive.next())
                && let Some(appendix) =
                    annual::appendix(lines, (parent.0, parent.1), (child.0, child.1))
            {
                selected = Some(parent);
                subsections.push(appendix);
            }
        }
        let Some(&(start, end, Some(size))) = selected else {
            continue;
        };
        let title = lines
            .get(start)
            .ok_or_else(|| Error::Integrity("item start".into()))?;
        let body = lines
            .get(start.saturating_add(1)..end)
            .unwrap_or_default()
            .join("\n");
        let mut reference_lines = Vec::new();
        let competing = entries
            .iter()
            .filter(|v| v.2.is_some_and(|n| n >= 40))
            .count();
        if annual && code == "8" && subsections.is_empty() && competing > 1 && size > 5000 {
            let lower = body.to_ascii_lowercase();
            if lower.contains("balance sheets")
                && lower.contains("cash flows")
                && (lower.contains("independent registered public accounting firm")
                    || lines
                        .get(start.saturating_sub(80)..start)
                        .is_some_and(|prior| {
                            prior.iter().any(|s| {
                                s.eq_ignore_ascii_case(
                                    "report of independent registered public accounting firm",
                                )
                            }) && prior.iter().any(|s| {
                                s.eq_ignore_ascii_case("opinion on the financial statements")
                            })
                        })
                    || (lower.contains("notes to consolidated financial statements")
                        && lower.contains("statements of operations")
                        && lines.get(..start).is_some_and(|prior| {
                            prior.iter().rev().take(100).any(|v| {
                                v.len() < 160
                                    && v.to_ascii_lowercase()
                                        .contains("independent registered public accounting firm")
                            })
                        })))
            {
                for &(first, after, score) in &entries {
                    if first < start
                        && score.is_some_and(|n| n >= 40)
                        && lines
                            .get(first.saturating_add(1)..after)
                            .is_some_and(|body| {
                                (score.is_some_and(|n| n <= 380) && statement_pointer(body))
                                    || evidence::index_pointer(body)
                            })
                    {
                        reference_lines.push(first.saturating_add(1));
                    }
                }
            }
        }
        if competing
            .saturating_sub(reference_lines.len())
            .saturating_sub(subsections.len())
            > 1
        {
            issues.insert(format!("Item {code} has multiple substantive candidates"));
        }
        let shared = if annual {
            evidence::dual_notice(lines, start, &code, &pattern)
                .map(|(proxy, omission)| {
                    reference_lines.push(proxy);
                    (omission, true)
                })
                .or_else(|| annual::shared_notice(lines, start, &code, &pattern))
                .or_else(|| evidence::notice(lines, start, &code, &pattern))
        } else {
            None
        };
        if let Some((line, _)) = shared {
            reference_lines.push(line);
        }
        let inline = if annual && size == 0 {
            evidence::inline(title, &code)
        } else {
            None
        };
        if size == 0
            && inline.is_none()
            && shared.is_none()
            && !(annual
                && [
                    "not required for smaller reporting companies",
                    "[not required]",
                    "no matters require disclosure",
                    ": n/a",
                ]
                .iter()
                .any(|v| {
                    title
                        .to_ascii_lowercase()
                        .trim_end_matches('.')
                        .ends_with(v)
                }))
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
            reference_lines,
            subsections,
            occurrences: entries.iter().map(|v| v.0.saturating_add(1)).collect(),
            incorporated_by_reference: inline == Some(true)
                || shared.is_some_and(|(_, proxy)| proxy)
                || body
                    .to_ascii_lowercase()
                    .contains("incorporated by reference"),
        });
    }
    out.sort_by_key(|s| s.heading_line);
    Ok(out)
}

// Only interpret dates whose order is explicit or follows a supported US cover format.
fn report_date(text: &str) -> Option<String> {
    let mut date = text
        .replace(',', ", ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // Only repair a fused month/day or a grammatically valid English ordinal.
    // The normal calendar parser still verifies the month, day and year.
    if let Some((left, year)) = date.split_once(", ")
        && let Some(start) = left.find(|c: char| c.is_ascii_digit())
        && let Some(month) = left.get(..start).map(str::trim_end)
        && !month.is_empty()
        && month.bytes().all(|b| b.is_ascii_alphabetic())
        && let Some(token) = left.get(start..)
    {
        let digits = token.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let day = digits.parse::<u8>().ok()?;
        let suffix = token.strip_prefix(digits)?;
        let expected = match day {
            1 | 21 | 31 => "st",
            2 | 22 => "nd",
            3 | 23 => "rd",
            _ => "th",
        };
        if !suffix.is_empty() && !suffix.eq_ignore_ascii_case(expected) {
            return None;
        }
        date = format!("{month} {digits}, {year}");
    }
    [
        "[year]-[month]-[day]",
        "[year][month][day]",
        "[month repr:long case_sensitive:false] [day padding:none], [year]",
        "[month repr:short case_sensitive:false] [day padding:none], [year]",
        "[month padding:none]/[day padding:none]/[year]",
    ]
    .iter()
    .find_map(|pattern| {
        let format = time::format_description::parse_borrowed::<2>(pattern).ok()?;
        time::Date::parse(&date, &format)
            .ok()
            .map(|day| day.to_string())
    })
}

pub fn fiscal_cover(lines: &[String]) -> Option<String> {
    let mut dates = BTreeSet::new();
    for (i, line) in lines.iter().take(70).enumerate() {
        if line.len() > 150 {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let Some(date) = lower.strip_prefix("for the fiscal year ended") else {
            continue;
        };
        let candidate = if date.trim().is_empty() {
            let next = lines.get(i.saturating_add(1))?;
            if next.eq_ignore_ascii_case("commission file") {
                lines.get(i.saturating_add(2))?
            } else {
                next
            }
        } else {
            date.trim()
        };
        if candidate.len() <= 32
            && let Some(day) = report_date(candidate)
        {
            dates.insert(day);
        }
    }
    (dates.len() == 1).then(|| dates.pop_first()).flatten()
}

fn cover_period(
    doc: Option<&IxbrlDocument>,
    header: Option<&String>,
    amended: bool,
    issues: &mut BTreeSet<String>,
) -> Option<String> {
    use super::types::XbrlPeriod;
    let mut dates = BTreeSet::new();
    if let Some(raw) = header {
        if let Some(day) = report_date(raw) {
            dates.insert(day);
        } else {
            issues.insert("invalid submission period end".into());
        }
    }
    for fact in doc.into_iter().flat_map(|d| &d.facts).filter(|f| !f.nil) {
        match fact.concept.as_str() {
            "dei:AmendmentFlag" => {
                let flag = fact.amendment_flag();
                if flag != Some(amended) {
                    issues.insert("cover amendment flag unclear or inconsistent with form".into());
                }
            }
            "dei:DocumentPeriodEndDate" => {
                let Some(day) = report_date(&fact.text) else {
                    issues.insert("unrecognized cover period end".into());
                    continue;
                };
                let context_end =
                    doc.and_then(|d| d.contexts.get(&fact.context_ref))
                        .and_then(|c| match &c.period {
                            XbrlPeriod::Duration { end, .. }
                            | XbrlPeriod::Instant { date: end } => Some(end),
                            XbrlPeriod::Forever => None,
                        });
                if context_end != Some(&day) {
                    issues.insert("cover period end lacks a matching XBRL context".into());
                }
                dates.insert(day);
            }
            _ => {}
        }
    }
    if dates.len() > 1 {
        issues.insert("conflicting report period ends".into());
        return None;
    }
    dates.pop_first()
}

/// Parse HTML, text or a complete EDGAR submission. Visible lines include the
/// cover, signatures, tables and material outside recognized item boundaries.
pub fn parse(
    bytes: &[u8],
    form: Option<&str>,
    cik: Option<&str>,
    expected: Option<&str>,
) -> Result<Filing> {
    parse_with_exhibits(bytes, form, cik, expected, &[])
}

/// Include resources and facts from other documents in the same EDGAR
/// inline filing set. The source hash and visible lines remain the primary's.
/// Callers must bind each exhibit to the filing detail and retain its digest.
pub fn parse_with_exhibits(
    bytes: &[u8],
    form: Option<&str>,
    cik: Option<&str>,
    expected: Option<&str>,
    exhibits: &[Vec<u8>],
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
    let inline_xbrl = if !markup(part.body) {
        None
    } else {
        match super::ixbrl::parse_set(part.body.as_bytes(), exhibits) {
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
        }
    };
    let mut report_period_end = cover_period(
        inline_xbrl.as_ref(),
        submission_header.get("period_end"),
        amendment,
        &mut issues,
    );
    if annual
        && !cover_facts.contains_key("dei:DocumentPeriodEndDate")
        && let Some(day) = fiscal_cover(&lines)
    {
        if report_period_end.as_ref().is_some_and(|d| d != &day) {
            issues.insert("fiscal cover disagrees with submission period".into());
        } else {
            report_period_end = Some(day);
        }
    }
    let mut identities = BTreeSet::new();
    for id in submission_header.get("cik").into_iter().chain(
        cover_facts
            .get("dei:EntityCentralIndexKey")
            .into_iter()
            .flatten(),
    ) {
        let raw = id.trim();
        let norm = raw.trim_start_matches('0');
        if norm.is_empty() || raw.len() > 10 || !raw.bytes().all(|b| b.is_ascii_digit()) {
            issues.insert("invalid issuer CIK in filing".into());
        } else {
            identities.insert(norm);
        }
    }
    if identities.len() > 1 {
        issues.insert("conflicting issuer CIKs in filing".into());
    }
    if let Some(doc) = &inline_xbrl {
        for fact in doc
            .facts
            .iter()
            .filter(|f| f.concept == "dei:EntityCentralIndexKey" && !f.nil)
        {
            let valid = doc.contexts.get(&fact.context_ref).is_some_and(|ctx| {
                matches!(
                    ctx.entity_scheme.as_str(),
                    "http://www.sec.gov/CIK" | "https://www.sec.gov/CIK"
                ) && ctx.entity_id.trim_start_matches('0')
                    == fact.text.trim().trim_start_matches('0')
            });
            if !valid {
                issues.insert("cover CIK lacks a matching SEC context".into());
            }
        }
    }
    let mut attachments = Vec::new();
    for other in others {
        let mut rendered = None;
        if supported(other.kind) {
            issues.insert(
                "additional PDF tagged with primary form type requires exhibit review".into(),
            );
        }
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
    if !annual && labels.contains("9.01") {
        let mut exhibits = BTreeSet::new();
        for attachment in &attachments {
            if !attachment.kind.starts_with("EX-") || attachment.kind.starts_with("EX-101") {
                continue;
            }
            if let Some(name) = attachment.filename.as_deref()
                && attachment.lines.as_ref().is_some_and(|l| !l.is_empty())
            {
                if !exhibits.insert(name) {
                    issues.insert(format!("duplicate exhibit {name}"));
                }
            } else {
                issues.insert(format!("{} exhibit text unavailable", attachment.kind));
            }
        }
        if exhibits.is_empty() {
            issues.insert("Item 9.01 present without embedded readable exhibits".into());
        } else {
            for link in &links {
                let name = link
                    .split(['#', '?'])
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches("./");
                let lower = name.to_ascii_lowercase();
                if !name.contains('/')
                    && [".htm", ".html", ".txt", ".pdf"]
                        .iter()
                        .any(|s| lower.ends_with(s))
                    && Some(name) != part.name
                    && !exhibits.contains(name)
                {
                    issues.insert(format!(
                        "linked document {name} missing from readable exhibits"
                    ));
                }
            }
        }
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
        report_period_end,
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
    #[test]
    fn compact_current_report_titles_require_the_whole_caption() {
        let lines=["Item 4.02Non-Reliance on Previously Issued Financial Statements or a Related Audit Report or Completed Interim Review.","Restatement required.","Item 4.02Non-Reliance was discussed last year.","Item 7.01Regulation FD Disclosure","Other information","Item 9.01Financial Statements and Exhibits","Exhibit 99.1"].map(String::from);
        let got = super::items(&lines, false, &mut std::collections::BTreeSet::new());
        assert!(got.is_ok_and(|v| v.len() == 3
            && v.first().is_some_and(|n| n.item == "4.02"
                && n.occurrences == [1]
                && n.end_line_inclusive == 3)));
    }

    use super::*;
    #[test]
    fn month_and_ordinal_must_be_unambiguous() {
        for text in ["December 31st, 2025", "DECEMBER31, 2025"] {
            assert_eq!(report_date(text).as_deref(), Some("2025-12-31"));
        }
        for text in [
            "December 11st, 2025",
            "December 31th, 2025",
            "February29, 2025",
            "December 3 1, 2025",
            "Dec 31st, 2025 or 2026",
        ] {
            assert!(report_date(text).is_none());
        }
    }

    #[test]
    fn legacy_cover_requires_one_valid_date() {
        let mut lines = vec![
            "For the fiscal year ended".into(),
            "Commission File".into(),
            "December 31, 2018".into(),
        ];
        assert_eq!(fiscal_cover(&lines).as_deref(), Some("2018-12-31"));
        lines.push("For the fiscal year ended June 30, 2019".into());
        assert_eq!(fiscal_cover(&lines), None);
        assert_eq!(
            fiscal_cover(&["For the fiscal year ended February 30, 2020".into()]),
            None
        );
    }

    #[test]
    fn count_comparison_requires_a_header_not_body_text() {
        assert!(count_disagrees(b"PUBLIC DOCUMENT COUNT: 2\n<DOCUMENT>body"));
        assert!(!count_disagrees(
            b"PUBLIC DOCUMENT COUNT: 1\n<DOCUMENT>body"
        ));
        assert!(!count_disagrees(b"<DOCUMENT>\nPUBLIC DOCUMENT COUNT: 2"));
    }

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

    #[test]
    fn shared_and_plain_headings_preserve_non_reliance() -> Result<()> {
        for heading in [
            "Items 2.02 and 4.02",
            "Item 2.02, Item 4.02",
            "Item 2.02 and Item 4.02",
        ] {
            let html = format!(
                "<p>{heading} - Corrected results</p><p>Revised financials.</p><p>Item 8.01 Other events</p><p>Other news.</p>"
            );
            let doc = parse(html.as_bytes(), Some("8-K"), None, None)?;
            assert_eq!(
                doc.items
                    .iter()
                    .map(|i| i.item.as_str())
                    .collect::<Vec<_>>(),
                ["2.02", "4.02", "8.01"]
            );
            assert!(doc.issues.iter().any(|i| i.contains("combined 8-K")));
        }
        let plain=b"Item 2.02 Results\nRevenue < $50m.\nItem 4.02 Non-Reliance\nPrior statements unreliable.";
        let doc = parse(plain, Some("8-K"), None, None)?;
        assert!(doc.issues.is_empty(), "{:?}", doc.issues);
        assert!(doc.items.iter().any(|i| i.item == "4.02"));
        Ok(())
    }

    #[test]
    fn unrelated_files_do_not_satisfy_exhibit_disclosure() -> Result<()> {
        let xml = br#"<DOCUMENT>
<TYPE>8-K
<FILENAME>report.htm
<TEXT><p>Item 9.01 Exhibits</p><a href="release.htm">99.1 Earnings release</a></TEXT></DOCUMENT>
<DOCUMENT>
<TYPE>XML
<FILENAME>summary.xml
<TEXT><root/></TEXT></DOCUMENT>"#;
        let report = parse(xml, None, None, None)?;
        assert!(report.issues.iter().any(|i| i.contains("without embedded")));
        let another = String::from_utf8_lossy(xml)
            .replace(">XML", ">EX-99.2")
            .replace("summary.xml", "other.htm")
            .replace("<root/>", "Different exhibit");
        let report = parse(another.as_bytes(), None, None, None)?;
        assert!(
            report.issues.iter().any(|i| i.contains("release.htm")),
            "{:?}",
            report.issues
        );
        Ok(())
    }

    #[test]
    fn conflicting_ciks_are_flagged_even_without_requested_issuer() -> Result<()> {
        let fact = r#"<ix:nonNumeric name="dei:EntityCentralIndexKey" contextRef="c">0000000002</ix:nonNumeric>"#;
        let body = format!("<p>Item 8.01 Other events</p><p>News.</p>{fact}");
        let submission = format!(
            "CENTRAL INDEX KEY: 0000000001\n<DOCUMENT>\n<TYPE>8-K\n<FILENAME>report.htm\n<TEXT>{body}</TEXT></DOCUMENT>"
        );
        let mixed = format!("{body}{}", fact.replace("0000000002", "0000000001"));
        for raw in [submission, mixed] {
            let report = parse(raw.as_bytes(), Some("8-K"), None, None)?;
            assert!(
                report
                    .issues
                    .iter()
                    .any(|i| i.contains("conflicting issuer CIK"))
            );
        }
        Ok(())
    }

    #[test]
    fn annual_sections_span_page_headers_and_ignore_embedded_quarterly_labels() -> Result<()> {
        let text=b"Item 1: Business\nProducts and customers.\nItem 8. Financial statements\nFirst page.\nPART II\nItem 8\nSecond page.\nPART II\nItem 8\nItem 1: Financial Statements\nConsolidated financial statements extending past the business section.\nItem 9. Changes\nDetails.";
        let doc = parse(text, Some("10-K"), None, None)?;
        let business = doc
            .items
            .iter()
            .find(|i| i.item == "1")
            .ok_or_else(|| Error::Invalid("business".into()))?;
        assert_eq!(business.heading_line, 1);
        let statements = doc
            .items
            .iter()
            .find(|i| i.item == "8")
            .ok_or_else(|| Error::Invalid("statements".into()))?;
        assert_eq!(
            (statements.heading_line, statements.end_line_inclusive),
            (3, 11)
        );
        assert_eq!(doc.lines.len(), 13);
        Ok(())
    }

    #[test]
    fn repeated_part_headers_do_not_end_a_business_description() -> Result<()> {
        let doc=parse(b"Part I\nItem 1. Business\nCompetition\n1\nPart I\nRegulation\nPart II\nItem 5. Market\nPrices",Some("10-K"),None,None)?;
        assert_eq!(doc.items.first().map(|i| i.end_line_inclusive), Some(6));
        Ok(())
    }

    #[test]
    fn contents_page_ranges_do_not_compete_with_short_exhibits() -> Result<()> {
        let doc=parse(b"Item 15.\nExhibits, Financial Statement Schedules.\n39-42\nPart IV\nItem 15. Exhibits\nIndex.",Some("10-K"),None,None)?;
        assert_eq!(doc.items.first().map(|i| i.heading_line), Some(5));
        Ok(())
    }

    #[test]
    fn annual_cover_must_agree_with_period_and_amendment_status() -> Result<()> {
        let raw = r#"<xbrli:context id="fy"><xbrli:entity><xbrli:identifier scheme="http://www.sec.gov/CIK">0000000001</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:startDate>2023-10-01</xbrli:startDate><xbrli:endDate>2024-09-28</xbrli:endDate></xbrli:period></xbrli:context>
        <ix:nonNumeric name="dei:DocumentPeriodEndDate" contextRef="fy">September 28, 2024</ix:nonNumeric>
        <ix:nonNumeric name="dei:AmendmentFlag" contextRef="fy">false</ix:nonNumeric>
        <p>Item 1 Business</p><p>Retail.</p><p>Item 1A Risks</p><p>Demand.</p>
        <p>Item 7 Discussion</p><p>Results.</p><p>Item 8 Financial statements</p><p>Accounts.</p>
        <p>Item 9A Controls</p><p>Opinion.</p><p>Item 15 Exhibits</p><p>Index.</p>"#;
        let annual = |s: &str| parse(s.as_bytes(), Some("10-K"), None, None);
        let valid = annual(raw)?;
        assert_eq!(valid.report_period_end.as_deref(), Some("2024-09-28"));
        assert!(valid.issues.is_empty(), "{:?}", valid.issues);
        let wrong = annual(&raw.replace("28, 2024", "28, 2023"))?;
        assert!(wrong.issues.iter().any(|s| s.contains("cover period end")));
        let amended = annual(&raw.replace("false", "true"))?;
        assert!(amended.issues.iter().any(|s| s.contains("amendment flag")));
        let submitted = format!(
            "CONFORMED PERIOD OF REPORT: 20230928\n<DOCUMENT>\n<TYPE>10-K\n<TEXT>{raw}</TEXT></DOCUMENT>"
        );
        let conflict = annual(&submitted)?;
        assert!(conflict.report_period_end.is_none());
        assert!(conflict.issues.contains("conflicting report period ends"));
        Ok(())
    }
}

#[cfg(test)]
mod pdf_tests {
    use super::*;
    #[test]
    fn duplicate_form_permitted_only_for_a_later_embedded_pdf() -> Result<()> {
        let text = "<DOCUMENT>\n<TYPE>8-K\n<SEQUENCE>1\n<FILENAME>primary.htm\n<TEXT><html>Item 9.01 Exhibits</html></TEXT></DOCUMENT>\n<DOCUMENT>\n<TYPE>8-K\n<SEQUENCE>2\n<FILENAME>file.pdf\n<TEXT><PDF>\nbegin 644 file.pdf\n.)5!$1BTQ+C0*)25%3T8\n\nend\n</PDF></TEXT></DOCUMENT>";
        let (primary, other) = split(text, Some("8-K"))?;
        assert_eq!(primary.name, Some("primary.htm"));
        assert_eq!(other.len(), 1);
        assert_eq!(
            other
                .first()
                .and_then(|p| pdf_body("file.pdf", p.body))
                .as_deref(),
            Some(b"%PDF-1.4\n%%EOF".as_slice())
        );
        for bad in [
            text.replace("file.pdf", "file.htm"),
            text.replace("<SEQUENCE>2", "<SEQUENCE>1"),
            text.replace(".)5!", "....."),
            text.replace("begin 644 file", "begin 644 wrong"),
            text.replace("primary.htm", "primary.pdf"),
        ] {
            assert!(split(&bad, Some("8-K")).is_err());
        }
        Ok(())
    }
}

#[cfg(test)]
mod annual_review_tests {
    use super::*;
    #[test]
    fn statements_page_is_not_the_disclosure_and_subparts_stay_in_their_parent() -> Result<()> {
        let doc=parse(b"Item 8.\nFinancial Statements and Supplementary Data\nF-1\nItem 9. Changes | 34\nPart II\nItem 8. Financial Statements\nAudited consolidated statements by an independent auditor.\nItem 9. Changes\nNone.\nItem 15. Exhibits\nThis exhibits section consists of multiple parts and schedules.\nItem 15(b) List of exhibits\nThe complete list of exhibits follows this introductory sentence.\nSignatures",Some("10-K"),None,None)?;
        for (label, line, end) in [("8", 6, 7), ("15", 10, 13)] {
            if !doc.items.iter().any(|it| {
                it.item == label && it.heading_line == line && it.end_line_inclusive == end
            }) || doc
                .issues
                .iter()
                .any(|v| v.starts_with(&format!("Item {label} has multiple")))
            {
                return Err(Error::Invalid(format!(
                    "incorrect annual boundaries for {label}"
                )));
            }
        }
        Ok(())
    }
    #[test]
    fn combined_business_properties_retains_shared_text_and_both_labels() -> Result<()> {
        let d=parse(b"Items 1 and 2. | Business and Properties | 3\nPart I\nItems 1 and 2. Business and Properties\nOperating companies and leased real estate.\nItem 1A. Risk Factors\nRisks.\nItem 7.A. Market Risk\nDetails.\nItem 1. Consolidated Financial Statements\nStatements.",Some("10-K"),None,None)?;
        for label in ["1", "2"] {
            if !d
                .items
                .iter()
                .any(|it| it.item == label && it.heading_line == 3 && it.end_line_inclusive == 4)
            {
                return Err(Error::Invalid("combined label lost".into()));
            }
        }
        if !d.items.iter().any(|it| it.item == "7A") {
            return Err(Error::Invalid("market risk misclassified".into()));
        }
        Ok(())
    }
    #[test]
    fn item_eight_pointer_requires_actual_statements_and_preserves_other_disclosures() {
        let accounts =
            "Report of Independent Registered Public Accounting Firm\nBalance Sheets\nCash Flows\n"
                .repeat(80);
        let body = format!(
            "Item 8. Financial Statements\nOur financial statements begin on page F-1.\nItem 9. Changes\nNone.\nItem 8. Financial Statements\n{accounts}"
        );
        assert!(
            matches!(parse(body.as_bytes(),Some("10-K"),None,None),Ok(d)if d.items.iter().any(|i|i.item=="8"&&i.reference_lines==[1]) && !d.issues.contains("Item 8 has multiple substantive candidates"))
        );
        let warning = body.replace("F-1.", "F-1. We restated prior results.");
        assert!(
            matches!(parse(warning.as_bytes(),Some("10-K"),None,None),Ok(d)if d.issues.contains("Item 8 has multiple substantive candidates"))
        );
    }
    #[test]
    fn competing_real_disclosures_remain_in_review() {
        let body=b"Item 8. Financial Statements\nFirst set of audited accounts from an independent auditor.\nItem 8. Financial Statements\nAnother substantive set of accounts from a different auditor.";
        assert!(
            matches!(parse(body,Some("10-K"),None,None),Ok(d)if d.issues.contains("Item 8 has multiple substantive candidates"))
        );
    }
}
