//! Explicit cross-references, inline responses and annual page furniture.
use super::{annual, page_number};
use regex::Regex;

fn part_three(text: &str) -> bool {
    text.contains("proxy statement") && (text.contains("incorporated by reference") || text.contains("incorporated herein by reference"))
    && (text.starts_with("the information required for the items contained in part iii ")
        || text.starts_with("for part iii, except as set forth below, the information set forth in our definitive proxy statement")
        || text.starts_with("the information for the following items of part iii has been omitted from this annual report") && text.contains("the information required by part iii will be included")
        || text.starts_with("except as noted below, the information required by items 10, 11, 12, 13 and 14 ")
        || text.starts_with("except as indicated below, the following required information is incorporated by reference")
        || text.starts_with("pursuant to general instruction g to form 10-k, items 10 through 14 are incorporated by reference")
        || text.starts_with("* the information not otherwise provided herein that is required by items 10, 11, 12, 13 and 14 ") && text.contains("items 10, 11, 12, 13 and 14 are incorporated"))
}

// Some issuers place the shared reference above a group with individual
// disclosures between the headings. Require a complete ordered group and
// never cross another Part. A footnote must match the actual marker.
pub(super) fn notice(
    lines: &[String],
    start: usize,
    code: &str,
    pattern: &Regex,
) -> Option<(usize, bool)> {
    if !matches!(code, "4" | "10" | "11" | "12" | "13" | "14") {
        return None;
    }
    let title = lines.get(start)?;
    let footnote = title.rsplit_once('|').map(|(_, v)| v.trim());
    if let Some(marker @ ("*" | "(a)" | "(b)" | "(c)" | "(d)" | "(e)")) = footnote {
        let mut notes = lines
            .iter()
            .enumerate()
            .skip(start)
            .take(50)
            .filter(|(_, s)| s.starts_with(marker) && s.len() < 1000);
        let (k, text) = notes.next()?;
        let text = text.to_ascii_lowercase();
        if notes.next().is_some() {
            return None;
        }
        if text == "* item omitted because no answer is called for or item is not applicable." {
            return Some((k.checked_add(1)?, false));
        }
        if code != "4"
            && text.contains("proxy statement")
            && text.contains("incorporated herein by reference")
        {
            return Some((k.checked_add(1)?, true));
        }
    }
    if code == "4" {
        return None;
    }
    let begin = lines
        .get(..start)?
        .iter()
        .enumerate()
        .rev()
        .take(100)
        .find(|(_, s)| s.eq_ignore_ascii_case("part iii"))?
        .0;
    let mut group = ["10", "11", "12", "13", "14"].into_iter();
    let mut reference = None;
    let mut last = None;
    for (k, s) in lines.iter().enumerate().skip(begin).take(120) {
        if s.eq_ignore_ascii_case("part iv") {
            break;
        }
        if let Some(found) = pattern.captures(s) {
            if Some(found.get(1)?.as_str()) != group.next() || super::toc_page(s) {
                return None;
            }
            if k == start && found.get(1)?.as_str() != code {
                return None;
            }
            if found.get(1)?.as_str() == "14" {
                last = Some(k);
                break;
            }
        }
        if s.len() < 1800 && part_three(&s.to_ascii_lowercase()) {
            reference = Some(k.checked_add(1)?);
        }
    }
    let end = last?;
    if end < start {
        return None;
    }
    if let Some(text) = lines.get(end.checked_add(1)?).filter(|s| s.len() < 1800)
        && title.ends_with('*')
        && part_three(&text.to_ascii_lowercase())
    {
        return Some((end.checked_add(2)?, true));
    }
    Some((reference?, true))
}

pub(super) fn inline(title: &str, code: &str) -> Option<bool> {
    let text = title.to_ascii_lowercase();
    if matches!(code, "10" | "11" | "12" | "13" | "14")
        && text.contains("proxy statement")
        && (text.contains("is incorporated herein by reference")
            || text.contains("we incorporate this information by reference to"))
    {
        return Some(true);
    }
    if text.starts_with("item 2. properties. we do not own any material real property.")
        || text.starts_with("item 3. legal proceedings. from time to time, the company and its subsidiaries may become involved in actions, claims")
        || text.ends_with(" | n/a") {
        return Some(false)
    }
    None
}

pub(super) fn continuation(lines: &[String], i: usize, code: &str, previous: usize) -> bool {
    let Some(first) = lines.get(previous) else {
        return false;
    };
    let Some(title) = lines.get(i) else {
        return false;
    };
    let lower = title.to_ascii_lowercase();
    let next = lines.get(i.saturating_add(1)).map_or("", String::as_str);
    let prior = i
        .checked_sub(1)
        .and_then(|n| lines.get(n))
        .map_or("", String::as_str);
    if matches!(code,"10"|"11"|"12"|"13"|"14") && i==previous.saturating_add(1)
        && lower.contains("definitive proxy statement") && lower.contains("within 120 days")
        && (lower.starts_with(&format!("item {code} will be incorporated by reference pursuant to regulation 14a"))
        ||lower.starts_with(&format!("item {code} is hereby incorporated by reference to "))
        ||lower.starts_with("item 12, including the information required by item 201(d) of regulation s-k, is hereby incorporated by reference to ")) {
        return true
    }
    if code == "12"
        && first == title
        && next.starts_with(
            "Information with respect to this item may be found in our definitive proxy statement",
        )
        && lines
            .get(previous.saturating_add(1))
            .is_some_and(|s| s == next)
        && lines
            .get(previous.saturating_add(2))
            .is_some_and(|s| s == "EQUITY COMPENSATION PLAN INFORMATION")
        && lines
            .get(i.saturating_add(2))
            .is_some_and(|s| s.starts_with("Item 13."))
    {
        return true;
    }
    if code == "8"
        && first == title
        && prior.starts_with("F-")
        && next
            == "The financial statements required by this item begin on page F-1. See the Index to Financial Statements on the following page. No supplementary financial data is required for a smaller reporting company."
        && lines
            .get(previous.saturating_add(1)..i)
            .is_some_and(|body| {
                body.iter().any(|s| {
                    s.to_ascii_lowercase()
                        .contains("independent registered public accounting firm")
                })
            })
    {
        return true;
    }
    if code == "1"
        && lower == "item 1. business contents"
        && prior.eq_ignore_ascii_case("table of contents")
        && lines
            .get(previous.saturating_add(1))
            .is_some_and(|s| s.eq_ignore_ascii_case("contents of item 1. business"))
    {
        return true;
    }
    if code == "15"
        && lower == "item 15. 3. exhibits"
        && prior.eq_ignore_ascii_case("table of contents")
        && next.starts_with("Please note that the agreements included as exhibits")
        && lines.get(previous..i).is_some_and(|body| {
            body.iter()
                .any(|s| s.starts_with("Item 15. 2. Consolidated Schedule"))
        })
    {
        return true;
    }
    if code == "7A"
        && first == title
        && prior.ends_with("AND SUBSIDIARIES")
        && next.starts_with("The following tables reflect the earnings simulation results")
        && i.checked_sub(2)
            .and_then(|n| lines.get(n))
            .is_some_and(|s| s.eq_ignore_ascii_case("table of contents"))
    {
        return true;
    }
    if code == "9B"
        && first == title
        && prior.eq_ignore_ascii_case("table of contents")
        && i == previous.saturating_add(5)
        && lines.get(previous..previous.saturating_add(3)) == lines.get(i..i.saturating_add(3))
        && next == "Trading Plans of Our Directors and Officers"
    {
        return true;
    }
    if code == "1C"
        && first.eq_ignore_ascii_case(title)
        && next == "1. Board of Directors’ Oversight"
        && lines
            .get(previous.saturating_add(1))
            .is_some_and(|s| s == "Cybersecurity Risk Management and Strategy")
    {
        return true;
    }
    match code {
        "9A" if first
            .trim_end_matches('.')
            .eq_ignore_ascii_case("item 9a. controls and procedures") =>
        {
            (lower == "item 9a(t). controls and procedures"
                || lower == "item 9a. internal control over financial reporting")
                && (next.starts_with("Our management is responsible for") || next.starts_with("Our management, including our principal executive officer and principal financial officer, is responsible for"))
                || first == title
                    && page_number(prior)
                    && next.eq_ignore_ascii_case("report of independent registered accounting firm")
        }
        "15" => {
            prior.eq_ignore_ascii_case("the following is a list of exhibits:")
                && lower.ends_with("exhibits and consolidated financial statement schedules")
                && next.starts_with("(a) |")
        }
        "13" => {
            lower == "item 13 a. subsequent events"
                && next.starts_with("In accordance with ASC 855-10")
        }
        "1A" => {
            first == title
                && prior.eq_ignore_ascii_case("table of contents")
                && next.starts_with(char::is_lowercase)
                && i.checked_sub(3)
                    .and_then(|n| lines.get(n))
                    .is_some_and(|s| !s.ends_with(['.', '?', '!']))
        }
        "7" => {
            lower == "item 7. md&a"
                && prior.eq_ignore_ascii_case("part ii")
                && first
                    .to_ascii_lowercase()
                    .contains("discussion and analysis")
        }
        "8" => {
            let Some(body) = lines.get(previous.saturating_add(1)..i) else {
                return false;
            };
            let before = body.iter().take(8).any(|s| {
                s.eq_ignore_ascii_case("table of contents")
                    || s.eq_ignore_ascii_case("index to consolidated financial statements")
            });
            let audit = annual::starts_statements(body);
            let tables = lines.iter().skip(i.saturating_add(1)).take(4).any(|s| {
                s.eq_ignore_ascii_case("consolidated balance sheets")
                    || s.to_ascii_lowercase()
                        .starts_with("consolidated statements of financial condition as of")
            });
            let financial = first.to_ascii_lowercase().contains("financial statements")
                && lower.contains("financial statements");
            financial
                && body.len() < 100
                && (audit
                    && tables
                    && !body
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case("consolidated balance sheets"))
                    || before
                        && body.iter().all(|s| s.len() < 150)
                        && body
                            .iter()
                            .any(|s| s.to_ascii_lowercase().contains("cash flows"))
                        && lines
                            .get(i.saturating_add(1)..)
                            .is_some_and(annual::starts_statements))
        }
        _ => false,
    }
}

// Confirm repeated running heads from sequential folios. Do not collapse a
// second substantive heading with no page evidence or a new registrant.
fn folio(lines: &[String], i: usize) -> Option<(usize, &str)> {
    let prior = lines.get(i.checked_sub(1)?)?;
    if let Ok(page) = prior.parse::<usize>() {
        return Some((page, ""));
    }
    if prior.len() > 105 {
        return None;
    }
    let prev = lines.get(i.checked_sub(2)?)?;
    if prior.ends_with("FORM 10-K ANNUAL REPORT") || prior.ends_with("AND SUBSIDIARIES") {
        return Some((prev.parse().ok()?, prior));
    }
    if prior.eq_ignore_ascii_case("table of contents") {
        let prefix = lines.get(i.checked_sub(3)?)?;
        if prev.to_ascii_lowercase().ends_with("form 10-k") {
            return Some((prefix.parse().ok()?, prev));
        }
        if prefix.to_ascii_lowercase().ends_with("form 10-k") {
            return Some((prev.parse().ok()?, prefix));
        }
        if let Some((footer, n)) = prev.rsplit_once(' ')
            && footer
                .trim_end_matches([' ', '|'])
                .to_ascii_lowercase()
                .ends_with("form 10-k")
        {
            return Some((n.parse().ok()?, footer.trim_end_matches([' ', '|'])));
        }
    }
    if prior.ends_with(", Inc.") {
        let number = lines
            .iter()
            .skip(i.checked_add(1)?)
            .take(2)
            .find_map(|s| s.parse::<usize>().ok())?;
        return Some((number, prior));
    }
    None
}

pub(super) fn running_heads(lines: &[String], cuts: &mut Vec<(usize, Vec<String>)>) {
    use std::collections::{BTreeMap, BTreeSet};
    let mut runs = BTreeMap::<&str, (usize, usize)>::new();
    let mut max = BTreeMap::<&str, usize>::new();
    for (i, labels) in cuts.iter() {
        if labels.len() == 1
            && let Some((p, footer)) = folio(lines, *i)
        {
            let (last, n) = runs.entry(footer).or_default();
            *n = if last.checked_add(1) == Some(p) {
                n.saturating_add(1)
            } else {
                1
            };
            *last = p;
            let m = max.entry(footer).or_default();
            *m = (*m).max(*n);
        }
    }
    let mut seen = BTreeSet::new();
    let mut titles = BTreeMap::new();
    let mut active = None;
    let mut skip = BTreeSet::new();
    for (n, (i, labels)) in cuts.iter().enumerate() {
        let [label] = labels.as_slice() else {
            active = None;
            continue;
        };
        let prev = active.replace(label);
        let Some(title) = lines.get(*i) else { continue };
        let repeated = titles
            .insert(label, title)
            .is_some_and(|s: &String| s.eq_ignore_ascii_case(title));
        let Some((p, footer)) = folio(lines, *i) else {
            continue;
        };
        let Some(line) = lines.get(*i).filter(|s| s.len() < 180) else {
            continue;
        };
        let branded = footer.to_ascii_lowercase().ends_with("form 10-k");
        if max.get(footer).copied().unwrap_or_default() < 5
            && !(branded && (max.get(footer).copied().unwrap_or_default() >= 2))
        {
            continue;
        }
        if footer.ends_with("FORM 10-K ANNUAL REPORT")
            && lines
                .get(i.saturating_add(1))
                .is_some_and(|s| s.eq_ignore_ascii_case("table of contents"))
            && cuts
                .get(n.saturating_add(2))
                .is_some_and(|(k, codes)| *k == i.saturating_add(3) && codes == labels)
        {
            skip.insert(*i);
        }
        if let Some((next, codes)) = cuts.get(n.saturating_add(1))
            && codes == labels
            && *next <= i.saturating_add(3)
            && lines.get(i.saturating_add(1)..*next).is_some_and(|body| {
                body.iter().all(|s| {
                    s.eq_ignore_ascii_case("table of contents")
                        || s.eq_ignore_ascii_case("financial condition and results of operations")
                })
            })
        {
            skip.insert(*i);
        }
        let lower = line.to_ascii_lowercase();
        let page_title = branded
            && (lower.starts_with(&format!("item {} | ", label.to_ascii_lowercase()))
                || lower.starts_with("item 1(a) | ")
                || lower.starts_with("item 7 consolidated results of "));
        let old = seen.contains(&(footer, line));
        if prev == Some(label)
            && (old || repeated || page_title || lower.starts_with("item 7. md&a - "))
            && p > 0
        {
            skip.insert(*i);
        }
        seen.insert((footer, line));
    }
    cuts.retain(|(i, _)| !skip.contains(i));
}

fn statements(body: &[String]) -> bool {
    (annual::starts_statements(body)
        || matches!(body,[_,_,opinion,report,..] if opinion=="Opinion" && report.starts_with("We have audited the accompanying consolidated financial statements")))
        && body
            .iter()
            .any(|s| s.eq_ignore_ascii_case("consolidated balance sheets"))
        && body
            .iter()
            .any(|s| s.eq_ignore_ascii_case("consolidated statements of cash flows"))
}

fn unique(lines: &[String], predicate: impl Fn(&str) -> bool) -> Option<usize> {
    let mut rows = lines.iter().enumerate().filter(|(_, s)| predicate(s));
    let (i, _) = rows.next()?;
    rows.next().is_none().then_some(i)
}

// A numbered section is sometimes omitted on the printed page. Require
// specific disclosure text, adjacent annual sections and a single anchor.
pub(super) fn recover(lines: &[String], cuts: &mut Vec<(usize, Vec<String>)>) {
    let mut extra = Vec::new();
    for pair in cuts.windows(2) {
        let [(at, left), (end, right)] = pair else {
            continue;
        };
        let ([l], [r]) = (left.as_slice(), right.as_slice()) else {
            continue;
        };
        let Some(body) = lines.get(at.saturating_add(1)..*end) else {
            continue;
        };
        let result = match (l.as_str(), r.as_str()) {
            ("1", "1B") => unique(body, |s| s.eq_ignore_ascii_case("risk factors"))
                .filter(|k| {
                    body.get(k.saturating_add(1)).is_some_and(|s| {
                        s.starts_with(
                            "Investing in our common stock involves a high degree of risk.",
                        )
                    }) && body
                        .iter()
                        .skip(*k)
                        .filter(|s| s.starts_with("Risks Related to "))
                        .count()
                        >= 2
                })
                .map(|k| (k, "1A")),
            ("7A", "9") => unique(body, |s| {
                s.eq_ignore_ascii_case("item 1. financial statements")
            })
            .or_else(|| {
                unique(body, |s| {
                    s.eq_ignore_ascii_case(
                        "report of independent registered public accounting firm",
                    )
                })
            })
            .filter(|k| body.get(*k..).is_some_and(statements))
            .map(|k| (k, "8")),
            ("7", "9") => unique(body, |s| {
                s.eq_ignore_ascii_case("report of independent registered public accounting firm")
            })
            .filter(|k| {
                body.get(*k..).is_some_and(statements)
                    && body
                        .iter()
                        .take(*k)
                        .any(|s| s == "CONSOLIDATED FINANCIAL STATEMENTS")
            })
            .map(|k| (k, "8")),
            ("14", "16") => unique(body, |s| {
                s.eq_ignore_ascii_case("item g15. exhibits and financial statement schedules")
            })
            .filter(|k| {
                body.get(k.saturating_add(1))
                    .is_some_and(|s| s.starts_with("The following exhibits are filed"))
            })
            .map(|k| (k, "15")),
            _ => None,
        };
        if let Some((k, label)) = result {
            extra.push((
                at.saturating_add(1).saturating_add(k),
                vec![label.to_owned()],
            ));
        }
    }
    for (i, labels) in cuts.iter_mut() {
        let Some(line) = lines.get(*i) else { continue };
        let next = lines.get(i.saturating_add(1)).map_or("", String::as_str);
        let before = lines
            .get(..*i)
            .and_then(|s| s.last())
            .map_or("", String::as_str);
        let replacement = if line.eq_ignore_ascii_case("item 1b. risk factors")
            && next.starts_with("The risks described below")
            && lines
                .get(i.saturating_add(2))
                .is_some_and(|s| s.eq_ignore_ascii_case("risk factor summary"))
        {
            Some("1A")
        } else if line.eq_ignore_ascii_case("item 9. controls and procedures")
            && next.eq_ignore_ascii_case("(a) evaluation of disclosure controls and procedures.")
            && lines
                .iter()
                .take(150)
                .any(|s| s.starts_with("Item 9. Controls and Procedures. | F-"))
        {
            Some("9A")
        } else if line.eq_ignore_ascii_case("item 6. exhibits")
            && before.eq_ignore_ascii_case("part iv")
            && next == "2.1 |"
            && lines
                .iter()
                .take(200)
                .any(|s| s.eq_ignore_ascii_case("item 15."))
        {
            Some("15")
        } else if line.eq_ignore_ascii_case("item 15.")
            && next.eq_ignore_ascii_case("form 10-k summary")
            && lines.get(i.saturating_add(2)).is_some_and(|s| {
                s.to_ascii_lowercase().starts_with("none")
                    || s.to_ascii_lowercase().starts_with("not applicable")
            })
        {
            Some("16")
        } else {
            None
        };
        if let Some(label) = replacement {
            labels.clear();
            labels.push(label.to_owned());
        }
    }
    for (i, s) in lines.iter().enumerate() {
        if s.eq_ignore_ascii_case("description of business")
            && lines
                .get(i.saturating_add(1))
                .is_some_and(|l| l.contains("was organized in the state of"))
            && lines.get(i.saturating_add(2)).is_some_and(|page| {
                lines
                    .iter()
                    .take(i)
                    .take(120)
                    .zip(lines.iter().skip(1))
                    .any(|(title, n)| {
                        title.eq_ignore_ascii_case("description of business.")
                            && n == page
                            && page_number(n)
                    })
            })
            && cuts
                .iter()
                .find(|(k, _)| *k > i)
                .is_some_and(|(_, labels)| labels.iter().any(|l| l == "1A"))
        {
            extra.push((i, vec!["1".into()]));
        }
        let next = lines.get(i.saturating_add(1)).map_or("", String::as_str);
        if s.eq_ignore_ascii_case("item g15. exhibits and financial statement schedules")
            && next.starts_with("The following exhibits are filed")
            && lines
                .get(..i)
                .and_then(|v| v.last())
                .is_some_and(|v| v.eq_ignore_ascii_case("part iv"))
        {
            extra.push((i, vec!["15".into()]));
        }
        if s.eq_ignore_ascii_case("the following exhibits are filed as part of this report:")
            && next.eq_ignore_ascii_case("no. | | description")
            && lines
                .get(i.saturating_add(2))
                .is_some_and(|s| s.starts_with("3.1 |"))
            && cuts
                .iter()
                .rev()
                .find(|(j, _)| *j < i)
                .is_some_and(|(_, codes)| codes.iter().any(|c| c == "14"))
        {
            extra.push((i, vec!["15".into()]));
        }
    }
    cuts.extend(extra);
    cuts.sort_by_key(|v| v.0);
}

pub(super) fn paired_reference(lines: &[String], cuts: &mut Vec<(usize, Vec<String>)>) {
    if cuts.iter().any(|(_, codes)| codes.iter().any(|s| s == "8")) {
        return;
    }
    let Some(first) = unique(lines, |s| {
        s.starts_with("ITEM 8A. FINANCIAL STATEMENTS AND SUPPLEMENTARY DATA OF ")
    }) else {
        return;
    };
    let Some([a, b, c, d]) = lines.get(first..first.saturating_add(4)) else {
        return;
    };
    let Some((left, right)) = a
        .strip_prefix("ITEM 8A. FINANCIAL STATEMENTS AND SUPPLEMENTARY DATA OF ")
        .zip(c.strip_prefix("ITEM 8B. FINANCIAL STATEMENTS AND SUPPLEMENTARY DATA OF "))
    else {
        return;
    };
    let matches = |name: &str, body: &str| {
        body.eq_ignore_ascii_case(&format!("The financial statements and supplementary data of {name} required by this item are filed as exhibits to this report, are listed under Item 15(a)(1) and (2), and are incorporated by reference in this report."))
    };
    if left != right
        && matches(left, b)
        && matches(right, d)
        && cuts
            .iter()
            .find(|(i, _)| *i > first)
            .is_some_and(|(i, codes)| {
                *i == first.saturating_add(4) && codes.iter().any(|c| c == "9")
            })
    {
        cuts.push((first, vec!["8".into()]));
        cuts.sort_by_key(|v| v.0);
    }
}

pub(super) fn cross_reference(lines: &[String], i: usize) -> bool {
    let Some(line) = lines.get(i).filter(|s| s.len() < 1400) else {
        return false;
    };
    let prior = |n| {
        i.checked_sub(n)
            .and_then(|j| lines.get(j))
            .map_or("", String::as_str)
    };
    let next = lines.get(i.saturating_add(1)).map_or("", String::as_str);
    let text = line.to_ascii_lowercase();
    if (text.starts_with("item 1a. ")
        && prior(1).contains("See also “")
        && prior(1).ends_with("” in this")
        && text.contains(" will endeavor in good faith to allocate "))
        || (text == "item 1a. risk factors."
            && prior(1).eq_ignore_ascii_case("table of contents")
            && page_number(prior(2))
            && prior(3).ends_with("is comprised of experienced")
            && next.starts_with("information security personnel"))
        || (text == "item 1b | unresolved staff comments"
            && prior(1).eq_ignore_ascii_case("table of contents")
            && prior(2).to_ascii_lowercase().contains("form 10-k ")
            && next.starts_with("The Risk Committee of the Board of Directors")
            && lines
                .iter()
                .skip(i)
                .take(5)
                .any(|s| s.contains("cybersecurity personnel")))
    {
        return true;
    }
    (text.starts_with("item 1a. risk factors—") && prior(1).ends_with("See “") && next.starts_with(".”"))
    || (text=="item 8. financial statements note #" && next=="For the year ended December 31,")
    || (text=="item 1. business, other executive management" && prior(1)=="also" && prior(2)=="See" && next==".")
    || (text=="item" && prior(1)=="accompanying"&&next=="9A, Management’s")
    || (text.starts_with("item 1, “management’s discussion and analysis")&&text.ends_with("under item 7")&& next.starts_with("and Note "))
    || (text.starts_with("item 7. management's discussion and analysis of financial condition and results of operations and the consolidated financial statements and the accompanying notes thereto included in part ii, item 8 of this annual report")&& prior(1).eq_ignore_ascii_case("table of contents"))
    || (text.starts_with("item 7 “management’s discussion and analysis")&&text.contains("and item 8 “financial statements and supplementary data.”") && prior(1).ends_with("including"))
    || (text=="1(a). risk factors."&&prior(1).ends_with("and Part I, Item"))
    || (text=="item 8 topics |"&& next.starts_with("Item 8. Financial Statements"))
    || (text.starts_with("item 15. 2. consolidated schedule of investments in and advances to affiliates")&&next=="Schedules 12-14")
}

pub(super) fn index_pointer(body: &[String]) -> bool {
    let Some(first) = body.first() else {
        return false;
    };
    first.starts_with("The following consolidated financial statements of the registrant and its subsidiaries are included as a part of this Form 10-K:")
    && body.iter().filter(|v|page_number(v)).count()>=5
    && body.iter().all(|s|s.len()<170 && !s.ends_with('.') && !s.contains(['$','%']))
    && body.iter().any(|s|s.starts_with("Consolidated statements of cash flows"))
}

// Joint reports can incorporate the parent's proxy while explicitly
// omitting the same items for a wholly owned subsidiary. Preserve both.
pub(super) fn dual_notice(
    lines: &[String],
    start: usize,
    code: &str,
    pattern: &Regex,
) -> Option<(usize, usize)> {
    let group = ["10", "11", "12", "13", "14"];
    let offset = group.iter().position(|c| *c == code).filter(|i| *i < 4)?;
    let first = start.checked_sub(offset)?;
    for (text, expected) in lines.get(first..first.checked_add(5)?)?.iter().zip(group) {
        if pattern.captures(text)?.get(1)?.as_str() != expected || super::toc_page(text) {
            return None;
        }
    }
    let previous = lines.get(..first)?;
    let begin = previous
        .iter()
        .rposition(|s| s.eq_ignore_ascii_case("part iii"))?;
    if first.checked_sub(begin)? > 3 {
        return None;
    }
    let mut proxy = None;
    let mut omission = None;
    for (i, line) in lines.iter().enumerate().skip(begin).take(60) {
        if line.eq_ignore_ascii_case("part iv") {
            break;
        }
        let t = line.to_ascii_lowercase();
        if t.starts_with("information required")
            && t.contains("part iii")
            && t.contains("is incorporated by reference from")
            && t.contains("definitive proxy statement")
            && (t.contains("items 10, 11, 12, 13, and 14")
                || t.starts_with("information required by part iii as to ")
                    && t.contains("other than the information required in item 12"))
        {
            if proxy.is_some() {
                return None;
            }
            proxy = Some(i.checked_add(1)?);
        }
        if t.starts_with("information required")
            && t.contains("part iii")
            && t.replace(", and", " and")
                .contains("items 10, 11, 12 and 13")
            && t.contains("is omitted")
            && t.contains("instruction")
            && t.contains("wholly-owned subsidiaries")
        {
            if omission.is_some() {
                return None;
            }
            omission = Some(i.checked_add(1)?);
        }
    }
    Some((proxy?, omission?))
}

#[cfg(test)]
mod tests {
    use crate::dossier::filing::{parse, smaller_reporting_company};

    #[test]
    fn checkmark_must_belong_to_smaller_reporting_company() {
        let check =
            |s: &str| smaller_reporting_company(&s.lines().map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(
            check("Non-accelerated filer ☐ | | Smaller reporting company ☒"),
            Some(1)
        );
        assert_eq!(check("Smaller reporting company: ☑"), Some(1));
        assert_eq!(
            check("Non-accelerated filer\n☒ |\nSmaller reporting company\n☒"),
            Some(4)
        );
        for raw in [
            "Non-accelerated filer ☒ | Smaller reporting company ☐",
            "Smaller reporting company\n☒",
            "Smaller reporting company ☑\nSmaller reporting company ☐",
            "Not a smaller reporting company ☑",
            "Smaller reporting company ☐ | Emerging growth company ☒",
        ] {
            assert_eq!(check(raw), None);
        }
    }

    #[test]
    fn recover_unnumbered_statements_only_with_corroborating_tables() {
        let raw = "Item 7A. Market Risk\nRisk exposures were immaterial.\nReport of Independent Registered Public Accounting Firm\nTo the shareholders\nOpinion on the Financial Statements\nConsolidated Balance Sheets\nConsolidated Statements of Cash Flows\nItem 9. Changes\nNone.";
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(raw),Ok(d) if d.items.iter().any(|t| t.item=="8" && t.heading_line==3 && t.end_line_inclusive==7))
        );
        for invalid in [
            raw.replace("Cash Flows", "Income"),
            raw.replace("Opinion", "Notes"),
            raw.replace("Item 9.", "Item 10."),
        ] {
            assert!(
                matches!(run(&invalid),Ok(d) if d.issues.contains("key annual item 8 not located"))
            );
        }
    }

    #[test]
    fn explicit_notice_covers_only_the_complete_group() {
        let raw = "PART III\nThe information required for the Items contained in Part III is incorporated herein by reference from our definitive proxy statement.\nItem 10. Directors\nItem 11. Executive Compensation\nItem 12. Security Ownership\nAdditional information on authorized securities.\nItem 13. Relationships\nItem 14. Fees\nPART IV";
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(raw),Ok(d) if d.items.iter().any(|t|t.item=="11" && t.reference_lines==[2] && t.incorporated_by_reference))
        );
        for invalid in [
            raw.replace("Item 14.", "Item 15."),
            raw.replace("incorporated herein", "excluded"),
        ] {
            assert!(
                matches!(run(&invalid),Ok(d) if d.issues.contains("Item 11 has no separate body"))
            );
        }
    }

    #[test]
    fn repeated_annual_headings_require_numbered_folios() {
        let mut raw = String::new();
        for i in 1..=6 {
            raw.push_str(&format!("{i}\nItem 7. Management Discussion\nReported operating profit and income were materially different in year {i}.\n"));
        }
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(&raw),Ok(d) if d.items.iter().any(|t|t.item=="7" && t.heading_line==2 && t.end_line_inclusive==18))
        );
        raw.push_str("Item 7. Management Discussion\nA different registrant prepared this discussion of its operations.");
        assert!(
            matches!(run(&raw),Ok(d) if d.issues.contains("Item 7 has multiple substantive candidates"))
        );
    }

    #[test]
    fn joint_part_three_preserves_both_notices() {
        let raw = "Part III\nInformation required of Parent by Part III (Items 10, 11, 12, 13, and 14) is incorporated by reference from the definitive proxy statement.\nInformation required of Child by Part III (Items 10, 11, 12, and 13) is omitted per General Instruction I(2)(c) for wholly-owned subsidiaries.\nItem 10. Directors\nItem 11. Executive Compensation\nItem 12. Security Ownership\nItem 13. Relationships\nItem 14. Fees\nChild fees are listed here.";
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(raw),Ok(d) if d.items.iter().any(|it|it.item=="11" && it.reference_lines==[2,3]))
        );
        assert!(
            matches!(run(&raw.replace("is omitted","is provided")),Ok(d) if d.issues.contains("Item 11 has no separate body"))
        );
    }

    #[test]
    fn separate_footnote_must_refer_to_the_same_marker() {
        let raw = "Item 11. | Executive Compensation | (a)\nItem 12. Security Ownership\nOther information.\n(a) Information from our proxy statement is incorporated herein by reference.";
        let run = |text: &str| parse(text.as_bytes(), Some("10-K"), None, None);
        assert!(
            matches!(run(raw),Ok(d) if d.items.iter().any(|t| t.item=="11" && t.reference_lines==[4]))
        );
        assert!(
            matches!(run(&raw.replace("(a) Information","(b) Information")),Ok(d) if d.issues.contains("Item 11 has no separate body"))
        );
    }
}
