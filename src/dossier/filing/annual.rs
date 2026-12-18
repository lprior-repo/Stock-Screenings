//! Exceptional annual heading layouts. Keep the source lines intact and only
//! repair a nonstandard label when the section title corroborates the number.

use super::{Error, Result, page_number, toc_page};
use regex::Regex;

pub(super) fn variants() -> Result<Regex> {
    Regex::new(concat!(
        r"(?i)^[\s|\[\u{feff}]*(?:(?:part|article)\s+(?:iv|i{1,3})[.,:]\s+)?",
        r"(?:(?:[0-9i]\s*)?[il]tems?[\s.|–—-]*(?:no\.\s*)?)?",
        r"(1[0-6]|[il1]|[2-9])",
        r"[\s.|:–—-]*(.*)$"
    ))
    .map_err(|e| Error::Invalid(e.to_string()))
}

fn title(text: &str) -> String {
    text.trim_matches([' ', '|', '.', ':', '–', '—', '-', ']'])
        .to_ascii_lowercase()
}

fn matches_title(code: &str, text: &str) -> bool {
    match code {
        "1" => matches!(text, "business" | "description of business"),
        "1A" => text == "risk factors",
        "1B" => text == "unresolved staff comments",
        "1C" => matches!(text, "cybersecurity" | "cyber security"),
        "2" => text == "properties",
        "3" => text == "legal proceedings",
        "4" => text == "mine safety disclosures",
        "5" => matches!(
            text,
            "market for registrant’s common equity, related stockholder matters and issuer purchases of equity securities"
                | "market for registrant's common equity, related stockholder matters and issuer purchases of equity securities"
        ),
        "6" => text == "reserved",
        "7" => matches!(
            text,
            "management’s discussion and analysis of financial condition and results of operations"
                | "management's discussion and analysis of financial condition and results of operations"
        ),
        "7A" => matches!(
            text,
            "quantitative and qualitative disclosures about market risk"
                | "quantitative and qualitative disclosure about market risk"
        ),
        "8" => matches!(
            text,
            "financial statements"
                | "financial statements and supplementary data"
                | "financial statements and supplemental data"
        ),
        "9" => {
            text == "changes in and disagreements with accountants on accounting and financial disclosure"
        }
        "9A" => matches!(
            text,
            "controls and procedures" | "evaluation of disclosure controls and procedures"
        ),
        "9B" => text == "other information",
        "9C" => text == "disclosure regarding foreign jurisdictions that prevent inspections",
        "10" => matches!(
            text,
            "directors, executive officers and corporate governance"
                | "directors and executive officers of the registrant"
        ),
        "11" => text == "executive compensation",
        "12" => matches!(
            text,
            "security ownership of certain beneficial owners and management and related stockholder matters"
                | "security ownership of certain beneficial owners and management and related stock holder matters"
        ),
        "13" => matches!(
            text,
            "certain relationships and related transactions, and director independence"
                | "certain relationships and related transactions and director independence"
                | "certain relationships and related transactions"
        ),
        "14" => matches!(
            text,
            "principal accountant fees and services" | "principal accounting fees and services"
        ),
        "16" => text == "form 10-k summary",
        "15" => matches!(
            text,
            "exhibits"
                | "exhibits, financial statement schedules"
                | "exhibits and financial statement schedules"
                | "exhibits and financial statement/schedules"
        ),
        _ => false,
    }
}

pub(super) fn variant(line: &str, next: Option<&String>, pattern: &Regex) -> Option<String> {
    if line.len() > 240 {
        return None;
    }
    let parts = pattern.captures(line)?;
    let number = match parts.get(1)?.as_str() {
        "I" | "i" | "l" | "L" => "1",
        n => n,
    };
    let text_lower = line.to_ascii_lowercase();
    let explicit = text_lower.contains("item") || text_lower.starts_with("ltem ");
    let lower = title(parts.get(2)?.as_str());
    let name = lower.strip_suffix(" (continued)").unwrap_or(&lower);
    // Test the unsuffixed name first. In "Item 1Business" the B belongs
    // to the title, while in "Item 1BUnresolved Staff Comments" it does not.
    if explicit && matches_title(number, name) {
        return Some(number.into());
    }
    let (code, rest) = if let Some(suffix) = name
        .trim_start_matches('(')
        .chars()
        .next()
        .filter(|c| matches!(c, 'a'..='c'))
    {
        let suffix_text = name.trim_start_matches('(').strip_prefix(suffix)?;
        let remaining = if name.starts_with('(') {
            suffix_text.strip_prefix(')')?
        } else {
            suffix_text
        };
        (
            format!("{number}{}", suffix.to_ascii_uppercase()),
            title(remaining),
        )
    } else {
        (number.to_owned(), name.to_owned())
    };
    // Without "Item", only take a numbered, titled line. A page number
    // followed by a subheading must never become an item boundary.
    if !explicit && !matches!(code.as_str(), "1A" | "7" | "9A") {
        return None;
    }
    let text = if explicit && rest.is_empty() {
        title(next.filter(|s| s.len() <= 200)?)
    } else {
        rest
    };
    matches_title(&code, &text).then_some(code)
}

// A second unmarked heading could be a different substantive disclosure.
pub(super) fn continuation_title(
    line: &str,
    next: Option<&String>,
    pattern: &Regex,
) -> Option<(String, bool)> {
    let mut rest = pattern
        .captures(line)?
        .get(2)?
        .as_str()
        .trim_matches([' ', '.', ':', '|', '-', '–', '—']);
    let next = next.filter(|s| s.len() <= 220);
    if rest.is_empty() || matches!(rest.to_ascii_lowercase().as_str(), "a" | "b" | "c") {
        rest = next?;
    }
    let lower = title(rest);
    let base = lower
        .strip_suffix("(continued)")
        .or_else(|| lower.strip_suffix("(continued"))
        .or_else(|| lower.strip_suffix(", continued"))
        .or_else(|| lower.strip_suffix(" continued"));
    let key = title(base.unwrap_or(&lower)).replace(['’', '\''], "");
    let continued = base.is_some() || next.is_some_and(|s| s.eq_ignore_ascii_case("(continued)"));
    (!key.is_empty()).then_some((key, continued))
}

// A contents page can list chapter-relative pages, Roman front matter,
// or a column of "Page 23" links. Only use these extra forms when there
// is a later candidate, to keep genuine headings after a page break.
pub(super) fn contents_number(s: &str) -> bool {
    if s.len() > 80 {
        return false;
    }
    let text = s.trim_matches([' ', '|', '\u{200b}']).to_ascii_lowercase();
    let v = text
        .strip_prefix("page ")
        .unwrap_or(&text)
        .trim_matches(['.', ' ', '-']);
    matches!(
        v,
        "i" | "ii" | "iii" | "iv" | "v" | "vi" | "vii" | "viii" | "ix" | "x"
    ) || page_number(v)
        || v.split_once(" - ")
            .or_else(|| v.split_once(" – "))
            .is_some_and(|(a, b)| page_number(a) && page_number(b))
        || v.strip_prefix("iv-iv-").is_some_and(page_number)
        || v.strip_prefix('k').is_some_and(page_number)
        || v.split_once(['-', '‑', '–', '—']).is_some_and(|(part, n)| {
            matches!(
                part.trim(),
                "i" | "ii" | "iii" | "iv" | "k" | "10k" | "a" | "b" | "c" | "page"
            ) && page_number(n.trim())
        })
}

pub(super) fn starts_statements(lines: &[String]) -> bool {
    let mut auditor = false;
    let mut opinion = false;
    for line in lines.iter().take(45) {
        if line.len() > 180 {
            continue;
        }
        let text = title(line);
        auditor |= text.contains("independent registered public accounting firm");
        opinion |= text.contains("opinion") && text.contains("financial statements");
    }
    auditor && opinion
}

// Some Part III headings share one declaration. Require all consecutive
// headings, the explicit scope of that declaration and the source line.
// Return (one-based notice line, incorporated by reference).
pub(super) fn shared_notice(
    lines: &[String],
    start: usize,
    code: &str,
    pattern: &Regex,
) -> Option<(usize, bool)> {
    const GROUP: [&str; 5] = ["10", "11", "12", "13", "14"];
    let offset = GROUP.iter().position(|&label| label == code)?;
    let first = start.checked_sub(offset)?;
    let before = first.checked_sub(1)?;
    let notice = lines
        .get(before)
        .filter(|s| s.len() <= 800)?
        .to_ascii_lowercase();
    let omission = notice.starts_with(
        "items 10, 11 and 12 of part iii of form 10-k have been omitted from this report",
    ) && notice.contains("general instructions i(1)(a) and (b)");
    let count = if omission { 3 } else { 5 };
    if offset >= count {
        return None;
    }
    for (line, &expected) in lines
        .get(first..first.checked_add(count)?)?
        .iter()
        .zip(&GROUP)
    {
        if line.len() > 200
            || pattern.captures(line)?.get(1)?.as_str() != expected
            || toc_page(line)
        {
            return None;
        }
    }
    if omission {
        return Some((first, false));
    }
    let proxy = |s: &str| {
        s.contains("definitive proxy statement")
            && (s.contains("is incorporated by reference")
                || s.contains("is incorporated herein by reference"))
    };
    if (notice.starts_with("the following required information is")
        || notice.starts_with("the information required by the following items "))
        && proxy(&notice)
    {
        return Some((first, true));
    }
    let after = first.checked_add(count)?;
    let text = lines
        .get(after)
        .filter(|s| s.len() <= 1600)?
        .to_ascii_lowercase();
    if (text.starts_with("with respect to this part iii, incorporated by reference herein pursuant to rule") && text.contains("appearing in the proxy statement filed pursuant to regulation 14a"))
        || (text.starts_with("the information required by each of items 10, 11, 12, 13, and 14, except as included below, is incorporated herein by reference") && text.contains("proxy statement"))
        || (text.contains("for other information called for by items 10, 11, 12, 13 and 14, reference is made to") && text.contains("definitive proxy statement") && text.contains("which is incorporated herein by reference")) {
        return Some((after.checked_add(1)?,true));
    }
    (text.starts_with("the information required by ")
        && text
            .replace(", and", " and")
            .contains("items 10, 11, 12, 13 and 14 ")
        && proxy(&text))
    .then_some((after.checked_add(1)?, true))
}

// An inline citation can start a rendered line. Only reject it with a
// grammatical continuation of the reference, never just a quoted title.
pub(super) fn citation(line: &str, previous: Option<&String>) -> bool {
    if line.len() > 1024 {
        return false;
    }
    let lower = line.to_ascii_lowercase().replace(['“', '”'], "\"");
    // These references can start multi-sentence paragraphs. Match only the
    // opening clause to avoid consuming a heading followed by a reference.
    if lower.starts_with("item 1a. risk factors of this annual report also contains ")
        || lower.starts_with("item 1a. risk factors for a discussion of ")
        || lower.starts_with("item 1a \"risk factors\" section were to occur")
        || lower.starts_with("item 1a, \"risk factors\" in this annual report on form 10-k.")
        || (lower.starts_with("item 1a. risk factors entitled ")
            && lower.contains("included elsewhere in this annual report"))
        || (lower.starts_with("item 2 properties, figure ")
            && lower.contains("below shows the location of"))
        || (lower.starts_with("item 7, \"management")
            && lower.contains("\" discusses our consolidated financial statements,"))
    {
        return true;
    }
    if line.len() > 420 {
        return false;
    }
    if lower.starts_with("item 8 reference is made to the consolidated financial statements included in item 8 of part ii")
        || (lower.starts_with("item 8, note ") && lower.contains("to our consolidated financial statements includes a summary"))
        || (lower.starts_with("item 8. financial statements and supplementary data – note ") && lower.contains(" includes detailed information about "))
        || (lower.starts_with("item 1. - business -") && lower.contains(" for a more comprehensive discussion of "))
        || (lower.starts_with("item 1. \"business-") && lower.ends_with("\" above."))
        || (lower.starts_with("item 7, \"management") && lower.contains("\" many of which"))
        || (lower.starts_with("item 1. business, and in note ") && previous.is_some_and(|s|s.ends_with("in Part I,")))
        || (lower.starts_with("item 1 \"business - ") && lower.ends_with("\" in this report.")) {
        return true;
    }
    // A reference embedded in the body of a same-line disclosure must
    // not disqualify the heading that precedes it.
    if lower.matches(". ").count() > 1 || lower.matches("item ").count() > 1 {
        return false;
    }
    if [
        " risk factors in this annual report",
        " risk factors of this annual report",
        " financial statements and supplementary data of this annual report",
        " financial statements and supplementary data, of this annual report",
        " of this annual report contains certain information",
    ]
    .iter()
    .any(|v| lower.contains(v))
    {
        return true;
    }
    if lower.contains('"')
        && [
            "\" of this annual report",
            "\" of this form 10-k",
            "\" in our annual report",
            "\" provides additional information",
            "\" discusses our consolidated financial statements",
            "\" for a description of",
            "\" for a legend of",
        ]
        .iter()
        .any(|v| lower.contains(v))
    {
        return true;
    }
    let Some(prior) = previous.filter(|s| s.len() < 4096) else {
        return false;
    };
    let context = prior.to_ascii_lowercase();
    let lead = context.trim_end_matches([' ', '“', '"', '—']);
    if prior.ends_with(['“', '"', '—'])
        && ["see", "under", " in", " and", "see “part iii"]
            .iter()
            .any(|v| lead.ends_with(v))
    {
        return true;
    }
    lower.contains('"')
        && [
            "refer to part i,",
            "refer to part ii,",
            "see part i,",
            "see part ii,",
            "discussion of risks under",
            "as discussed in",
        ]
        .iter()
        .any(|v| context.ends_with(v))
}

// Pageless electronic contents sometimes render a column of bare labels
// followed by the matching titles. Require an earlier contents heading,
// a dense run of item labels and a matching, later disclosure.
pub(super) fn title_only_index(
    lines: &[String],
    start: usize,
    body: &[String],
    pattern: &Regex,
) -> bool {
    if body.len() != 1
        || !body
            .first()
            .is_some_and(|s| s.len() <= 160 && !s.ends_with('.'))
    {
        return false;
    }
    let Some(code) = lines
        .get(start)
        .and_then(|s| pattern.captures(s))
        .and_then(|c| c.get(1))
    else {
        return false;
    };
    if !body.first().is_some_and(|s| {
        matches_title(
            &code.as_str().to_ascii_uppercase(),
            &title(s).replace("shareholder", "stockholder"),
        )
    }) {
        return false;
    }
    let Some(prior) = lines.get(..start) else {
        return false;
    };
    let Some(anchor) = prior
        .iter()
        .rposition(|l| l.eq_ignore_ascii_case("table of contents"))
    else {
        return false;
    };
    let Some(index) = lines.get(anchor..start.saturating_add(18).min(lines.len())) else {
        return false;
    };
    index
        .iter()
        .take_while(|s| s.len() < 200)
        .filter(|s| pattern.is_match(s))
        .take(7)
        .count()
        >= 7
}

// Item 15 often labels both the Part IV inventory and a non-contiguous
// appendix. Verify *both* roles. A second inventory, another set of statements,
// or a conflicting disclosure with the same heading must remain in review.
pub(super) fn appendix(
    lines: &[String],
    parent: (usize, usize),
    child: (usize, usize),
) -> Option<super::Subsection> {
    let introduction = lines.get(parent.0..parent.1)?;
    let section = lines.get(child.0..child.1)?;
    let mut header = title(introduction.first()?);
    if header == "item 15" {
        header = title(introduction.get(1)?);
    }
    if !(header.contains("exhibit")
        && header.contains("financial statement")
        && header.contains("schedule"))
    {
        return None;
    }
    let intro = introduction
        .iter()
        .skip(1)
        .take(45)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let name = title(section.first()?).replace('|', "");
    let tail = name
        .strip_prefix("item 15")?
        .trim_start_matches([' ', '.', '-', '—']);
    let body = section.get(1..)?;
    let lead = body
        .iter()
        .take(10)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let lead = lead
        .split([' ', '|'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    // Reject explicit corrections and duplicate data sets even when an
    // exhibit table or index is present.
    if [
        "restated financial statements",
        "supersedes",
        "replaces",
        "correction",
        "amended list",
    ]
    .iter()
    .any(|s| lead.contains(s) || intro.contains(s))
    {
        return None;
    }
    let exhibits = matches!(
        tail,
        "(a)(3)"
            | "exhibits"
            | "exhibit index"
            | "exhibits and financial statement schedules"
            | "exhibits, financial statement schedules"
    ) && (intro.contains("exhibit index")
        || intro.contains("index to exhibits")
        || intro.contains("following exhibits")
        || (intro.contains("index to exhibit and financial statement schedules")
            && lead.starts_with("incorporated by reference exhibit number"))
        || (intro.starts_with("(a) 1.")
            && intro.contains("consolidated financial statements")
            && intro.contains("cash flows")
            && lead.starts_with("exhibit no. description"))
        || (intro.contains("(a)")
            && intro.contains("financial statements")
            && lead.starts_with("(b) exhibits")))
        && (lead.starts_with("exhibit no.")
            || lead.starts_with("exhibit number")
            || lead.starts_with("number description")
            || lead.starts_with("(a) exhibits")
            || lead.starts_with("(b) exhibits")
            || lead.starts_with("incorporated by reference exhibit")
            || lead.starts_with("the following is a list of the exhibits")
            || (tail == "(a)(3)" && lead.starts_with("3.1 ")))
        && !body_has_exhibit_table(introduction)
        && body_has_exhibit_table(body);
    let schedule = (tail == "(a)(2)"
        || tail == "(a)--financial statement schedule"
        || tail == "(a)(2) schedule a")
        && (intro.contains("schedules - the response to this portion")
            || intro.contains("schedule can be found on page")
            || intro.contains("schedule a – the financial statements"))
        && (lead.starts_with("schedule ii")
            || (tail.ends_with("schedule a")
                && lead.starts_with("report of independent auditors")));
    let statements = matches!(
        tail,
        "" | "(a)(1)"
            | "(a)(1) and (2)"
            | "financial statements"
            | "financial statements and supplementary data"
            | "(a). financial statements"
            | "(a). index to financial statements"
            | "(a)(1) - financial statements"
    ) && (intro.contains("f-1")
        || intro.contains("index to financial statements"))
        && (lead.contains("independent registered public accounting firm")
            || lead.contains("list of financial statements")
            || lead.contains("index to financial statements")
            || tail == "(a). index to financial statements")
        && !intro.contains("balance sheets")
        && body
            .iter()
            .any(|s| s.to_ascii_lowercase().contains("balance sheets"))
        && body
            .iter()
            .any(|s| s.to_ascii_lowercase().contains("cash flows"));
    if !(exhibits || schedule || statements) {
        return None;
    }
    Some(super::Subsection {
        heading_line: child.0.checked_add(1)?,
        end_line_inclusive: child.1,
        body_sha256: super::sha256(body.join("\n").as_bytes()),
    })
}

fn body_has_exhibit_table(body: &[String]) -> bool {
    body.iter()
        .filter(|s| {
            let Some((num, rest)) = s.split_once('.') else {
                return false;
            };
            matches!(
                num,
                "2" | "3" | "4" | "10" | "21" | "23" | "31" | "32" | "97" | "101" | "104"
            ) && rest.starts_with(|c: char| c.is_ascii_digit())
        })
        .take(2)
        .count()
        >= 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dossier::filing::parse;

    #[test]
    fn nonstandard_labels_require_matching_titles() -> Result<()> {
        let pattern = variants()?;
        for (line, code) in [
            ("Item l. Business", "1"),
            ("ITEM 1BUSINESS", "1"),
            ("Item 1.A. Risk Factors", "1A"),
            ("ITEM 1BUNRESOLVED STAFF COMMENTS", "1B"),
            ("Part II, Item 8. Financial Statements", "8"),
            ("Item 9(A). Controls and Procedures", "9A"),
            ("ITEM 9ACONTROLS AND PROCEDURES", "9A"),
            ("Item No. 15 – Exhibits", "15"),
        ] {
            if variant(line, None, &pattern).as_deref() != Some(code) {
                return Err(Error::Invalid(format!("missed heading {line}")));
            }
        }
        for line in [
            "Item l. Financial Statements",
            "Part I, Item 1. Business is discussed below.",
            "9A. Note 3",
            "1A. Risk Factors of this report",
        ] {
            if variant(line, None, &pattern).is_some() {
                return Err(Error::Invalid(format!("false heading {line}")));
            }
        }
        Ok(())
    }

    #[test]
    fn split_statements_after_page_break_keep_the_audit_report() -> Result<()> {
        let raw = "Item 8.\nFinancial Statements and Supplementary Data\nII‑17\nItem 9. Changes | 23\nPart II\nItem 8.\nFinancial Statements and Supplementary Data\n35\nTable of Contents\nReport of Independent Registered Public Accounting Firm\nOpinion on the Financial Statements\nAudited accounts.";
        let doc = parse(raw.as_bytes(), Some("10-K"), None, None)?;
        if !doc
            .items
            .iter()
            .any(|it| it.item == "8" && it.heading_line == 6 && it.end_line_inclusive == 12)
            || doc
                .issues
                .contains("Item 8 has multiple substantive candidates")
        {
            return Err(Error::Invalid("incorrect Item 8 boundaries".into()));
        }
        Ok(())
    }

    #[test]
    fn continuations_do_not_hide_a_second_disclosure() -> Result<()> {
        let doc=parse(b"Item 1. Business\nFirst business description with enough words to be substantive.\nItem 1. Business (Continued)\nThe second page continues the first business description.\nItem 1. Business\nA second unrelated description of the company and products.",Some("10-K"),None,None)?;
        if !doc
            .items
            .iter()
            .any(|it| it.item == "1" && it.heading_line == 1 && it.end_line_inclusive == 4)
            || !doc
                .issues
                .contains("Item 1 has multiple substantive candidates")
        {
            return Err(Error::Invalid("incorrect Item 1 boundaries".into()));
        }
        Ok(())
    }

    #[test]
    fn shared_notice_requires_a_complete_list_and_explicit_incorporation() -> Result<()> {
        let raw = "Part III\nThe following required information is incorporated by reference to our definitive proxy statement:\nItem 10. Directors\nItem 11. Compensation\nItem 12. Ownership\nItem 13. Transactions\nItem 14. Fees\nPart IV";
        let doc = parse(raw.as_bytes(), Some("10-K"), None, None)?;
        if doc.items.len() != 5
            || !doc
                .items
                .iter()
                .all(|it| it.reference_lines == [2] && it.incorporated_by_reference)
            || doc.issues.iter().any(|s| s.contains("no separate body"))
        {
            return Err(Error::Invalid("missing shared proxy notice".into()));
        }
        for malformed in [
            raw.replace("is incorporated", "is not incorporated"),
            raw.replace("Item 12.", "Item 9."),
        ] {
            let doc = parse(malformed.as_bytes(), Some("10-K"), None, None)?;
            if !doc.issues.contains("Item 10 has no separate body") {
                return Err(Error::Invalid("incorrect shared proxy notice".into()));
            }
        }
        Ok(())
    }

    #[test]
    fn subsidiary_omission_does_not_cover_item_thirteen() -> Result<()> {
        let raw = "Part III\nItems 10, 11 and 12 of Part III of Form 10-K have been omitted from this report in accordance with General Instructions I(1)(a) and (b).\nItem 10. Directors\nItem 11. Compensation\nItem 12. Ownership\nItem 13. Transactions\nPart IV";
        let doc = parse(raw.as_bytes(), Some("10-K"), None, None)?;
        if doc
            .items
            .iter()
            .filter(|it| it.reference_lines == [2] && !it.incorporated_by_reference)
            .count()
            != 3
            || !doc.issues.contains("Item 13 has no separate body")
        {
            return Err(Error::Invalid(
                "incorrect scope of subsidiary omission".into(),
            ));
        }
        Ok(())
    }
    #[test]
    fn references_split_across_lines_do_not_replace_disclosures() -> Result<()> {
        let raw = "Item 1. Business\nGeneral information. Refer to Part II,\nItem 7, “Management’s Discussion and Analysis,” for further\ninformation about results and operations in the prior year.\nItem 7. Discussion\nA substantive discussion of the business and its operating results.\nItem 3. Legal Proceedings. See Item 8, “Financial Statements” of this Annual Report.\nAdditional information.";
        let doc = parse(raw.as_bytes(), Some("10-K"), None, None)?;
        if doc.items.len() != 3
            || !doc
                .items
                .iter()
                .any(|it| it.item == "7" && it.occurrences == [5])
            || !doc
                .items
                .iter()
                .any(|it| it.item == "1" && it.end_line_inclusive == 4)
        {
            return Err(Error::Invalid("cross-reference truncated a section".into()));
        }
        Ok(())
    }

    #[test]
    fn dense_pageless_index_keeps_the_later_title_and_disclosure() -> Result<()> {
        let raw = "Table of Contents\nItem 1.\nBusiness\nItem 1A.\nRisk Factors\nItem 1B.\nUnresolved Staff Comments\nItem 1C.\nCybersecurity\nItem 2.\nProperties\nItem 3.\nLegal Proceedings\nItem 7.\nManagement’s Discussion and Analysis of Financial Condition and Results of Operations\nPart II\nItem 7. Discussion\nA substantive discussion of the business and its operating results.";
        let doc = parse(raw.as_bytes(), Some("10-K"), None, None)?;
        if doc
            .issues
            .contains("Item 7 has multiple substantive candidates")
            || !doc
                .items
                .iter()
                .any(|it| it.item == "7" && it.heading_line == 17)
        {
            return Err(Error::Invalid(
                "pageless contents won over a discussion".into(),
            ));
        }
        Ok(())
    }

    #[test]
    fn separate_exhibit_index_preserves_both_hashes_without_intervening_items() -> Result<()> {
        let main = "See Exhibit Index for the list of exhibits filed separately.";
        let index = "Exhibit No. | Description\n3.1 | Certificate of incorporation\n3.2 | Bylaws";
        let raw = format!(
            "Item 15. Exhibits and Financial Statement Schedules\n{main}\nItem 16. Form 10-K Summary\nNone.\nSIGNATURES\nCEO\nItem 15(a)(3)\n{index}"
        );
        let doc = parse(raw.as_bytes(), Some("10-K"), None, None)?;
        let item = doc
            .items
            .first()
            .ok_or_else(|| Error::Invalid("missing Item 15".into()))?;
        if item.heading_line != 1
            || item.end_line_inclusive != 2
            || item.body_sha256 != super::super::sha256(main.as_bytes())
            || !matches!(item.subsections.as_slice(),[sub] if sub.heading_line==7 && sub.end_line_inclusive==10 && sub.body_sha256==super::super::sha256(index.as_bytes()))
            || doc
                .issues
                .contains("Item 15 has multiple substantive candidates")
        {
            return Err(Error::Invalid("incorrect disjoint evidence".into()));
        }
        for conflict in [
            raw.replace(main, index),
            raw.replace(
                index,
                "This supersedes the original list of previously reported exhibits.",
            ),
            format!(
                "{raw}\nSIGNATURES\nItem 15. Exhibits and Financial Statement Schedules\nA competing inventory of exhibits with material differences."
            ),
        ] {
            let doc = parse(conflict.as_bytes(), Some("10-K"), None, None)?;
            if !doc
                .issues
                .contains("Item 15 has multiple substantive candidates")
            {
                return Err(Error::Invalid("conflicting exhibits suppressed".into()));
            }
        }
        Ok(())
    }

    #[test]
    fn schedule_and_statement_appendices_require_corresponding_parent_references() {
        for (pointer, child, text) in [
            (
                "Schedule can be found on page 87 of this report.",
                "Item 15(a)(2)",
                "Schedule II - Valuation and Qualifying Accounts",
            ),
            (
                "See Index to Financial Statements on page F-1.",
                "Item 15(a)(1)",
                "Index to Financial Statements | Balance Sheets | Cash Flows",
            ),
        ] {
            let lines = [
                "Item 15. Exhibits and Financial Statement Schedules",
                pointer,
                "SIGNATURES",
                child,
                text,
            ]
            .map(String::from);
            assert!(appendix(&lines, (0, 2), (3, 5)).is_some());
            let conflict = [
                "Item 15. Exhibits and Financial Statement Schedules",
                text,
                "SIGNATURES",
                child,
                text,
            ]
            .map(String::from);
            assert!(appendix(&conflict, (0, 2), (3, 5)).is_none());
        }
    }

    #[test]
    fn statement_references_do_not_hide_additional_disclosures() {
        let pointer = "The consolidated financial statements listed in the index appearing under Item 15(a)(1) hereof are filed as part of this Form 10-K. See also Index to Financial Statements below.";
        assert!(super::super::statement_pointer(&[pointer.into()]));
        assert!(!super::super::statement_pointer(&[format!(
            "{pointer} A restatement is pending."
        )]));
    }
}
