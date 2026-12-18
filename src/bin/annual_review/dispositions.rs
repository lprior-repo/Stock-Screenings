//! Reconcile the frozen evidence tables without changing the production
//! watchlist. The permitted use is narrow and never applies to the issuer
//! as a whole. Original financials and amended disclosures stay separate.
use super::{BTreeMap, BTreeSet, File, Path, Result, related::strval};
use screener::model::sha256;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};

type Key = (String, String);
fn ledger(path: &Path) -> Result<BTreeMap<Key, Value>> {
    let mut rows = BTreeMap::new();
    for line in BufReader::new(File::open(path)?).lines() {
        let row: Value = serde_json::from_str(&line?)?;
        let k = (
            strval(&row, "cik")?.to_owned(),
            strval(&row, "accession")?.to_owned(),
        );
        if rows.insert(k, row).is_some() {
            return Err("duplicate ledger entry".into());
        }
    }
    Ok(rows)
}

#[derive(Deserialize)]
struct History {
    cik: String,
    accession: String,
    filed: String,
    form: String,
    period: String,
    original: String,
    notices: String,
    other_amendments: String,
}

#[derive(Deserialize)]
struct Evidence {
    cik: String,
    accession: String,
    #[serde(default)]
    original: String,
    #[serde(default)]
    period: String,
    #[serde(default)]
    original_sha256: String,
    #[serde(default)]
    cover: String,
    #[serde(default)]
    proof: String,
    #[serde(default)]
    components: String,
    #[serde(default)]
    quarter_form: String,
    #[serde(default)]
    quarter_filed: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    issuer_heading: String,
    #[serde(default)]
    route: String,
    #[serde(default)]
    operating_accession: String,
    #[serde(default)]
    source_text: String,
    #[serde(default)]
    line_sha256: String,
    #[serde(default)]
    raw_hash: String,
    #[serde(default)]
    annual_currency: String,
    #[serde(default)]
    annual_total_assets: String,
    #[serde(default)]
    comparative_usd: String,
    #[serde(default)]
    assets_usd: String,
    #[serde(default)]
    financing_usd: String,
    #[serde(default)]
    quarter_accession: String,
    #[serde(default)]
    comparison: String,
}

fn tables(dir: &Path, name: &str) -> Result<BTreeMap<Key, Vec<Evidence>>> {
    let mut index = BTreeMap::<Key, Vec<Evidence>>::new();
    for record in csv::Reader::from_path(dir.join(name))?.deserialize::<Evidence>() {
        let r = record?;
        index
            .entry((r.cik.clone(), r.accession.clone()))
            .or_default()
            .push(r);
    }
    Ok(index)
}

#[derive(Deserialize)]
struct Repeat {
    cik: String,
    accession: String,
    original: String,
    period: String,
    assets_usd: String,
    comparison: String,
    form: String,
    filed: String,
    facts_form: String,
    facts_filed: String,
    reported_usd: String,
}
fn later_assets(dir: &Path) -> Result<BTreeMap<Key, Vec<Repeat>>> {
    let mut index = BTreeMap::<Key, Vec<Repeat>>::new();
    for v in csv::Reader::from_path(dir.join("annual-repeated-assets.csv"))?.deserialize::<Repeat>()
    {
        let r = v?;
        index
            .entry((r.cik.clone(), r.accession.clone()))
            .or_default()
            .push(r);
    }
    Ok(index)
}

fn review_later(
    rows: &[Repeat],
    trace: &Value,
    pair: Option<&Evidence>,
) -> Result<Option<Outcome>> {
    use rust_decimal::Decimal;
    for r in rows {
        if r.filed.as_str() > "2026-08-04"
            || r.facts_filed.as_str() > "2026-08-04"
            || trace
                .pointer("/original_balance/accession")
                .and_then(Value::as_str)
                != Some(&r.original)
            || strval(trace, "period")? != r.period
            || trace
                .pointer("/original_balance/check/matched_usd/Assets")
                .and_then(Value::as_str)
                != Some(&r.assets_usd)
        {
            return Err("comparative identity mismatch".into());
        }
        // Use the actual cover only for the reviewed quarterly amendments.
        // The amount must still agree with every other observation.
        let confirmed = pair.is_some_and(|p| {
            p.comparison == r.comparison
                && p.quarter_form == r.form
                && r.form == "10-Q/A"
                && r.facts_form == "10-Q"
                && p.quarter_filed == r.filed
                && p.cover.contains("FORM 10-Q")
                && p.cover.contains("Amendment No. 1")
        });
        if (r.form != r.facts_form && !confirmed) || r.filed != r.facts_filed {
            return Ok(Some((
                HOLD,
                "Companyfacts and Submissions disagree on comparative filing metadata",
            )));
        }
        if r.reported_usd.contains('|')
            || Decimal::from_str_exact(&r.assets_usd)? != Decimal::from_str_exact(&r.reported_usd)?
        {
            return Ok(Some((
                HOLD,
                "Another filing changes the same period's total assets. Check accounting basis and corrections",
            )));
        }
    }
    Ok(None)
}

struct Context<'a> {
    history: &'a History,
    decision: &'a Value,
    case: &'a Value,
    trace: &'a Value,
    route: Option<&'a Evidence>,
    addition: Option<&'a Evidence>,
    printed: &'a [Evidence],
    entity: &'a [Evidence],
    later: &'a [Repeat],
    all: &'a BTreeMap<Key, Value>,
}
type Outcome = (&'static str, &'static str);
const HOLD: &str = "hold";
const LIMITED: &str = "limited";
const EXCLUDE: &str = "exclude";

fn decide(c: &Context<'_>) -> Result<Outcome> {
    let h = c.history;
    let action = strval(c.decision, "action")?;
    let notices = c
        .decision
        .get("non_reliance_notices")
        .and_then(Value::as_array)
        .ok_or("missing notice check")?;
    let mut current = BTreeSet::new();
    for n in notices {
        if strval(n, "filed")? <= "2026-08-04" {
            current.insert(strval(n, "accession")?);
        }
    }
    if current != h.notices.split_whitespace().collect() {
        return Err("notice list differs".into());
    }
    if !current.is_empty() {
        return Ok((HOLD, "Item 4.02 period and remediation review required"));
    }
    if !notices.is_empty() {
        return Ok((
            "date_quarantine",
            "Only later notices in snapshot. Rebuild historical inputs before use",
        ));
    }
    if let Some(v) = review_later(c.later, c.trace, c.addition)? {
        return Ok(v);
    }
    let repeated = c
        .later
        .iter()
        .any(|r| r.form == "10-Q" && r.filed > h.filed);
    if let Some(r) = c.route {
        if r.raw_hash != strval(c.decision, "raw_hash")?
            || r.source_text.is_empty()
            || sha256(r.source_text.as_bytes()) != r.line_sha256
        {
            return Err("incorrect route citation".into());
        }
        return match r.route.as_str() {
            "servicing_report" => {
                let peer = c
                    .all
                    .get(&(h.cik.clone(), r.operating_accession.clone()))
                    .ok_or("no operating filing")?;
                if r.operating_accession == h.accession
                    || strval(peer, "form")? != "10-K"
                    || strval(peer, "report_period")? != h.period
                    || peer.pointer("/quarterly/verified") != Some(&json!(true))
                    || peer.pointer("/evidence/checks/attributed") != Some(&json!(true))
                    || c.case.pointer("/issuer_evidence/finding")
                        != Some(&json!("separate_asset_backed_cofiler"))
                {
                    return Err("unverified operating peer".into());
                }
                Ok((
                    EXCLUDE,
                    "Servicing filing. Refer to the separate operating report under its own restrictions",
                ))
            }
            "instruction_j"
                if r.source_text.contains("General Instruction J")
                    && c.decision.pointer("/registration/snapshot_sic") == Some(&json!("6189")) =>
            {
                Ok((EXCLUDE, "Instruction J asset-backed report"))
            }
            "fund_series" if r.source_text.contains("A Series of") => {
                Ok((EXCLUDE, "Series filing cannot supply trust-wide amounts"))
            }
            "voting_trust" if r.source_text.contains("Voting Trust") => Ok((
                EXCLUDE,
                "Voting trust interests require a separate analysis",
            )),
            "reduced_disclosures" => Ok((
                HOLD,
                "Reduced disclosure co-filer. No standalone balances confirmed",
            )),
            "trust_interest" | "combined_business" => Ok((
                HOLD,
                "Combined report. No separate entity amounts confirmed",
            )),
            _ => Err("unsupported filing route".into()),
        };
    }
    if let Some(p) = c.addition {
        if !p.proof.is_empty() {
            let sum = p
                .components
                .split_whitespace()
                .map(str::parse::<i64>)
                .collect::<std::result::Result<Vec<_>, _>>()?
                .into_iter()
                .try_fold(0_i64, i64::checked_add)
                .ok_or("component overflow")?;
            if h.form != "10-K"
                || h.period != p.period
                || p.original_sha256 != strval(c.trace, "raw_hash")?
                || p.annual_total_assets != sum.to_string()
                || p.components.is_empty()
            {
                return Err("unverified annual sum".into());
            }
            return match p.proof.as_str() {
                "opinion"
                    if sum > 0
                        && p.source_text.contains("We have audited")
                        && p.source_text.contains("present fairly") =>
                {
                    Ok((
                        LIMITED,
                        "Printed annual total only. Auditor opinion and arithmetic checked. No quarterly comparison",
                    ))
                }
                "no_assets" if sum == 0 && p.source_text.contains("no assets") => Ok((
                    LIMITED,
                    "Zero assets supported by narrative and offsetting liabilities and deficit. No ratios",
                )),
                _ => Err("unverified annual evidence".into()),
            };
        }
        let linked = match h.form.as_str() {
            "10-K" => h.accession == p.original && h.original.is_empty(),
            "10-K/A" => {
                h.original == p.original
                    && c.case.pointer("/amendment/archive_link") == Some(&json!(true))
            }
            _ => false,
        };
        if !linked
            || p.original.is_empty()
            || c.trace
                .pointer("/original_balance/accession")
                .and_then(Value::as_str)
                != Some(&p.original)
            || p.period != h.period
            || p.quarter_filed <= h.period
            || p.quarter_filed.as_str() > "2026-08-04"
            || p.comparison.is_empty()
            || p.scope.is_empty()
            || (c
                .trace
                .pointer("/original_balance/raw_hash")
                .and_then(Value::as_str)
                != Some(&p.original_sha256))
        {
            return Err("unlinked original annual statement".into());
        }
        return Ok((
            LIMITED,
            "Only printed total assets of original repeated in quarterly statement. Exclude amendments and unresolved disclosures",
        ));
    }
    let sections = c
        .trace
        .get("sections")
        .and_then(Value::as_array)
        .ok_or("missing section check")?;
    if action == "inspect_primary" {
        let keys = sections
            .iter()
            .map(|s| strval(s, "issue"))
            .collect::<Result<BTreeSet<_>>>()?;
        let warnings = c
            .decision
            .get("remaining_issues")
            .and_then(Value::as_array)
            .ok_or("missing warnings")?;
        if keys.is_empty()
            || keys.len() != warnings.len()
            || warnings
                .iter()
                .any(|v| v.as_str().is_none_or(|w| !keys.contains(w)))
        {
            return Err("unreviewed section warning".into());
        }
        if sections
            .iter()
            .any(|s| s.get("resolved") != Some(&json!(true)))
            && c.printed.is_empty()
        {
            return Ok((
                HOLD,
                "Unresolved primary disclosure or malformed inline document",
            ));
        }
    }
    if !c.printed.is_empty() {
        if h.form != "10-K"
            || c.case.pointer("/printed_balance/equal") != Some(&json!(true))
            || c.printed.iter().any(|p| {
                p.assets_usd.is_empty()
                    || p.assets_usd != p.financing_usd
                    || p.assets_usd
                        != c.printed
                            .first()
                            .map(|v| v.assets_usd.as_str())
                            .unwrap_or_default()
            })
        {
            return Err("inconsistent printed balances".into());
        }
        return Ok((
            LIMITED,
            "Only the named statement and two totals repeated in quarterly comparatives",
        ));
    }
    if !c.entity.is_empty() {
        if h.form != "10-K" {
            return Err("cannot use amended entity statement".into());
        }
        if c.entity.iter().any(|e| e.annual_currency != "USD") {
            return Ok((
                HOLD,
                "Reporting currency changed. Preserve EUR and USD as separate observations",
            ));
        }
        if c.entity.iter().any(|e| {
            e.annual_total_assets.is_empty()
                || e.annual_total_assets != e.comparative_usd
                || e.annual_total_assets
                    != c.entity
                        .first()
                        .map(|v| v.annual_total_assets.as_str())
                        .unwrap_or_default()
        }) {
            return Err("inconsistent entity totals".into());
        }
        return Ok((
            LIMITED,
            "Only total assets for the exact named entity. Do not import joint XBRL",
        ));
    }
    let checks = c.trace.pointer("/original_balance/check");
    let tied = checks.and_then(|v| v.get("assets_tie")) == Some(&json!(true));
    let reliable = tied && checks.and_then(|v| v.get("disputed")) == Some(&json!([]));
    if h.form == "10-K/A" {
        if c.decision.get("filer_count") != Some(&json!(1)) {
            return Ok((HOLD, "Joint amendment requires separate issuer attribution"));
        }
        let comparison = c
            .case
            .get("gaap_comparison")
            .ok_or("missing tag comparison")?;
        let clean = comparison.get("finding")
            == Some(&json!("no_tagged_gaap_amounts_in_amendment_primary"))
            || comparison.get("finding") == Some(&json!("no_inline_document"))
            || (comparison.get("different") == Some(&json!([]))
                && comparison.get("ambiguous") == Some(&json!(0))
                && comparison.get("amendment_only") == Some(&json!(0))
                && comparison
                    .get("equal")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0));
        if tied
            && repeated
            && c.case.pointer("/amendment/original_cover_matches") == Some(&json!(true))
            && comparison
                .get("different")
                .and_then(Value::as_array)
                .is_none_or(|items| {
                    items.iter().all(|v| {
                        matches!(
                            v.get("concept").and_then(Value::as_str),
                            Some("us-gaap:NetIncomeLoss" | "us-gaap:ProfitLoss")
                        )
                    })
                })
            && (!clean || !reliable || c.case.get("percentage_changes") != Some(&json!([])))
        {
            return Ok((
                LIMITED,
                "Only original total assets repeated by later 10-Q. Other amounts and amended disclosures remain blocked",
            ));
        }
        if !clean || c.case.get("percentage_changes") != Some(&json!([])) {
            return Ok((
                HOLD,
                "Changed, ambiguous, additional or unpaired amendment data",
            ));
        }
        if c.case.pointer("/amendment/original_cover_matches") != Some(&json!(true))
            || h.original.is_empty()
            || c.trace
                .pointer("/original_balance/accession")
                .and_then(Value::as_str)
                != Some(&h.original)
            || !reliable
        {
            return Ok((
                HOLD,
                "Incomplete or conflicting evidence for original amounts",
            ));
        }
        return Ok((
            LIMITED,
            "Original period-end USD total assets only. Exclude all amendment values and retain cover conflicts",
        ));
    }
    if action == "inspect_primary"
        && (c.decision.get("holds") == Some(&json!([]))
            || (c.decision.get("holds") == Some(&json!(["missing item boundaries"]))
                && !sections.is_empty()
                && sections
                    .iter()
                    .all(|v| v.get("resolved") == Some(&json!(true)))))
    {
        if c.decision.pointer("/quarterly/verified") == Some(&json!(true))
            && c.decision.pointer("/evidence/checks/attributed") == Some(&json!(true))
        {
            return Ok((
                LIMITED,
                "Use only attributed total assets and cited section evidence",
            ));
        }
        if !reliable && tied && repeated && c.decision.get("filer_count") == Some(&json!(1)) {
            return Ok((
                LIMITED,
                "Total assets repeated by later 10-Q only. Unrelated conflicting facts remain excluded",
            ));
        }
        if reliable && c.decision.get("filer_count") == Some(&json!(1)) {
            return Ok((
                LIMITED,
                "Reviewed section citations and verified period-end total assets only",
            ));
        }
    }
    Ok((HOLD, "Supporting evidence incomplete or inconsistent"))
}

// Keep a period-end observation distinct from an investment-screening decision.
fn asset<'a>(c: &Context<'a>) -> Result<(String, &'a str, &'a str)> {
    use rust_decimal::Decimal;
    let h = c.history;
    let source = if h.original.is_empty() {
        &h.accession
    } else {
        &h.original
    };
    let (amount, scope) = if let Some(p) = c.addition {
        (p.annual_total_assets.as_str(), p.scope.as_str())
    } else if let Some(p) = c.printed.first() {
        (p.assets_usd.as_str(), p.scope.as_str())
    } else if let Some(e) = c.entity.first() {
        (e.annual_total_assets.as_str(), e.issuer_heading.as_str())
    } else if h.form == "10-K"
        && c.decision.pointer("/quarterly/verified") == Some(&json!(true))
        && c.decision.pointer("/evidence/checks/attributed") == Some(&json!(true))
    {
        (
            c.decision
                .pointer("/quarterly/matched_usd/Assets")
                .and_then(Value::as_str)
                .ok_or("missing attributed balance")?,
            "attributed annual statement",
        )
    } else {
        (
            c.trace
                .pointer("/original_balance/check/matched_usd/Assets")
                .and_then(Value::as_str)
                .ok_or("missing original balance")?,
            "original annual statement",
        )
    };
    let n = Decimal::from_str_exact(amount)?;
    if n < Decimal::ZERO
        || (n.is_zero() && !c.addition.is_some_and(|p| p.proof == "no_assets"))
        || scope.is_empty()
    {
        return Err("invalid scoped amount".into());
    }
    Ok((n.normalize().to_string(), source, scope))
}

// Parent equity need not include non-controlling interests or temporary
// equity. Expose a residual, never infer a missing component or its cause.
fn component_gap(trace: &Value) -> Result<String> {
    use rust_decimal::Decimal;
    let Some(values) = trace.pointer("/original_balance/check/matched_usd") else {
        return Ok(String::new());
    };
    let amount = |name: &str| {
        values
            .get(name)
            .and_then(Value::as_str)
            .map(Decimal::from_str_exact)
            .transpose()
    };
    let (Some(assets), Some(liabilities), Some(equity)) = (
        amount("Assets")?,
        amount("Liabilities")?,
        amount("StockholdersEquity")?,
    ) else {
        return Ok(String::new());
    };
    Ok(assets
        .checked_sub(liabilities)
        .and_then(|n| n.checked_sub(equity))
        .ok_or("component residual overflow")?
        .normalize()
        .to_string())
}

pub(super) fn run(dir: &Path, output: &Path) -> Result<()> {
    // Freeze the reviewed data set. A changed source needs a new review.
    for line in include_str!("../../../docs/annual-review-inputs.sha256").lines() {
        let (expected, name) = line.split_once("  ").ok_or("invalid digest index")?;
        let file = File::open(dir.join(name))?;
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        std::io::copy(&mut std::io::BufReader::new(file), &mut hasher)?;
        if format!("{:x}", hasher.finalize()) != expected {
            return Err(format!("changed review input {name}").into());
        }
    }
    let mut decisions = ledger(&dir.join("annual-decisions.jsonl"))?;
    let cases = ledger(&dir.join("annual-casework.jsonl"))?;
    let mut traces = ledger(&dir.join("annual-balance-trace.jsonl"))?;
    let mut routes = tables(dir, "annual-entity-routes.csv")?;
    let mut additions = tables(dir, "annual-statement-pairs.csv")?;
    for (key, rows) in tables(dir, "annual-arithmetic.csv")? {
        if additions.insert(key, rows).is_some() {
            return Err("multiple supplemental reviews".into());
        }
    }
    let mut printed = tables(dir, "annual-comparatives.csv")?;
    let mut later = later_assets(dir)?;
    let mut entity = tables(dir, "annual-entity-assets.csv")?;
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record([
        "cik",
        "accession",
        "form",
        "filed",
        "period",
        "previous",
        "result",
        "permitted_use_or_blocker",
        "original",
        "other_amendments",
        "notices_to_cutoff",
        "comparison_reports",
        "repeat_asset_filings",
        "alternate_operating_report",
        "section_issues_verified",
        "matched_usd_tags",
        "scoped_total_assets_usd",
        "asset_source_accession",
        "statement_scope",
        "original_tag_component_gap_usd",
        "screen_eligible",
        "primary_url",
    ])?;
    let mut seen = BTreeSet::new();
    for record in
        csv::Reader::from_path(dir.join("annual-history-check.csv"))?.deserialize::<History>()
    {
        let h = record?;
        let key = (h.cik.clone(), h.accession.clone());
        let d = decisions.get(&key).ok_or("missing decision")?;
        let t = traces.remove(&key).ok_or("untraced filing")?;
        let case = cases.get(&key).ok_or("missing case")?;
        if strval(d, "raw_hash")? != strval(&t, "raw_hash")?
            || strval(case, "raw_hash")? != strval(d, "raw_hash")?
            || strval(d, "filed")? != h.filed
            || strval(d, "form")? != h.form
            || strval(&t, "period")? != h.period
            || h.filed.as_str() > "2026-08-04"
            || !seen.insert(key.clone())
        {
            return Err("invalid history".into());
        }
        let subsequent = later.remove(&key).unwrap_or_default();
        let r = routes.remove(&key).unwrap_or_default();
        let p = printed.remove(&key).unwrap_or_default();
        let e = entity.remove(&key).unwrap_or_default();
        let a = additions.remove(&key).unwrap_or_default();
        if a.len() > 1
            || r.len() > 1
            || [&p, &e, &a, &r].iter().filter(|v| !v.is_empty()).count() > 1
        {
            return Err("ambiguous evidence".into());
        }
        let context = Context {
            addition: a.first(),
            history: &h,
            decision: d,
            case,
            trace: &t,
            route: r.first(),
            printed: &p,
            entity: &e,
            later: &subsequent,
            all: &decisions,
        };
        let (result, use_for) = decide(&context)?;
        let (amount, source, scope) = if result == LIMITED {
            asset(&context)?
        } else {
            (String::new(), "", "")
        };
        let matches = t
            .pointer("/original_balance/check/matched_usd")
            .and_then(Value::as_object)
            .map_or(0, serde_json::Map::len);
        let sections = t
            .get("sections")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|v| v.get("resolved") == Some(&json!(true)))
            .count();
        let other = p
            .iter()
            .map(|v| v.comparison.as_str())
            .chain(a.iter().map(|v| v.comparison.as_str()))
            .chain(e.iter().map(|v| v.quarter_accession.as_str()))
            .collect::<Vec<_>>()
            .join(" ");
        writer.write_record([
            h.cik.as_str(),
            &h.accession,
            &h.form,
            &h.filed,
            &h.period,
            strval(d, "action")?,
            result,
            use_for,
            &h.original,
            &h.other_amendments,
            &h.notices,
            &other,
            &subsequent
                .iter()
                .map(|r| r.comparison.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            r.first().map_or("", |v| v.operating_accession.as_str()),
            &sections.to_string(),
            &matches.to_string(),
            &amount,
            source,
            scope,
            &if result == LIMITED {
                component_gap(&t)?
            } else {
                String::new()
            },
            "false",
            strval(d, "primary_url")?,
        ])?;
    }
    decisions.retain(|_, d| {
        matches!(
            d.get("status").and_then(Value::as_str),
            Some("review" | "joint_review" | "unverified")
        )
    });
    if !seen.iter().eq(decisions.keys())
        || !additions.is_empty()
        || !routes.is_empty()
        || !printed.is_empty()
        || !entity.is_empty()
        || !traces.is_empty()
        || !later.is_empty()
    {
        return Err("incomplete reconciliation".into());
    }
    use std::io::Write;
    File::create_new(output)?.write_all(&writer.into_inner()?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn frozen_queue_is_complete_and_cannot_promote_an_issuer() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let output = tmp.path().join("report.csv");
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
        run(&dir, &output)?;
        if fs::read(&output)? != fs::read(dir.join("annual-dispositions.csv"))? {
            return Err("published decisions no longer reproduce".into());
        }
        let mut counts = BTreeMap::new();
        let mut assets = BTreeMap::new();
        for row in csv::Reader::from_path(&output)?.deserialize::<BTreeMap<String, String>>() {
            let r = row?;
            let field = |key: &str| r.get(key).map(String::as_str).ok_or("missing field");
            let status = field("result")?;
            let value = field("scoped_total_assets_usd")?;
            let source = field("asset_source_accession")?;
            if field("screen_eligible")? != "false"
                || (status == "limited") == value.is_empty()
                || value.is_empty() != source.is_empty()
                || value.is_empty() != field("statement_scope")?.is_empty()
                || (!field("notices_to_cutoff")?.is_empty() && status != HOLD)
            {
                return Err("invalid scope or release".into());
            }
            if status == LIMITED {
                let key = (field("cik")?.to_owned(), source.to_owned());
                if assets
                    .insert(key, value.to_owned())
                    .is_some_and(|old| old != value)
                {
                    return Err("contradictory original values".into());
                }
            }
            let n = counts.entry(status.to_owned()).or_insert(0_u32);
            *n = n.saturating_add(1);
        }
        if counts
            != BTreeMap::from([
                (LIMITED.to_owned(), 261),
                (HOLD.to_owned(), 31),
                (EXCLUDE.to_owned(), 22),
                ("date_quarantine".to_owned(), 13),
            ])
            || assets.len() != 250
        {
            return Err("coverage changed".into());
        }
        Ok(())
    }

    #[test]
    fn missing_components_are_not_zero() -> Result<()> {
        let t = json!({"original_balance":{"check":{"matched_usd":{
            "Assets":"23.5","Liabilities":"27","StockholdersEquity":"-5.50"
        }}}});
        if component_gap(&t)? != "2" || !component_gap(&json!({}))?.is_empty() {
            return Err("incorrect signed residual".into());
        }
        Ok(())
    }

    #[test]
    fn changed_input_fails_before_output_creation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let output = tmp.path().join("report.csv");
        fs::write(tmp.path().join("annual-casework.jsonl"), b"{}\n")?;
        if !run(tmp.path(), &output).is_err_and(|e| e.to_string().contains("changed review input"))
            || output.exists()
        {
            return Err("unreviewed inputs accepted".into());
        }
        Ok(())
    }

    #[test]
    fn corrected_cover_cannot_override_a_changed_amount() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
        let reports = later_assets(&dir)?;
        let pairs = tables(&dir, "annual-statement-pairs.csv")?;
        let key = ("0001999261".to_string(), "0001999261-26-000013".to_string());
        let pair = pairs
            .get(&key)
            .and_then(|v| v.first())
            .ok_or("missing cover")?;
        let mut rows = reports
            .into_iter()
            .find(|(k, _)| k == &key)
            .ok_or("missing comparative")?
            .1;
        let traces = ledger(&dir.join("annual-balance-trace.jsonl"))?;
        let trace = traces.get(&key).ok_or("missing original")?;
        if review_later(&rows, trace, None)?.is_none()
            || review_later(&rows, trace, Some(pair))?.is_some()
        {
            return Err("bad cover handling".into());
        }
        rows.iter_mut()
            .find(|r| r.comparison == pair.comparison)
            .ok_or("missing amendment")?
            .reported_usd = "164868".to_owned();
        if review_later(&rows, trace, Some(pair))?.is_none() {
            return Err("changed amount accepted".into());
        }
        Ok(())
    }
}
