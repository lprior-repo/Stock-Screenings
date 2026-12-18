//! Reviewed boundaries for exact archived documents. This layer never
//! rewrites the raw Filing, candidate list, hashes or parser warnings.
use super::{Error, Filing, Result, sha256};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const LEDGER: &str = include_str!("../../../docs/annual-section-review.csv");

#[derive(Deserialize)]
struct Record {
    accession: String,
    form: String,
    raw_sha256: String,
    primary_sha256: String,
    lines_sha256: String,
    issue: String,
    disposition: String,
    lines: String,
    finding: String,
    resolved: bool,
}

/// One issue-level determination. Lines are one-based in the exact
/// transcript, including separate cross-references or competing captions.
#[derive(Serialize)]
pub struct SectionReview {
    pub accession: String,
    pub issue: String,
    pub disposition: String,
    pub lines: Vec<usize>,
    pub finding: String,
    pub resolved: bool,
}

/// Return only reviews of the identical primary text, form and issue.
/// A resolved section question does not establish issuer, amendment,
/// exhibit, period or accounting validity. Keep those checks independent.
pub fn reviewed_sections(report: &Filing) -> Result<Vec<SectionReview>> {
    read_ledger(report, LEDGER)
}

fn read_ledger(report: &Filing, ledger: &str) -> Result<Vec<SectionReview>> {
    let mut reviews = Vec::new();
    let mut seen = BTreeSet::new();
    let mut digest = None;
    for entry in csv::Reader::from_reader(ledger.as_bytes()).deserialize::<Record>() {
        let r = entry?;
        if r.form != report.form
            || r.raw_sha256 != report.sha256
            || r.primary_sha256 != report.primary_sha256
            || report.accession.as_ref().is_some_and(|a| a != &r.accession)
            || !report.issues.contains(&r.issue)
        {
            continue;
        }
        if digest.is_none() {
            digest = Some(sha256(&serde_json::to_vec(&report.lines)?));
        }
        if digest.as_ref() != Some(&r.lines_sha256) {
            continue;
        }
        let lines = r
            .lines
            .split_whitespace()
            .map(|s| {
                s.parse::<usize>()
                    .map_err(|_| Error::Integrity("invalid review line".into()))
            })
            .collect::<Result<Vec<_>>>()?;
        if lines.is_empty()
            || lines.iter().any(|n| *n == 0 || *n > report.lines.len())
            || lines.windows(2).any(|p| matches!(p,[a,b]if a>=b))
            || r.finding.is_empty()
            || !seen.insert(r.issue.clone())
        {
            return Err(Error::Integrity(
                "invalid annual section review evidence".into(),
            ));
        }
        let supported = match r.disposition.as_str() {
            "amendment_only" => {
                report.form == "10-K/A"
                    && report.amendment
                    && report.items.is_empty()
                    && r.issue == "no item boundaries recognized"
            }
            "optional_blank" => {
                matches!(
                    r.issue.as_str(),
                    "Item 9 has no separate body"
                        | "Item 9B has no separate body"
                        | "Item 16 has no separate body"
                        | "Item 6 has no separate body"
                ) && report.items.iter().any(|t| {
                    t.heading_line == t.end_line_inclusive
                        && lines.contains(&t.heading_line)
                        && r.issue == format!("Item {} has no separate body", t.item)
                })
            }
            "cross_reference" | "paired_sections" | "running_header" | "contents_entry"
            | "source_caption" | "alternate_index" => {
                report.form == "10-K"
                    && !report.amendment
                    && (r.issue.starts_with("Item ")
                        && (r.issue.ends_with(" has multiple substantive candidates")
                            || r.issue.ends_with(" has no separate body"))
                        || r.issue.starts_with("key annual item ")
                            && r.issue.ends_with(" not located")
                        || r.issue == "no item boundaries recognized")
            }
            _ => false,
        };
        if r.resolved && !supported {
            return Err(Error::Integrity(
                "unsupported annual section disposition".into(),
            ));
        }
        reviews.push(SectionReview {
            accession: r.accession,
            issue: r.issue,
            disposition: r.disposition,
            lines,
            finding: r.finding,
            resolved: r.resolved,
        });
    }
    Ok(reviews)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dossier::filing::parse;

    #[track_caller]
    fn check(condition: bool) -> Result<()> {
        if !condition {
            return Err(Error::Invalid(format!(
                "invalid review at {}",
                std::panic::Location::caller()
            )));
        }
        Ok(())
    }

    fn fixture() -> Result<(Filing, String)> {
        let report = parse(
            b"Item 9. Accountant changes\nItem 9A. Controls\nControls evaluated.",
            Some("10-K"),
            None,
            None,
        )?;
        let lines = sha256(&serde_json::to_vec(&report.lines)?);
        let header = LEDGER
            .lines()
            .next()
            .ok_or_else(|| Error::Invalid("missing review header".into()))?;
        let ledger = format!(
            "{header}\n0001234567-26-000001,10-K,{},{},{lines},Item 9 has no separate body,optional_blank,1 2,Consecutive headings,true\n",
            report.sha256, report.primary_sha256
        );
        Ok((report, ledger))
    }

    #[test]
    fn broad_exemptions_and_transcript_drift_are_rejected() -> Result<()> {
        let (mut report, ledger) = fixture()?;
        check(
            matches!(read_ledger(&report,&ledger)?.as_slice(),[review] if review.resolved && review.lines==[1,2]),
        )?;
        check(reviewed_sections(&report)?.is_empty())?;
        check(
            read_ledger(
                &report,
                &ledger.replace(
                    "Item 9 has no separate body",
                    "key annual item 8 not located",
                ),
            )
            .is_err(),
        )?;
        check(read_ledger(&report, &ledger.replace("1 2,", "1 4,")).is_err())?;
        check(read_ledger(&report, &ledger.replace("optional_blank", "amendment_only")).is_err())?;
        report.lines.push("A new response".to_owned());
        check(read_ledger(&report, &ledger)?.is_empty())?;
        Ok(())
    }

    #[test]
    fn each_hash_and_form_must_match() -> Result<()> {
        let (mut report, ledger) = fixture()?;
        for changed in [
            ledger.replacen(&report.sha256, "bad", 1),
            ledger.replace(",10-K,", ",10-K/A,"),
            ledger.replace("Item 9 has no separate body", "unknown issue"),
        ] {
            check(read_ledger(&report, &changed)?.is_empty())?;
        }
        report.primary_sha256.push('0');
        check(read_ledger(&report, &ledger)?.is_empty())?;
        let (mut other, ledger) = fixture()?;
        other.accession = Some("0001234567-26-000002".to_owned());
        check(read_ledger(&other, &ledger)?.is_empty())?;
        Ok(())
    }

    #[test]
    fn ledger_contains_unique_source_issue_pairs() -> Result<()> {
        let mut seen = BTreeSet::new();
        for r in csv::Reader::from_reader(LEDGER.as_bytes()).deserialize::<Record>() {
            let r = r?;
            check(seen.insert((r.raw_sha256.clone(), r.issue.clone())))?;
            for hash in [&r.raw_sha256, &r.primary_sha256, &r.lines_sha256] {
                check(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))?;
            }
            check(!r.finding.is_empty() && !r.lines.is_empty() && r.accession.len() == 20)?;
            if matches!(
                r.disposition.as_str(),
                "missing_required" | "special_scope" | "inline_error"
            ) {
                check(!r.resolved)?;
            }
        }
        check(!seen.is_empty())?;
        Ok(())
    }
}
