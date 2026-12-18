//! Operator summary derived from the same checks that gate the run.
//! Never infer agreement from an absent comparison or round a conflict away.
use super::*;
use rust_decimal::Decimal;

pub(super) type Reviews = BTreeMap<String, Findings>;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Matched,
    Conflict,
    Unavailable,
}

#[derive(Default, Serialize)]
struct Counts {
    matched: usize,
    conflict: usize,
    unavailable: usize,
}

impl Counts {
    fn count(&mut self, outcome: &Outcome) {
        let n = match outcome {
            Outcome::Matched => &mut self.matched,
            Outcome::Conflict => &mut self.conflict,
            Outcome::Unavailable => &mut self.unavailable,
        };
        *n = n.saturating_add(1);
    }
    fn display(&self) -> String {
        if self.matched == 0 && self.conflict == 0 && self.unavailable == 0 {
            return "—".into();
        }
        format!(
            "{} / {} / {}",
            self.matched, self.conflict, self.unavailable
        )
    }
}

#[derive(Deserialize)]
struct Checks {
    snapshot_checks: SnapshotChecks,
    public: Option<Public>,
    market_receipt_checks: Option<Vec<Market>>,
    filings: FilingChecks,
}
#[derive(Deserialize)]
struct FilingChecks {
    coverage: filings::Coverage,
    blockers: BTreeSet<String>,
}
#[derive(Deserialize)]
struct Market {
    provider: String,
    raw_usd_close: Option<Decimal>,
    snapshot_close_comparison: Outcome,
    nasdaq_display_comparison: Option<Outcome>,
}
#[derive(Deserialize)]
struct Public {
    nasdaq_close_last: Option<Decimal>,
    nasdaq_annuals: Vec<Ratios>,
}
#[derive(Deserialize)]
struct Ratios {
    period_end: String,
    ratios: BTreeMap<String, Option<Decimal>>,
}
#[derive(Deserialize)]
struct SnapshotChecks {
    #[serde(default)]
    split_audit: serde_json::Value,
    annuals: Vec<Year>,
    exact_usd_close: Option<Decimal>,
    nasdaq_display_comparison: Option<Outcome>,
}
#[derive(Deserialize)]
struct Year {
    accession: Option<String>,
    period_end: String,
    fields: BTreeMap<String, Field>,
    provider_arithmetic: Option<BTreeMap<String, Outcome>>,
    nasdaq_ratio_checks: BTreeMap<String, Outcome>,
    #[serde(default)]
    nasdaq_scope_checks: Vec<ScopeCheck>,
    ratios: BTreeMap<String, Option<Decimal>>,
}
#[derive(Deserialize, Serialize)]
struct ScopeCheck {
    comparison: String,
    concept: String,
    amount_usd: Decimal,
    context: String,
}
#[derive(Deserialize)]
struct Field {
    bridge: Option<Bridge>,
    status: Outcome,
    provider_vs_sec: Option<Outcome>,
    provider: Option<Decimal>,
    sec: Option<Decimal>,
    inline: Option<(Decimal, String)>,
    standalone: Option<(Decimal, String)>,
}

#[derive(Deserialize, Serialize)]
struct Bridge {
    method: String,
    provider_minus_sec: Decimal,
    scope_adjustment: Decimal,
    residual: Decimal,
    arithmetic: String,
    unit: String,
    filing_components: serde_json::Value,
    provider_inputs: serde_json::Value,
}

#[derive(Serialize)]
struct Reconciliation {
    period_end: String,
    accession: Option<String>,
    field: String,
    provider: Option<Decimal>,
    sec: Option<Decimal>,
    bridge: Bridge,
}

#[derive(Default, Serialize)]
pub(super) struct Findings {
    #[serde(skip)]
    pub(super) hash: String,
    split_review: Option<String>,
    filing_alerts: Vec<String>,
    filings: filings::Coverage,
    annual_fields: Counts,
    provider_vs_sec: Counts,
    provider_arithmetic: Counts,
    nasdaq_ratios: Counts,
    disagreements: Vec<String>,
    reconciliations: Vec<Reconciliation>,
    nasdaq_scope_checks: BTreeMap<String, Vec<ScopeCheck>>,
    follow_up: Vec<String>,
}

fn display(n: Option<Decimal>) -> String {
    n.map_or_else(|| "unavailable".into(), |v| v.to_string())
}

fn split_summary(audit: &serde_json::Value) -> Option<String> {
    if audit.get("verified")?.as_bool()? {
        let n = audit.get("session_count")?.as_u64()?;
        let events = audit.get("events")?.as_array()?.len();
        let noun = if events == 1 { "event" } else { "events" };
        Some(format!(
            "The feeds agreed across {n} sessions with {events} recorded split {noun}. See the audit for dates and SEC ratio evidence."
        ))
    } else {
        let reason = audit
            .get("error")
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                audit
                    .pointer("/coverage/limitation")
                    .and_then(serde_json::Value::as_str)
            })
            .unwrap_or("SEC conversion ratio or coverage check failed");
        Some(format!("Withheld. {reason}"))
    }
}

pub(super) fn summarize(
    bytes: &[u8],
    hash: &str,
    years: usize,
    minimum: usize,
) -> Result<Findings> {
    let Checks {
        snapshot_checks: checks,
        public,
        market_receipt_checks,
        filings,
    } = serde_json::from_slice(bytes)?;
    let mut result = Findings {
        hash: hash.into(),
        filings: filings.coverage,
        split_review: split_summary(&checks.split_audit),
        ..Findings::default()
    };
    for alert in filings.blockers {
        if alert.contains("non-reliance") || alert.contains("material event") {
            result.filing_alerts.push(alert);
        } else if alert == "no indexed 10-K available" {
            result
                .follow_up
                .push("Obtain the indexed 10-K and its amendments from EDGAR.".into());
        }
    }
    let snapshot = display(checks.exact_usd_close);
    let nasdaq = display(public.as_ref().and_then(|p| p.nasdaq_close_last));
    if matches!(checks.nasdaq_display_comparison, Some(Outcome::Conflict)) {
        result.disagreements.push(format!(
            "Close • snapshot {snapshot}, Nasdaq display {nasdaq}"
        ));
    }
    for row in market_receipt_checks.into_iter().flatten() {
        if matches!(row.snapshot_close_comparison, Outcome::Conflict)
            || matches!(row.nasdaq_display_comparison, Some(Outcome::Conflict))
        {
            result.disagreements.push(format!(
                "Close • {} {}, snapshot {snapshot}, Nasdaq display {nasdaq}",
                row.provider,
                display(row.raw_usd_close)
            ));
        }
    }
    if !result.disagreements.is_empty() {
        result
            .follow_up
            .push("Check the session, adjustment basis and precision before using a price.".into());
    }
    if checks.exact_usd_close.is_none() {
        result
            .follow_up
            .push("Obtain an exact-session raw USD close.".into());
    }
    if years < minimum {
        result.follow_up.push(format!(
            "Recover at least {} more annual periods to reach the {minimum}-year minimum.",
            minimum.saturating_sub(years)
        ));
    }
    for year in checks.annuals {
        let end = year.period_end;
        if !year.nasdaq_scope_checks.is_empty() {
            result
                .nasdaq_scope_checks
                .insert(end.clone(), year.nasdaq_scope_checks);
        }
        for (name, field) in year.fields {
            result.annual_fields.count(&field.status);
            if let Some(outcome) = &field.provider_vs_sec {
                result.provider_vs_sec.count(outcome);
                if let (Outcome::Conflict, Some(bridge)) = (outcome, field.bridge) {
                    result.reconciliations.push(Reconciliation {
                        period_end: end.clone(),
                        accession: year.accession.clone(),
                        field: name.clone(),
                        provider: field.provider,
                        sec: field.sec,
                        bridge,
                    });
                }
            }
            if matches!(field.status, Outcome::Conflict)
                || matches!(field.provider_vs_sec, Some(Outcome::Conflict))
            {
                result.disagreements.push(format!(
                    "{end} {name} • provider {}, SEC {}, filing {}",
                    display(field.provider),
                    display(field.sec),
                    display(field.inline.or(field.standalone).map(|v| v.0))
                ));
            }
        }
        for (name, status) in year.provider_arithmetic.into_iter().flatten() {
            result.provider_arithmetic.count(&status);
            if matches!(status, Outcome::Conflict) {
                result
                    .disagreements
                    .push(format!("{end} {name} • provider arithmetic failed"));
            }
        }
        let published = public
            .as_ref()
            .and_then(|p| p.nasdaq_annuals.iter().find(|y| y.period_end == end));
        for (name, status) in year.nasdaq_ratio_checks {
            result.nasdaq_ratios.count(&status);
            if matches!(status, Outcome::Conflict) {
                let left = year.ratios.get(&name).copied().flatten();
                let right = published.and_then(|y| y.ratios.get(&name).copied().flatten());
                result.disagreements.push(format!(
                    "{end} {name} • snapshot {}, Nasdaq {}",
                    display(left),
                    display(right)
                ));
            }
        }
    }
    if result.provider_vs_sec.conflict > 0 {
        result.follow_up.push("Reconcile the provider and SEC amounts against the filing. Check the concepts and any debt or lease components before using the figures.".into());
    }
    if result.nasdaq_ratios.conflict > 0 {
        result.follow_up.push(
            "Reconcile ratio inputs against the same fiscal period and accounting definitions."
                .into(),
        );
    }
    if public.is_none() {
        result.follow_up.push(
            "Public comparisons were skipped. Use a live watchlist for Nasdaq and macro checks."
                .into(),
        );
    }
    Ok(result)
}

pub(super) fn render(md: &mut String, reviews: &Reviews) {
    md.push_str("\n## Evidence review\n\n");
    for (ticker, r) in reviews {
        for alert in &r.filing_alerts {
            md.push_str(&format!("- **{ticker}** {alert}\n"));
        }
    }
    md.push_str("\n### Filing coverage\n\nCounts show parsed / indexed documents including amendments. The 8-K window covers the trailing year. Flagged documents parsed but need review. An incomplete index may omit filings. See the [filing index](filings/index.json) for individual findings.\n\n| Security | 10-K | 8-K | Missing | Parse errors | Flagged | Index history |\n|---|---:|---:|---:|---:|---:|---|\n");
    for (ticker, r) in reviews {
        let a = &r.filings.annual;
        let c = &r.filings.current;
        md.push_str(&format!(
            "| {ticker} | {} / {} | {} / {} | {} | {} | {} | {} |\n",
            a.parsed,
            a.indexed,
            c.parsed,
            c.indexed,
            a.missing.saturating_add(c.missing),
            a.failed.saturating_add(c.failed),
            a.flagged.saturating_add(c.flagged),
            if r.filings.index_complete {
                "complete"
            } else {
                "incomplete"
            }
        ));
    }
    if reviews.values().any(|r| r.split_review.is_some()) {
        md.push_str("\n### Split history\n\n");
        for (ticker, r) in reviews {
            if let Some(text) = &r.split_review {
                md.push_str(&format!("- **{ticker}** {text}\n"));
            }
        }
    }
    md.push_str("\n### Financial comparisons\n");
    md.push_str("\nEach cell shows **matched / conflicting / unavailable**. A dash means no checks ran in that group. Annual fields compare SEC mappings with filing text on SEC-based snapshots, or provider values with SEC mappings on feed-based snapshots. The provider vs SEC column counts only periods with a provider row. Arithmetic checks a provider against itself.\n\n| Security | Annual fields | Provider vs SEC | Provider arithmetic | Nasdaq ratios |\n|---|---:|---:|---:|---:|\n");
    for (ticker, r) in reviews {
        md.push_str(&format!(
            "| {ticker} | {} | {} | {} | {} |\n",
            r.annual_fields.display(),
            r.provider_vs_sec.display(),
            r.provider_arithmetic.display(),
            r.nasdaq_ratios.display()
        ));
    }
    if reviews.values().any(|r| !r.reconciliations.is_empty()) {
        md.push_str("\n### Provider differences with filing evidence (USD)\n\nResidual equals provider minus SEC minus the indicated adjustment. A zero residual explains the arithmetic only. All raw conflicts remain open. See summary.json for filing contexts and component amounts.\n\n| Security | Period | Field | Provider − SEC | Adjustment | Amount | Residual |\n|---|---|---|---:|---|---:|---:|\n");
        for (ticker, review) in reviews {
            for row in &review.reconciliations {
                let b = &row.bridge;
                md.push_str(&format!(
                    "| {ticker} | {} | {} | {} | {} | {} | {} |\n",
                    row.period_end,
                    row.field,
                    b.provider_minus_sec,
                    b.method.replace('_', " "),
                    b.scope_adjustment,
                    b.residual
                ));
            }
        }
    }
    if reviews.values().any(|r| !r.nasdaq_scope_checks.is_empty()) {
        md.push_str("\n### Nasdaq scope checks\n\nThe displayed amounts are proportional to these alternative filing inputs. Nasdaq supplies no display scale. These checks leave all original differences open.\n\n");
        for (ticker, review) in reviews {
            for (end, checks) in &review.nasdaq_scope_checks {
                for check in checks {
                    md.push_str(&format!(
                        "- {ticker} {end} • {} ({} USD, {}).\n",
                        check.comparison, check.amount_usd, check.concept
                    ));
                }
            }
        }
    }
    md.push_str("\n### Selected differences and next steps\n\nPrices retain source precision. Nasdaq’s adjustment basis is unverified. Ratios are fractions. See [summary.json](summary.json) for all selected comparisons and each ticker link for the complete audit.\n");
    for (ticker, r) in reviews {
        if r.disagreements.is_empty() && r.follow_up.is_empty() {
            continue;
        }
        md.push_str(&format!("\n**[{ticker}](checks/{}.json)**\n\n", r.hash));
        for note in r.disagreements.iter().take(3).chain(&r.follow_up) {
            md.push_str(&format!("- {note}\n"));
        }
        if r.disagreements.len() > 3 {
            md.push_str(&format!(
                "- {} more differences in the summary.\n",
                r.disagreements.len().saturating_sub(3)
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_missing_ratios_from_conflicts_and_keeps_subcent_quotes() -> Result<()> {
        let report = json!({
            "filings":{"coverage":filings::Coverage::default(),"blockers":["notice non-reliance notice requires reconciliation"]},
            "snapshot_checks":{
                "exact_usd_close":"327.68", "nasdaq_display_comparison":"matched",
                "annuals":[{"period_end":"2025-12-31","fields":{"netIncome":{"status":"unavailable","provider_vs_sec":"conflict","provider":"42","sec":"43"}},
                    "provider_arithmetic":{"balance_sheet":"matched"},
                    "nasdaq_ratio_checks":{"current_ratio":"unavailable","net_margin":"conflict"},
                    "ratios":{"net_margin":"0.20"}}]
            },
            "public":{"nasdaq_close_last":"327.68","nasdaq_annuals":[{"period_end":"2025-12-31","ratios":{"net_margin":"0.33"}}]},
            "market_receipt_checks":[
                {"provider":"one","raw_usd_close":"327.68","snapshot_close_comparison":"matched","nasdaq_display_comparison":"matched"},
                {"provider":"two","raw_usd_close":"327.67999","snapshot_close_comparison":"conflict","nasdaq_display_comparison":"conflict"}
            ]
        });
        let summary = summarize(&serde_json::to_vec(&report)?, "example", 5, 7)?;
        assert_eq!(summary.nasdaq_ratios.display(), "0 / 1 / 1");
        assert_eq!(summary.annual_fields.display(), "0 / 0 / 1");
        assert_eq!(summary.provider_arithmetic.display(), "1 / 0 / 0");
        assert_eq!(summary.provider_vs_sec.display(), "0 / 1 / 0");
        assert_eq!(summary.disagreements.len(), 3);
        assert!(
            summary
                .disagreements
                .iter()
                .any(|d| d.contains("two 327.67999"))
        );
        assert!(
            summary
                .disagreements
                .iter()
                .any(|d| d.contains("net_margin") && d.contains("0.33"))
        );
        let mut md = String::new();
        render(&mut md, &BTreeMap::from([("TEST".into(), summary)]));
        assert!(md.contains("non-reliance") && md.contains("2 more annual periods"));
        assert!(!md.contains("one 327.68"));
        Ok(())
    }
}
