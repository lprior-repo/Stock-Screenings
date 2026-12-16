//! Additional issuer-specific checks. No generic operating earnings substitutes
//! for regulatory capital, loss reserves, or real estate FFO.
use super::*;
use rust_decimal::Decimal;

pub(super) fn review(
    issuer: &model::Issuer,
    policy: &Policy,
    blockers: &mut BTreeSet<String>,
) -> serde_json::Value {
    let group = policy
        .sector_group(&issuer.id, issuer.industry.as_deref())
        .or_else(|| match issuer.sic_code()? {
            6020..=6036 => Some("bank"),
            6310..=6399 => Some("insurer"),
            6798 => Some("equity_reit"),
            6100..=6299 => Some("classification_required"),
            _ => None,
        })
        .unwrap_or("standard");
    let follow_up = match group {
        "bank" => {
            "Verify CET1, deposit concentration and loss allowances in the regulatory filings. Revenue presentation can differ by interest expense."
        }
        "insurer" => {
            "Review reserve development, reinsurance exposure and statutory capital. Check combined ratios only for applicable underwriting lines."
        }
        "equity_reit" => {
            "Tie FFO to the issuer reconciliation and distinguish property depreciation from general depreciation."
        }
        "classification_required" => {
            blockers.insert("issuer sector classification required".into());
            "Determine the appropriate sector before valuation."
        }
        _ => return json!({"group":group}),
    };
    let mut periods = BTreeMap::new();
    for row in &issuer.annuals {
        let get = |field: &str| row.fields.get(field)?.amount();
        let assets = get("totalAssets").filter(|n| *n > Decimal::ZERO);
        let equity = get("totalEquity");
        let equity_ratio = equity.and_then(|n| n.checked_div(assets?));
        let mut metrics = BTreeMap::from([("equity_to_assets", equity_ratio)]);
        if equity_ratio.is_none() || equity.is_some_and(|n| n <= Decimal::ZERO) {
            blockers.insert(format!(
                "{} {group} book capital requires review",
                row.period_end
            ));
        }
        let mut check =
            |label: &'static str, computed: Option<Decimal>, reported: Option<Decimal>| {
                metrics.insert(label, computed);
                if computed.is_none() || computed != reported {
                    blockers.insert(format!(
                        "{} {label} requires reconciliation",
                        row.period_end
                    ));
                }
            };
        match group {
            "bank" => check(
                "interest_income_less_expense",
                get("interestIncome").and_then(|n| n.checked_sub(get("interestExpense")?)),
                get("netInterestIncome"),
            ),
            "insurer" => check(
                "parent_equity_plus_minority_interest",
                get("totalStockholdersEquity")
                    .and_then(|v| v.checked_add(get("minorityInterest")?)),
                equity,
            ),
            "equity_reit" => check(
                "reconstructed_ffo",
                get("netIncome").and_then(|v| {
                    v.checked_add(get("realEstateDepreciationAndAmortization")?)?
                        .checked_sub(get("gainOnSaleOfRealEstate")?)?
                        .checked_add(get("lossOnSaleOfRealEstate")?)
                }),
                get("fundsFromOperations"),
            ),
            _ => {}
        }
        periods.insert(
            &row.period_end,
            json!({"currency":row.currency,"metrics":metrics}),
        );
    }
    if periods.is_empty() {
        blockers.insert(format!("{group} independent statement history unavailable"));
    }
    json!({"group":group,"follow_up":follow_up,"provider_periods":periods})
}
