//! Reconcile contents entries with their actual, numbered pages.
use super::{Subsection, sha256};
use std::collections::BTreeSet;

fn page(line: &str) -> Option<usize> {
    let text = line.trim_matches([' ', '|', '-']);
    if text.len() > 4 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

// A joint report may print an index for each item, then a separate set
// of financial sections per registrant. Do not attribute the largest set
// to everyone. Require a one-to-one match on title, entity and page.
pub(super) fn registrants(
    lines: &[String],
    entries: &[(usize, usize, Option<usize>)],
) -> Option<Vec<Subsection>> {
    let mut active = entries.iter().filter(|e| e.2.is_some());
    let &(start, end, _) = active.next()?;
    let title = lines.get(start)?;
    let index = lines.get(start.checked_add(1)?..end)?;
    let mut results = Vec::new();
    let mut seen = BTreeSet::new();
    let mut previous = 0;
    let mut cursor = start;
    for &(first, after, score) in active {
        if score? < 40 || lines.get(first)? != title {
            return None;
        }
        let row = results.len().checked_mul(2)?;
        let label = index.get(row)?.trim_end_matches([' ', '|']);
        let target = page(index.get(row.checked_add(1)?)?)?;
        if target <= previous
            || !label.to_ascii_lowercase().contains("and its subsidiaries")
            || !seen.insert(label)
        {
            return None;
        }
        let preceding = lines.get(cursor..first)?;
        let cover = preceding
            .iter()
            .rposition(|s| s.eq_ignore_ascii_case("Consolidated Financial Section"))?;
        if preceding.get(cover.checked_sub(1)?)? != label {
            return None;
        }
        let body = lines.get(first.checked_add(1)?..after)?;
        let at_page = preceding
            .last()
            .and_then(|v| page(v))
            .and_then(|n| n.checked_add(1))
            == Some(target)
            || body.iter().take(24).find_map(|v| page(v)) == Some(target);
        if !at_page {
            return None;
        }
        previous = target;
        cursor = first;
        results.push(Subsection {
            heading_line: first.checked_add(1)?,
            end_line_inclusive: after,
            body_sha256: sha256(body.join("\n").as_bytes()),
        });
    }
    let extra = index.get(results.len().checked_mul(2)?..)?;
    (results.len() >= 2 && (extra.is_empty() || matches!(extra,[footer] if page(footer).is_some())))
        .then_some(results)
}

// Some printers omit the item number on the page itself. Require an
// explicit split contents entry, the matching page break and the exact
// heading. For an Item 8 index also require the audit and primary tables.
pub(super) fn recover(lines: &[String], cuts: &mut Vec<(usize, Vec<String>)>) {
    let mut append = Vec::new();
    for code in ["1", "8", "15"] {
        let mut matching = cuts
            .iter()
            .filter(|(_, codes)| codes.iter().any(|s| s == code));
        let Some(&(at, _)) = matching.next() else {
            continue;
        };
        if matching.next().is_some() || at >= 400 {
            continue;
        }
        let Some(title) = lines.get(at.saturating_add(1)).filter(|s| s.len() < 100) else {
            continue;
        };
        let Some(target) = lines.get(at.saturating_add(2)).and_then(|s| page(s)) else {
            continue;
        };
        let name = title.trim_end_matches([' ', '.', '|']).to_ascii_lowercase();
        let head = match (code, name.as_str()) {
            ("1", "business") => "part i. business",
            ("8", "financial statements and supplementary data") => {
                "financial statements and supplementary data"
            }
            ("15", "exhibits and financial statement schedules") => {
                "exhibits and financial statement schedules"
            }
            _ => continue,
        };
        let mut positions = lines
            .iter()
            .enumerate()
            .skip(at.saturating_add(3))
            .filter(|(_, s)| {
                s.eq_ignore_ascii_case(head)
                    || (code == "8"
                        && s.eq_ignore_ascii_case("index to consolidated financial statements"))
            });
        let Some((start, _)) = positions.next() else {
            continue;
        };
        if positions.next().is_some() {
            continue;
        }
        let Some(before) = lines.get(..start) else {
            continue;
        };
        let mut prior = before.iter().rev();
        let Some(last) = prior.next() else {
            continue;
        };
        let last = if last.eq_ignore_ascii_case("part iv") {
            prior.next()
        } else {
            Some(last)
        };
        let previous = last
            .filter(|s| !s.eq_ignore_ascii_case("table of contents"))
            .or_else(|| prior.next());
        let next = cuts.iter().find(|(i, _)| *i > start);
        let Some((end, labels)) = next else {
            continue;
        };
        let Some(body) = lines.get(start.saturating_add(1)..*end) else {
            continue;
        };
        if body.len() < 5 {
            continue;
        }
        if code == "1" {
            if previous
                .and_then(|s| page(s))
                .and_then(|p| p.checked_add(1))
                != Some(target)
                || !labels.iter().any(|s| s == "1A")
                || !body.iter().take(50).any(|s| page(s) == Some(target))
            {
                continue;
            }
        } else if previous
            .and_then(|s| page(s))
            .and_then(|p| p.checked_add(1))
            != Some(target)
        {
            continue;
        }
        if code == "8"
            && (!labels.iter().any(|s| s == "9")
                || !super::annual::starts_statements(body)
                || !body
                    .iter()
                    .any(|s| s.to_ascii_lowercase().contains("balance sheet"))
                || !body
                    .iter()
                    .any(|s| s.to_ascii_lowercase().contains("cash flows")))
        {
            continue;
        }
        if code == "15"
            && (!last_is_part_four(before)
                || !body
                    .iter()
                    .take(10)
                    .any(|s| s.to_ascii_lowercase().contains("financial statements")))
        {
            continue;
        }
        append.push((start, vec![code.to_owned()]));
    }
    if !append.is_empty() {
        cuts.extend(append);
        cuts.sort_by_key(|c| c.0);
    }
}
fn last_is_part_four(lines: &[String]) -> bool {
    lines
        .last()
        .is_some_and(|s| s.eq_ignore_ascii_case("part iv"))
}

pub(super) fn combined_discussion(line: &str) -> bool {
    if line.len() > 260 {
        return false;
    }
    let title = line.to_ascii_lowercase().replace('’', "'");
    title.starts_with("items 7. and 7a. management's discussion and analysis of financial condition and results of operations and quantitative")
        && title.trim_end_matches('.').ends_with("about market risk")
}

pub(super) fn entity_cover(lines: &[String], i: usize) -> bool {
    lines
        .get(i.saturating_add(1))
        .is_some_and(|s| s.eq_ignore_ascii_case("consolidated financial section"))
        && lines.get(i).is_some_and(|s| {
            s.len() < 180 && s.to_ascii_lowercase().contains("and its subsidiaries")
        })
        && lines
            .get(i.saturating_add(2))
            .and_then(|s| page(s))
            .is_some()
        && lines
            .get(i.saturating_add(3))
            .is_some_and(|s| s.starts_with("Item 7. "))
}

// A blank link or 'NA' on a line surrounded by page links belongs to
// the table of contents. Missing required items still trigger review.
pub(super) fn empty_index_cell(
    lines: &[String],
    i: usize,
    body: &[String],
    pattern: &regex::Regex,
) -> bool {
    let Some(line) = lines.get(i) else {
        return false;
    };
    if !body.is_empty() {
        let label = line.to_ascii_lowercase();
        let next = body.first().map_or("", String::as_str).to_ascii_lowercase();
        // The last empty cell of a part may be followed by the next part's
        // title or the signature link instead of another Item heading.
        if !(label.starts_with("item 14") && body.len() == 1 && next.starts_with("part iv |")
            || label.starts_with("item 16")
                && label.contains("form 10-k summary")
                && (next.starts_with("signatures |")
                    || (next == "* |" && label.contains("(none)"))))
        {
            return false;
        }
    }
    if line.to_ascii_lowercase().contains("[reserved]") {
        return false;
    }
    if !line.rsplit_once('|').is_some_and(|(_, tail)| {
        matches!(tail.trim(), "" | "NA" | "N/A" | "*" | "**" | "***" | "****")
    }) {
        return false;
    }
    let back = if body.is_empty() { 12 } else { 24 };
    let nearby = lines.iter().skip(i.saturating_sub(back)).take(24);
    let links = nearby
        .clone()
        .filter(|s| s.contains('|') && pattern.is_match(s))
        .count();
    links >= 7
        && nearby
            .filter(|s| super::toc_page(s) || page(s).is_some())
            .take(4)
            .count()
            >= 4
}

pub(super) fn directory(
    lines: &[String],
    i: usize,
    body: &[String],
    pattern: &regex::Regex,
) -> bool {
    if body.is_empty() || body.len() > 100 || body.iter().any(|s| s.len() > 190) {
        return false;
    }
    let Some(prior) = lines.get(..i) else {
        return false;
    };
    let Some(anchor) = prior.iter().rposition(|s| {
        s.eq_ignore_ascii_case("table of contents") || s.eq_ignore_ascii_case("contents")
    }) else {
        return false;
    };
    let Some(list) = lines.get(anchor..i.saturating_add(100).min(lines.len())) else {
        return false;
    };
    if list
        .iter()
        .take_while(|s| s.len() < 225)
        .filter(|s| pattern.is_match(s))
        .take(6)
        .count()
        < 6
    {
        return false;
    }
    // Some electronic indexes contain only linked headings, with no
    // numbers. Their contents all precede the next Part I narrative.
    if list
        .iter()
        .skip(i.saturating_sub(anchor))
        .any(|s| s.eq_ignore_ascii_case("part iv"))
        && list.iter().any(|s| s.eq_ignore_ascii_case("part i"))
        && body
            .iter()
            .all(|s| s.len() < 125 && !s.ends_with(['.', ':']) && !s.contains(['$', '%']))
        && list
            .iter()
            .take_while(|s| s.len() < 180)
            .filter(|s| pattern.is_match(s))
            .count()
            >= 11
    {
        return true;
    }
    let numbers = body
        .iter()
        .filter(|s| super::annual::contents_number(s) || super::toc_page(s))
        .count();
    (numbers >= 2 && numbers.saturating_mul(4) >= body.len())
        || (body.len() == 2
            && body
                .last()
                .is_some_and(|s| super::annual::contents_number(s))
            && body.first().is_some_and(|s| {
                s.to_ascii_lowercase()
                    .contains("issuer purchases of equity securities")
                    || s.eq_ignore_ascii_case("management and related stockholder matters")
            }))
        || (body.len() >= 3
            && body
                .iter()
                .filter(|s| s.to_ascii_lowercase().contains("consolidated statement"))
                .count()
                >= 3
            && body.iter().all(|s| !s.ends_with('.')))
}

// A named 8A / 8B pair is a single financial statement section with
// two distinct audit reports. Require the ordered contents entries,
// matching titles, page breaks, and an auditor addressing each entity.
pub(super) fn paired_statements(lines: &[String], cuts: &mut Vec<(usize, Vec<String>)>) {
    if cuts.iter().any(|(_, codes)| codes.iter().any(|s| s == "8")) {
        return;
    }
    let Some(start) = lines
        .iter()
        .take(300)
        .position(|s| s.eq_ignore_ascii_case("item 8a."))
    else {
        return;
    };
    let Some(table) = lines.get(start..start.saturating_add(6)) else {
        return;
    };
    let Some((a, b)) = table.split_at_checked(3) else {
        return;
    };
    let locate = |row: &[String], code: &str| {
        let [label, title, num] = row else {
            return None;
        };
        if !label.eq_ignore_ascii_case(code) || title.len() > 200 {
            return None;
        }
        let name = title.to_ascii_lowercase();
        let entity =
            name.strip_prefix("consolidated financial statements and supplementary data of ")?;
        let whole = format!("{label} {title}");
        let mut matches = lines
            .iter()
            .enumerate()
            .filter(|(_, s)| s.eq_ignore_ascii_case(&whole));
        let (pos, _) = matches.next()?;
        let prior = lines
            .get(..pos)?
            .iter()
            .rev()
            .find(|s| !s.eq_ignore_ascii_case("table of contents"))?;
        let audit = lines.get(pos.checked_add(1)?..pos.checked_add(6)?)?;
        if matches.next().is_some()
            || page(prior)?.checked_add(1)? != page(num)?
            || !audit
                .first()?
                .eq_ignore_ascii_case("report of independent registered public accounting firm")
            || !audit
                .iter()
                .any(|s| s.trim_end_matches(':').eq_ignore_ascii_case(entity))
        {
            return None;
        }
        Some((pos, entity.to_owned()))
    };
    if let (Some((first, left)), Some((second, right))) =
        (locate(a, "item 8a."), locate(b, "item 8b."))
        && first < second
        && left != right
        && cuts
            .iter()
            .find(|(i, _)| *i >= first)
            .is_some_and(|(i, codes)| *i > second && codes.iter().any(|s| s == "9"))
    {
        cuts.push((first, vec!["8".into()]));
        cuts.sort_by_key(|c| c.0);
    }
}

// Keep numbered captions as competing candidates unless the surrounding
// text positively identifies a separate quarterly section.
pub(super) fn quarterly_caption(lines: &[String], i: usize) -> bool {
    let Some(text) = lines.get(i).filter(|s| s.len() < 100) else {
        return false;
    };
    let prior = |n| {
        i.checked_sub(n)
            .and_then(|j| lines.get(j))
            .map_or("", String::as_str)
    };
    let next = |n| lines.get(i.saturating_add(n)).map_or("", String::as_str);
    let other = "part ii. other information";
    let legal = "item 1. legal proceedings";
    let sales = "item 2. unregistered sales of equity securities and use of proceeds";
    let risk = "item 3. quantitative and qualitative disclosures about market risk.";
    let exempt = "not applicable to smaller reporting companies.";
    let controls = "item 4. controls and procedures.";
    match text.to_ascii_lowercase().as_str() {
        "item 1. financial information" => {
            prior(1).eq_ignore_ascii_case("part i – financial information")
        }
        l if l == legal => {
            prior(1).eq_ignore_ascii_case(other) && next(2).eq_ignore_ascii_case(sales)
        }
        l if l == sales => {
            prior(3).eq_ignore_ascii_case(other) && prior(2).eq_ignore_ascii_case(legal)
        }
        l if l == risk => {
            next(1).eq_ignore_ascii_case(exempt) && next(2).eq_ignore_ascii_case(controls)
        }
        l if l == controls => {
            prior(2).eq_ignore_ascii_case(risk) && prior(1).eq_ignore_ascii_case(exempt)
        }
        _ => false,
    }
}

// A misnumbered annual caption is recoverable only when the annual
// neighbors, full contents title and printed page agree. The exported
// heading and line offsets retain the actual source wording.
pub(super) fn correct_captions(lines: &[String], cuts: &mut [(usize, Vec<String>)]) {
    for i in 1..cuts.len().saturating_sub(1) {
        let Some([(_, left), (at, labels), (_, right)]) =
            cuts.get_mut(i.saturating_sub(1)..=i.saturating_add(1))
        else {
            continue;
        };
        let Some(text) = lines.get(*at).filter(|s| s.len() < 100) else {
            continue;
        };
        let lower = text.to_ascii_lowercase();
        let Some((number, caption)) = lower.split_once(". ") else {
            continue;
        };
        let (previous, code, after) = match (number, caption) {
            ("item 1", "legal proceedings") => ("1C", "3", "4"),
            (
                "item 3",
                "quantitative and qualitative disclosures about market risk"
                | "quantitative and qualitative disclosure about market risk",
            ) => ("7", "7A", "8"),
            _ => continue,
        };
        if !matches!(left.as_slice(), [l] if l==previous)
            || !matches!(right.as_slice(), [r] if r==after)
            || labels.len() != 1
        {
            continue;
        }
        let Some(prior) = lines.get(..*at) else {
            continue;
        };
        let Some(target) = prior
            .iter()
            .rev()
            .take(10)
            .find_map(|s| page(s))
            .and_then(|p| p.checked_add(1))
        else {
            continue;
        };
        let heading = format!("item {code}. |");
        let complete = format!("{heading} {caption} |");
        let short = format!("{code}. |");
        let matches = prior
            .windows(3)
            .take(300)
            .filter(|row| {
                let [first, second, third] = row else {
                    return false;
                };
                (first.eq_ignore_ascii_case(&complete) && page(second) == Some(target))
                    || ((first.eq_ignore_ascii_case(&heading)
                        || first.eq_ignore_ascii_case(&short))
                        && second.eq_ignore_ascii_case(caption)
                        && page(third) == Some(target))
            })
            .count();
        if matches == 1 {
            labels.clear();
            labels.push(code.to_owned());
        }
    }
}

// Exhibit numbering and glossary rows use the same labels as the annual
// items. Require the local table layout as well as its own caption.
pub(super) fn embedded(
    lines: &[String],
    i: usize,
    labels: &[String],
    cuts: &[(usize, Vec<String>)],
) -> bool {
    let [code] = labels else { return false };
    let Some(line) = lines.get(i).filter(|l| l.len() <= 225) else {
        return false;
    };
    let prior = i
        .checked_sub(1)
        .and_then(|j| lines.get(j))
        .map_or("", String::as_str);
    let next = lines.get(i.saturating_add(1)).map_or("", String::as_str);
    if (line.eq_ignore_ascii_case("item 8")
        && prior.eq_ignore_ascii_case("included in")
        && next.eq_ignore_ascii_case("of this"))
        || (line.eq_ignore_ascii_case("item 8 note reference")
            && next.eq_ignore_ascii_case("current"))
    {
        return true;
    }
    if line.eq_ignore_ascii_case("item 8 | financial statements and supplementary data")
        && prior.contains(" | ")
        && next.contains(" |")
        && lines.get(..i).is_some_and(|before| {
            before
                .iter()
                .rev()
                .take(10)
                .filter(|s| s.contains(" |"))
                .count()
                >= 4
        })
    {
        return true;
    }
    if code == "7"
        && prior.eq_ignore_ascii_case("md&a |")
        && line
            .to_ascii_lowercase()
            .contains("discussion and analysis")
        && (2..=9).contains(&next.len())
        && next.bytes().all(|b| b.is_ascii_uppercase())
    {
        return true;
    }
    if !cuts
        .last()
        .is_some_and(|(_, codes)| codes.iter().any(|s| s == "15"))
    {
        return false;
    }
    // A file number, source Item and filing date in the exhibit index.
    if line.eq_ignore_ascii_case("item 9b")
        && prior.len() == 9
        && prior.starts_with("000-")
        && prior.chars().skip(4).all(|c| c.is_ascii_digit())
        && next.split('/').count() == 3
        && next.split('/').all(|s| s.parse::<u16>().is_ok())
    {
        return true;
    }
    let title = match code.as_str() {
        "2" => "plan of acquisition, reorganization, arrangement, liquidation or succession",
        "3" => "articles of incorporation and bylaws",
        "4" => "instruments defining the rights of security holders",
        "10" => "material contracts",
        "14" => "code of ethics",
        _ => return false,
    };
    let Some(lower) = line
        .to_ascii_lowercase()
        .strip_prefix(&format!("item {code}"))
        .map(|s| {
            s.trim_matches([' ', '.', '|', '—', '–'])
                .replace("by-laws", "bylaws")
        })
    else {
        return false;
    };
    let (caption, offset) = if lower.is_empty() {
        (next, 2)
    } else {
        (lower.as_str(), 1)
    };
    caption.to_ascii_lowercase().starts_with(title)
        && lines
            .get(i.saturating_add(offset))
            .is_some_and(|s| s.starts_with(&format!("{code}.")))
}

#[cfg(test)]
mod tests {
    use crate::dossier::filing::parse;

    #[test]
    fn named_financial_sections_must_match_every_entry() {
        let raw = "Item 7. Discussion\nAlpha and its subsidiaries | |\n21\nBeta and its subsidiaries | |\n51\nAlpha and its subsidiaries\nConsolidated Financial Section\n20\nItem 7. Discussion\nThe first company's substantive management discussion.\nBeta and its subsidiaries\nConsolidated Financial Section\n50\nItem 7. Discussion\nThe second company's substantive management discussion.";
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(raw), Ok(d) if d.items.iter().any(|it|it.item=="7" && it.heading_line==1 && it.end_line_inclusive==5 && matches!(it.subsections.as_slice(),[a,b] if a.heading_line==9 && a.end_line_inclusive==10 && b.heading_line==14 && b.end_line_inclusive==15)) && !d.issues.contains("Item 7 has multiple substantive candidates"))
        );
        for conflict in [
            raw.replace(
                "Beta and its subsidiaries | |",
                "Gamma and its subsidiaries | |",
            ),
            raw.replace("51", "52"),
            format!(
                "{raw}\nItem 7. Discussion\nAnother candidate with a separate management discussion."
            ),
        ] {
            assert!(
                matches!(run(&conflict),Ok(d) if d.issues.contains("Item 7 has multiple substantive candidates"))
            );
        }
    }

    #[test]
    fn bare_statement_index_requires_matching_page_and_audit_evidence() {
        let raw = "Item 8.\nFinancial Statements and Supplementary Data\n60\nItem 9. Changes | 99\nItem 7A. Market Risk\nNone.\n59\nTable of Contents\nIndex to Consolidated Financial Statements\nPage\nReport of Independent Registered Public Accounting Firm\nBalance Sheets\nStatements of Cash Flows\nOpinion on the Financial Statements\nItem 9. Changes\nNone.";
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(raw),Ok(d) if d.items.iter().any(|it|it.item=="8" && it.heading_line==9 && it.end_line_inclusive==14))
        );
        for invalid in [
            raw.replace("59", "58"),
            raw.replace("Opinion", "Comment"),
            raw.replace("Cash Flows", "Revenue"),
        ] {
            assert!(
                matches!(run(&invalid),Ok(d) if d.issues.contains("key annual item 8 not located"))
            );
        }
    }

    #[test]
    fn exhibit_numbers_are_not_annual_items() {
        let raw=b"Item 10. Directors\nThe following table lists the members of our board of directors.\nItem 15. Exhibits\nTitle of Document\nItem 10.\nMaterial Contracts\n10.1 | Lease agreement with our operating partner.";
        assert!(
            matches!(parse(raw,Some("10-K"),None,None),Ok(d) if d.items.iter().any(|it|it.item=="10" && it.occurrences==[1]) && d.items.iter().any(|it|it.item=="15" && it.end_line_inclusive==7))
        );
    }

    #[test]
    fn missing_required_item_is_not_filled_by_an_empty_contents_link() {
        let raw=b"Table of Contents\nItem 5. | Common Stock | 3\nItem 6. | Reserved | 4\nItem 7. | Discussion | 5\nItem 7A. | Market Risk | 7\nItem 8. | Financial Statements |\nItem 9. | Changes | 15\nItem 9A. | Controls | 17";
        assert!(
            matches!(parse(raw,Some("10-K"),None,None),Ok(d) if d.issues.contains("key annual item 8 not located"))
        );
    }

    #[test]
    fn each_paired_statement_needs_its_own_audit_name() {
        let raw = "Item 8A.\nConsolidated Financial Statements and Supplementary Data of First Inc.\n81\nItem 8B.\nConsolidated Financial Statements and Supplementary Data of Second Inc.\n126\n80\nTable of Contents\nITEM 8A. CONSOLIDATED FINANCIAL STATEMENTS AND SUPPLEMENTARY DATA OF FIRST INC.\nReport of Independent Registered Public Accounting Firm\nTo shareholders\nFirst Inc.:\nOpinion on Financial Statements\nCash Flows\n125\nTable of Contents\nITEM 8B. CONSOLIDATED FINANCIAL STATEMENTS AND SUPPLEMENTARY DATA OF SECOND INC.\nReport of Independent Registered Public Accounting Firm\nTo shareholders\nSecond Inc.:\nOpinion on Financial Statements\nCash Flows\nItem 9. Changes\nNone.";
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(raw),Ok(d) if d.items.iter().any(|it|it.item=="8" && it.heading_line==9 && it.end_line_inclusive==22))
        );
        for conflict in [
            raw.replace("Second Inc.:", "First Inc.:"),
            raw.replace("125", "126"),
        ] {
            assert!(
                matches!(run(&conflict),Ok(d) if d.issues.contains("key annual item 8 not located"))
            );
        }
    }

    #[test]
    fn conflicting_number_requires_the_matching_contents_page_and_order() {
        let raw = "Item 7A. | Quantitative and Qualitative Disclosures about Market Risk |\n73\nItem 8. | Financial Statements | 80\nItem 3. Legal Proceedings\nManagement is unaware of any litigation involving the Company.\nItem 7. Management Discussion\n72\nTable of Contents\nItem 3. Quantitative and Qualitative Disclosures About Market Risk\nWe may be exposed to fluctuations in interest rates.\nItem 8. Financial Statements\nReport of Independent Registered Public Accounting Firm";
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(raw),Ok(d) if d.items.iter().any(|it|it.item=="7A" && it.heading_line==9 && it.heading.starts_with("Item 3.")))
        );
        for conflict in [
            raw.replace("73", "74"),
            raw.replace("Item 7. Management", "Item 5. Management"),
        ] {
            assert!(
                matches!(run(&conflict),Ok(d) if d.issues.contains("Item 3 has multiple substantive candidates"))
            );
        }
    }

    #[test]
    fn citation_must_begin_with_the_reference() {
        let phrase =
            "Item 1A. Risk Factors for a discussion of specific risks. Other risks may apply.";
        assert!(super::super::annual::citation(phrase, None));
        assert!(!super::super::annual::citation(
            &format!("Item 1. Business. We sell services. See {phrase}"),
            None
        ));
    }
}
