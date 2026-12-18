//! The published review is a frozen snapshot. Check the relationships
//! between the ledgers and exports without requiring the local SEC archive.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Id = (String, String);

#[derive(Deserialize)]
struct Decision {
    cik: String,
    accession: String,
    raw_hash: String,
    status: String,
    action: String,
    form: String,
    equity_symbols: Vec<String>,
    #[serde(default)]
    evidence: Value,
    #[serde(default)]
    quarterly: Value,
    #[serde(default)]
    companyfacts_gaps: Vec<String>,
    #[serde(default)]
    remaining_issues: Vec<String>,
    holds: Vec<String>,
}

fn ledger(path: &Path) -> Result<BTreeMap<Id, Decision>> {
    let mut rows = BTreeMap::new();
    for line in BufReader::new(fs::File::open(path)?).lines() {
        let row: Decision = serde_json::from_str(&line?)?;
        if rows
            .insert((row.cik.clone(), row.accession.clone()), row)
            .is_some()
        {
            return Err("duplicate review key".into());
        }
    }
    Ok(rows)
}

#[derive(Deserialize)]
struct Open {
    cik: String,
    accession: String,
    action: String,
    remaining_issues: String,
    holds: String,
}

#[test]
fn published_review_preserves_the_queue_and_blocks_unverified_symbols() -> Result<()> {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    let prior = ledger(&docs.join("annual-review.jsonl"))?;
    let decisions = ledger(&docs.join("annual-followup.jsonl"))?;
    if prior.len() != 2263 || !decisions.keys().eq(prior.keys()) {
        return Err("review keys changed".into());
    }
    let mut open = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    let mut eligible = BTreeMap::<_, BTreeSet<_>>::new();
    let mut supplemented = BTreeSet::new();
    for (key, row) in &decisions {
        let before = prior.get(key).ok_or("unknown key")?;
        if before.raw_hash != row.raw_hash
            || (matches!(before.status.as_str(), "resolved" | "asset_backed")
                && row.status != before.status)
        {
            return Err(format!("source or prior disposition changed {key:?}").into());
        }
        if matches!(before.status.as_str(), "review" | "joint_review") {
            let hash = row
                .evidence
                .get("hash")
                .and_then(Value::as_str)
                .ok_or("missing supplemental evidence")?;
            screener::model::validate_hash(hash)?;
            supplemented.insert(&row.accession);
        }
        if row.status == "resolved" {
            if !row.holds.is_empty()
                || !row.remaining_issues.is_empty()
                || row.evidence.get("error").is_some()
            {
                return Err(format!("unresolved evidence {key:?}").into());
            }
            if !row.companyfacts_gaps.is_empty()
                && (row.action != "use_scoped_facts_only"
                    || row.quarterly.get("verified") != Some(&json!(true))
                    || row
                        .quarterly
                        .get("coreg")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty))
            {
                return Err(format!("unsupported coverage substitution {key:?}").into());
            }
            if row.action == "use_scoped_facts_only" {
                if row.evidence.pointer("/checks/attributed") != Some(&json!(true))
                    || row
                        .evidence
                        .pointer("/checks/scoped_hash")
                        .and_then(Value::as_str)
                        .is_none()
                {
                    return Err(format!("unproven joint scope {key:?}").into());
                }
            } else if row.action != "ready_for_screen" {
                return Err("unknown resolution".into());
            }
        } else if matches!(row.status.as_str(), "review" | "joint_review") {
            open.insert(key.clone(), row);
        } else if row.status != "asset_backed" {
            return Err("unknown disposition".into());
        }
        if row.status != "resolved" || row.action == "use_scoped_facts_only" {
            blocked.insert(row.cik.as_str());
        }
        for symbol in &row.equity_symbols {
            if row.status != "resolved" || row.form != "10-K" || row.action != "ready_for_screen" {
                return Err("invalid symbol source".into());
            }
            eligible
                .entry(symbol.as_str())
                .or_default()
                .insert(row.cik.as_str());
        }
    }
    if supplemented.len() != 708 {
        return Err("supplemental coverage changed".into());
    }
    for record in csv::Reader::from_path(docs.join("annual-open.csv"))?.deserialize::<Open>() {
        let item = record?;
        let row = open
            .remove(&(item.cik, item.accession))
            .ok_or("unexpected open case")?;
        if item.action != row.action
            || item.holds != row.holds.join(" | ")
            || item.remaining_issues != row.remaining_issues.join(" | ")
        {
            return Err("queue does not match review".into());
        }
    }
    if !open.is_empty() {
        return Err("missing open cases".into());
    }
    let text = fs::read_to_string(docs.join("annual-followup-watchlist.csv"))?;
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        if line.split(',').count() > 25 {
            return Err("oversized screening batch".into());
        }
        for symbol in line.split(',') {
            let owners = eligible.get(symbol).ok_or("no equity source")?;
            if !seen.insert(symbol) || owners.len() != 1 || !owners.is_disjoint(&blocked) {
                return Err(format!("ambiguous or blocked symbol {symbol}").into());
            }
        }
    }
    if seen.len() != 395 {
        return Err("unexpected candidate count".into());
    }
    Ok(())
}
