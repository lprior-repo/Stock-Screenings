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
    #[serde(default)]
    registration: Value,
    #[serde(default)]
    non_reliance_notices: Vec<Value>,
    #[serde(default)]
    screen_holds: Vec<String>,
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
    verify_watchlist(
        &docs.join("annual-followup-watchlist.csv"),
        &eligible,
        &blocked,
        395,
    )
}

fn verify_watchlist(
    path: &Path,
    eligible: &BTreeMap<&str, BTreeSet<&str>>,
    blocked: &BTreeSet<&str>,
    expected: usize,
) -> Result<()> {
    let text = fs::read_to_string(path)?;
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        if line.split(',').count() > 25 {
            return Err("oversized screening batch".into());
        }
        for symbol in line.split(',') {
            let owners = eligible.get(symbol).ok_or("no equity source")?;
            if !seen.insert(symbol) || owners.len() != 1 || !owners.is_disjoint(blocked) {
                return Err(format!("ambiguous or blocked symbol {symbol}").into());
            }
        }
    }
    if seen.len() != expected {
        return Err("unexpected candidate count".into());
    }
    Ok(())
}

#[test]
fn recheck_verifies_registration_and_vetoes_issuer_notices() -> Result<()> {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    let prior = ledger(&docs.join("annual-followup.jsonl"))?;
    let rows = ledger(&docs.join("annual-recheck.jsonl"))?;
    if !rows.keys().eq(prior.keys()) {
        return Err("changed queue".into());
    }
    let mut notices = BTreeSet::new();
    let mut open = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    let mut eligible = BTreeMap::<_, BTreeSet<_>>::new();
    let mut parents = BTreeSet::new();
    for (key, r) in &rows {
        let before = prior.get(key).ok_or("missing prior")?;
        let pending = matches!(before.status.as_str(), "review" | "joint_review");
        if before.raw_hash != r.raw_hash || pending != r.registration.is_object() {
            return Err("registration coverage changed".into());
        }
        if pending {
            for field in ["master_sha256", "submissions_sha256", "header_sha256"] {
                screener::model::validate_hash(
                    r.registration
                        .get(field)
                        .and_then(Value::as_str)
                        .ok_or("missing digest")?,
                )?;
            }
            if r.form.ends_with("/A") {
                let candidates = r
                    .registration
                    .get("original_candidates")
                    .and_then(Value::as_array)
                    .ok_or("missing originals")?;
                let [p] = candidates.as_slice() else {
                    return Err("ambiguous original".into());
                };
                let when = |v: &Value| -> Result<time::OffsetDateTime> {
                    Ok(time::OffsetDateTime::parse(
                        v.get("accepted_utc")
                            .and_then(Value::as_str)
                            .ok_or("invalid time")?,
                        &time::format_description::well_known::Rfc3339,
                    )?)
                };
                if when(p)? >= when(&r.registration)? {
                    return Err("original must precede amendment".into());
                }
                parents.insert(key);
            }
        }
        if r.non_reliance_notices.is_empty() != r.screen_holds.is_empty() {
            return Err("notice hold mismatch".into());
        }
        for n in &r.non_reliance_notices {
            let a = n
                .get("accession")
                .and_then(Value::as_str)
                .ok_or("missing accession")?;
            notices.insert(a);
        }
        if r.status == "resolved"
            && (!r.holds.is_empty() || !r.remaining_issues.is_empty() || !r.screen_holds.is_empty())
        {
            return Err("unresolved issue passed".into());
        }
        if matches!(r.status.as_str(), "review" | "joint_review") {
            open.insert(key.clone(), r);
        }
        if r.status != "resolved" || r.action != "ready_for_screen" {
            blocked.insert(r.cik.as_str());
            if !r.equity_symbols.is_empty() {
                return Err("blocked equity symbols".into());
            }
        }
        for symbol in &r.equity_symbols {
            if r.form != "10-K" {
                return Err("unexpected symbol source".into());
            }
            eligible
                .entry(symbol.as_str())
                .or_default()
                .insert(r.cik.as_str());
        }
    }
    if notices.len() != 30 || parents.len() != 154 {
        return Err("unexpected notice or parent coverage".into());
    }
    for record in
        csv::Reader::from_path(docs.join("annual-recheck-open.csv"))?.deserialize::<Open>()
    {
        let item = record?;
        let r = open
            .remove(&(item.cik, item.accession))
            .ok_or("unexpected open row")?;
        if item.action != r.action
            || item.remaining_issues != r.remaining_issues.join(" | ")
            || item.holds
                != r.holds
                    .iter()
                    .chain(&r.screen_holds)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(" | ")
        {
            return Err("open evidence differs".into());
        }
    }
    if !open.is_empty() {
        return Err("incomplete open export".into());
    }
    verify_watchlist(
        &docs.join("annual-recheck-watchlist.csv"),
        &eligible,
        &blocked,
        448,
    )
}

#[test]
fn full_casework_preserves_every_prior_hold_and_proof() -> Result<()> {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    let prior = ledger(&docs.join("annual-recheck.jsonl"))?;
    let decisions = ledger(&docs.join("annual-decisions.jsonl"))?;
    let mut cases = BTreeMap::new();
    for l in BufReader::new(fs::File::open(docs.join("annual-casework.jsonl"))?).lines() {
        let v: Value = serde_json::from_str(&l?)?;
        let key = (
            v.get("cik")
                .and_then(Value::as_str)
                .ok_or("missing cik")?
                .to_owned(),
            v.get("accession")
                .and_then(Value::as_str)
                .ok_or("missing accession")?
                .to_owned(),
        );
        if cases.insert(key, v).is_some() {
            return Err("duplicate casework".into());
        }
    }
    if cases.len() != 419 || !prior.keys().eq(decisions.keys()) {
        return Err("missing cases".into());
    }
    let mut blocked = BTreeSet::new();
    let mut eligible = BTreeMap::<_, BTreeSet<_>>::new();
    let mut unresolved = BTreeSet::new();
    let mut balances = 0usize;
    for (key, row) in &decisions {
        let before = prior.get(key).ok_or("missing previous decision")?;
        if before.raw_hash != row.raw_hash
            || row.non_reliance_notices != before.non_reliance_notices
        {
            return Err("source evidence lost".into());
        }
        if matches!(before.status.as_str(), "review" | "joint_review") {
            let v = cases.remove(key).ok_or("missing case evidence")?;
            if v.get("action") != Some(&json!(row.action))
                || v.get("status") != Some(&json!(row.status))
                || v.get("raw_hash") != Some(&json!(row.raw_hash))
                || v.get("before") != Some(&json!(before.action))
            {
                return Err("case outcome differs".into());
            }
            if let Some(n) = v.get("printed_balance") {
                balances = balances.saturating_add(1);
                if let Some(equal) = n.get("equal").and_then(Value::as_bool)
                    && (equal != (n.get("assets") == n.get("financing"))
                        || row.status == "resolved")
                {
                    return Err("invalid printed balance use".into());
                }
            }
            if !row.non_reliance_notices.is_empty()
                && (row.status == "resolved"
                    || row.screen_holds.is_empty()
                    || v.get("post_notice_reports").is_none())
            {
                return Err("non-reliance lost".into());
            }
            if before.action == "reconcile_amendment"
                && (row.status == "resolved"
                    || v.pointer("/amendment/archive_link") != Some(&json!(true))
                    || v.get("gaap_comparison").is_none())
            {
                return Err("missing parent or ignored conflict".into());
            }
        } else if row.status != before.status {
            return Err("prior classification changed".into());
        }
        if matches!(row.status.as_str(), "review" | "joint_review") {
            unresolved.insert(key);
        }
        if row.status == "resolved"
            && (!row.holds.is_empty()
                || !row.remaining_issues.is_empty()
                || !row.screen_holds.is_empty())
        {
            return Err("released open hold".into());
        }
        if row.status != "resolved" || row.action != "ready_for_screen" {
            blocked.insert(row.cik.as_str());
            if !row.equity_symbols.is_empty() {
                return Err("invalid candidate".into());
            }
        }
        for sym in &row.equity_symbols {
            if row.form != "10-K" {
                return Err("invalid watchlist source".into());
            }
            eligible
                .entry(sym.as_str())
                .or_default()
                .insert(row.cik.as_str());
        }
    }
    if !cases.is_empty() || unresolved.len() != 327 || balances != 39 {
        return Err("changed hold or statement coverage".into());
    }
    for record in csv::Reader::from_path(docs.join("annual-holds.csv"))?.deserialize::<Open>() {
        let r = record?;
        let key = (r.cik, r.accession);
        let row = decisions.get(&key).ok_or("missing case")?;
        if !unresolved.remove(&key)
            || row.action != r.action
            || r.remaining_issues != row.remaining_issues.join(" | ")
            || r.holds
                != row
                    .holds
                    .iter()
                    .chain(&row.screen_holds)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(" | ")
        {
            return Err("inconsistent hold".into());
        }
    }
    if !unresolved.is_empty() {
        return Err("missing blocked filings".into());
    }
    verify_watchlist(
        &docs.join("annual-candidates.csv"),
        &eligible,
        &blocked,
        496,
    )
}

#[test]
fn reviewed_exports_match_the_paired_documents() -> Result<()> {
    #[derive(Deserialize)]
    struct Outcome {
        cik: String,
        accession: String,
        action: String,
        previous: String,
        primary_url: String,
        finding: String,
        next_evidence: String,
    }
    #[derive(Deserialize)]
    struct Scope {
        cik: String,
        accession: String,
        topic: String,
        line_sha256: String,
        source_text: String,
        primary_url: String,
        original_url: String,
        amounts_compared: usize,
        gaap_differences: Option<usize>,
        percentage_lines_changed: usize,
    }
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    let mut cases = BTreeMap::new();
    for l in BufReader::new(fs::File::open(docs.join("annual-casework.jsonl"))?).lines() {
        let v: Value = serde_json::from_str(&l?)?;
        let key = (
            v.get("cik")
                .and_then(Value::as_str)
                .ok_or("no issuer")?
                .to_owned(),
            v.get("accession")
                .and_then(Value::as_str)
                .ok_or("no filing")?
                .to_owned(),
        );
        if cases.insert(key, v).is_some() {
            return Err("duplicate case".into());
        }
    }
    let mut scopes = BTreeMap::new();
    for record in
        csv::Reader::from_path(docs.join("annual-amendment-scope.csv"))?.deserialize::<Scope>()
    {
        let s = record?;
        let key = (s.cik.clone(), s.accession.clone());
        if screener::model::sha256(s.source_text.as_bytes()) != s.line_sha256
            || scopes.insert(key, s).is_some()
        {
            return Err("invalid scope evidence".into());
        }
    }
    if cases.len() != 419 || scopes.len() != 127 {
        return Err("missing review rows".into());
    }
    let mut changes = 0usize;
    let mut prose = 0usize;
    for record in csv::Reader::from_path(docs.join("annual-outcomes.csv"))?.deserialize::<Outcome>()
    {
        let r = record?;
        let key = (r.cik, r.accession);
        let v = cases.remove(&key).ok_or("unexpected outcome")?;
        if v.get("action") != Some(&json!(r.action))
            || v.get("before") != Some(&json!(r.previous))
            || v.get("primary_url") != Some(&json!(r.primary_url))
            || r.finding.is_empty()
            || r.next_evidence.is_empty()
        {
            return Err("unmatched outcome".into());
        }
        if let Some(amendment) = v.get("amendment") {
            let pc = v
                .get("percentage_changes")
                .and_then(Value::as_array)
                .ok_or("unchecked percentages")?;
            let g = v.get("gaap_comparison").ok_or("missing comparison")?;
            let differences = g
                .get("different")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            changes = changes.checked_add(differences).ok_or("too many changes")?;
            prose = prose.checked_add(pc.len()).ok_or("too many changes")?;
            if r.action == "reconcile_amendment" {
                let s = scopes.remove(&key).ok_or("missing scope")?;
                let matches =
                    usize::try_from(g.get("equal").and_then(Value::as_u64).unwrap_or_default())?;
                let compared = matches.checked_add(differences).ok_or("invalid count")?;
                if !r.finding.contains(&s.topic)
                    || r.primary_url != s.primary_url
                    || amendment.pointer("/original/url") != Some(&json!(s.original_url))
                    || s.amounts_compared != compared
                    || s.gaap_differences != (compared > 0).then_some(differences)
                    || s.percentage_lines_changed != pc.len()
                {
                    return Err("inconsistent amendment scope".into());
                }
            }
        }
    }
    if !cases.is_empty() || !scopes.is_empty() || changes != 334 || prose != 1 {
        return Err("changed amendment coverage".into());
    }
    Ok(())
}
