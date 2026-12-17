//! Fixed, auditable comparisons of differing scopes. An arithmetic identity
//! never clears the raw comparison or changes a valuation input.
use super::*;
use crate::model::AnnualRecord;

pub(super) fn explain(
    doc: &IxbrlDocument,
    cik: &str,
    end: &str,
    field: &str,
    fact: &SecFactValue,
    row: &AnnualRecord,
) -> Option<Value> {
    let feed = |name: &str| match row.fields.get(name)? {
        crate::model::Observation::Value { amount, provenance } if provenance.unit == "USD" => {
            Some(*amount)
        }
        _ => None,
    };
    if fact.unit != "USD"
        || fact.state != SecFactState::Value
        || row.currency != "USD"
        || row.period_end != end
    {
        return None;
    }
    let base = fact.amount?;
    let delta = feed(field)?.checked_sub(base)?;
    let mut evidence = BTreeMap::new();
    let mut value = |tag: &'static str| {
        let (amount, context) = consolidated(
            doc,
            cik,
            end,
            fact.start_date.as_deref(),
            tag,
            "iso4217:USD",
        )?;
        evidence.insert(tag, json!({"amount":amount,"context":context}));
        Some(amount)
    };
    let (method, adjustment, provider_basis) = match field {
        "totalDebt" if fact.start_date.is_none() && additive_debt(&fact.concepts) => {
            if fact.concepts.iter().any(|tag| tag == "ShortTermBorrowings") {
                let funds =
                    value("FederalFundsPurchasedAndSecuritiesSoldUnderAgreementsToRepurchase")?;
                if funds < Decimal::ZERO {
                    return None;
                }
                ("federal_funds_and_repos", funds, json!({}))
            } else {
                let operating = value("OperatingLeaseLiability")?;
                let finance = value("FinanceLeaseLiability")?;
                let provider_leases = feed("capitalLeaseObligations")?;
                if operating < Decimal::ZERO || finance < Decimal::ZERO || provider_leases != delta
                {
                    return None;
                }
                (
                    "operating_and_finance_leases",
                    operating.checked_add(finance)?,
                    json!({"capitalLeaseObligations":provider_leases}),
                )
            }
        }
        "revenue" if fact.start_date.is_some() => {
            let net = value("InterestIncomeExpenseNet")?;
            let other = value("NoninterestIncome")?;
            if net.checked_add(other)? != base || feed("netInterestIncome")? != net {
                return None;
            }
            let interest = match (value("InterestExpenseOperating"), value("InterestExpense")) {
                (Some(v), None) | (None, Some(v)) => v,
                (Some(a), Some(b)) if a == b => a,
                _ => return None,
            };
            if feed("interestExpense")? != interest
                || feed("interestIncome")?.checked_sub(interest)? != net
            {
                return None;
            }
            let provision = value("ProvisionForLoanLeaseAndOtherLosses")?;
            let expenses = value("NoninterestExpense")?;
            let pretax = value(
                "IncomeLossFromContinuingOperationsBeforeIncomeTaxesExtraordinaryItemsNoncontrollingInterest",
            )?;
            if base.checked_sub(provision)?.checked_sub(expenses)? != pretax {
                return None;
            }
            (
                "bank_interest_gross_up",
                interest,
                json!({
                    "interestExpense":interest,"netInterestIncome":net,
                    "interestIncome":feed("interestIncome")?,
                    "provider_implied_noninterest_income":feed(field)?.checked_sub(feed("interestIncome")?)?,
                    "provider_operating_income":feed("operatingIncome"),
                    "ties_to_sec_pretax":feed("operatingIncome")==Some(pretax)
                }),
            )
        }
        _ => return None,
    };
    let residual = delta.checked_sub(adjustment)?;
    Some(
        json!({"method":method,"unit":"USD","provider_minus_sec":delta,
        "scope_adjustment":adjustment,"residual":residual,
        "arithmetic":if residual==Decimal::ZERO {"exact"}else{"unresolved"},
        "filing_components":evidence,"provider_inputs":provider_basis}),
    )
}

// Nasdaq does not specify its display scale. Require exact proportionality
// across every input, without assuming thousands or converting to dollars.
fn proportional(pairs: &[(Decimal, Decimal)]) -> bool {
    let Some(&(a, b)) = pairs.first() else {
        return false;
    };
    a > Decimal::ZERO
        && b > Decimal::ZERO
        && pairs.len() >= 3
        && pairs.iter().all(|(x, y)| {
            x.checked_mul(b)
                .zip(y.checked_mul(a))
                .is_some_and(|(l, r)| l == r)
        })
}

pub(super) fn display_scopes(
    doc: &IxbrlDocument,
    cik: &str,
    year: &SecAnnualRecord,
    display: &statements::Statement,
) -> Vec<Value> {
    let mut notes = Vec::new();
    let end = year.period_end.as_str();
    if display.period_end != end || year.currency != "USD" {
        return notes;
    }
    let read = |key: &str| {
        let fact = year.fields.get(key)?;
        let (amount, _) = inline(doc, cik, end, key, fact)?;
        (fact.amount == Some(amount)).then_some(amount)
    };
    let d = |key: &str| display.display_values.get(key).copied();
    let check = |rows: &[(&str, Option<Decimal>)]| {
        rows.iter()
            .map(|(k, v)| Some((d(k)?, (*v)?)))
            .collect::<Option<Vec<_>>>()
            .is_some_and(|pairs| proportional(&pairs))
    };
    let annual = |key: &str, tag: &str| {
        let start = year.fields.get(key)?.start_date.as_deref()?;
        consolidated(doc, cik, end, Some(start), tag, "iso4217:USD")
    };
    if let Some((loss, ctx)) = annual("revenue", "ProvisionForLoanLeaseAndOtherLosses")
        && !loss.is_zero()
        && check(&[
            ("revenue", read("revenue").and_then(|v| v.checked_sub(loss))),
            ("netIncome", read("netIncome")),
            ("operatingCashFlow", read("operatingCashFlow")),
        ])
    {
        notes.push(json!({"comparison":"Revenue after credit-loss provision reproduces both margins","concept":"ProvisionForLoanLeaseAndOtherLosses","amount_usd":loss,"context":ctx}));
    }
    if let Some((purchases, ctx)) = annual(
        "capitalExpenditure",
        "PaymentsToAcquireCommercialRealEstate",
    ) && purchases > Decimal::ZERO
        && let Some(outflow) = Decimal::ZERO.checked_sub(purchases)
        && read("capitalExpenditure").is_some_and(|n| n != outflow)
        && check(&[
            ("revenue", read("revenue")),
            ("netIncome", read("netIncome")),
            ("operatingCashFlow", read("operatingCashFlow")),
            ("capitalExpenditure", Some(outflow)),
        ])
    {
        notes.push(json!({"comparison":"Commercial real estate purchases reproduce both free cash flow ratios","concept":"PaymentsToAcquireCommercialRealEstate","amount_usd":purchases,"context":ctx}));
    }
    if let Some((minority, ctx)) =
        consolidated(doc, cik, end, None, "MinorityInterest", "iso4217:USD")
        && minority > Decimal::ZERO
        && let (Some(equity), Some(liabilities), Some(assets)) = (
            read("totalStockholdersEquity"),
            read("totalLiabilities"),
            read("totalAssets"),
        )
        && equity
            .checked_add(liabilities)
            .and_then(|n| n.checked_add(minority))
            == Some(assets)
        && check(&[
            ("totalAssets", Some(assets)),
            ("totalLiabilities", Some(liabilities)),
            ("equity", Some(equity)),
            ("claims", Some(assets)),
        ])
    {
        notes.push(json!({"comparison":"Noncontrolling interest accounts for the displayed balance sheet gap","concept":"MinorityInterest","amount_usd":minority,"context":ctx}));
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scale_free_checks_require_exact_agreement_and_positive_anchor() {
        let n = Decimal::from;
        assert!(proportional(&[
            (n(1), n(1000)),
            (n(-2), n(-2000)),
            (n(3), n(3000))
        ]));
        assert!(!proportional(&[
            (n(1), n(1000)),
            (n(-2), n(-2000)),
            (n(3), n(3001))
        ]));
        assert!(!proportional(&[(n(0), n(0)), (n(2), n(7)), (n(4), n(9))]));
    }
    fn compare(
        field: &str,
        entries: &[(&str, i64)],
        provider: &[(&str, i64)],
        base: i64,
    ) -> Result<Option<Value>> {
        use crate::model::{Observation, Provenance};
        let annual = field == "revenue";
        let period = if annual {
            "<xbrli:startDate>2025-01-01</xbrli:startDate><xbrli:endDate>2025-12-31</xbrli:endDate>"
        } else {
            "<xbrli:instant>2025-12-31</xbrli:instant>"
        };
        let mut body = format!(
            r#"<html><xbrli:context id="c"><xbrli:entity><xbrli:identifier scheme="http://www.sec.gov/CIK">123</xbrli:identifier></xbrli:entity><xbrli:period>{period}</xbrli:period></xbrli:context>
            <xbrli:unit id="u"><xbrli:measure>iso4217:USD</xbrli:measure></xbrli:unit>"#
        );
        for (key, amount) in entries {
            body.push_str(&format!(r#"<ix:nonFraction name="us-gaap:{key}" contextRef="c" unitRef="u">{amount}</ix:nonFraction>"#));
        }
        body.push_str("</html>");
        let doc = parse_ixbrl(body.as_bytes())?;
        let fact = SecFactValue {
            amount: Some(Decimal::from(base)),
            state: SecFactState::Value,
            unit: "USD".into(),
            concepts: if annual {
                vec!["Revenues".into()]
            } else {
                vec![
                    "LongTermDebtCurrent".into(),
                    "LongTermDebtNoncurrent".into(),
                ]
            },
            start_date: annual.then(|| "2025-01-01".into()),
            reason: None,
            locations: vec![],
            transformations: vec![],
        };
        let row = AnnualRecord {
            fiscal_year: 2025,
            period_end: "2025-12-31".into(),
            currency: "USD".into(),
            fields: provider
                .iter()
                .map(|(k, n)| {
                    (
                        k.to_string(),
                        Observation::Value {
                            amount: Decimal::from(*n),
                            provenance: Provenance {
                                payload_hash: "sample".into(),
                                source: "feed".into(),
                                location: k.to_string(),
                                fiscal_period: None,
                                unit: "USD".into(),
                                retrieved_at: "2026-03-01".into(),
                                transformations: vec![],
                            },
                        },
                    )
                })
                .collect(),
        };
        Ok(explain(&doc, "123", "2025-12-31", field, &fact, &row))
    }

    #[test]
    fn lease_diagnostic_preserves_nonzero_residual_and_requires_both_components() -> Result<()> {
        let feed = [("totalDebt", 117), ("capitalLeaseObligations", 17)];
        let mut facts = vec![("FinanceLeaseLiability", 10)];
        assert!(compare("totalDebt", &facts, &feed, 100)?.is_none());
        facts.push(("OperatingLeaseLiability", 8));
        let result = compare("totalDebt", &facts, &feed, 100)?;
        assert_eq!(
            result.as_ref().and_then(|v| v.get("residual")),
            Some(&json!("-1"))
        );
        assert!(compare("totalDebt", &facts, &feed, 99)?.is_none());
        Ok(())
    }

    #[test]
    fn bank_gross_up_requires_net_interest_and_pretax_to_tie() -> Result<()> {
        let provider = [
            ("revenue", 124),
            ("interestIncome", 85),
            ("interestExpense", 25),
            ("netInterestIncome", 60),
        ];
        let mut facts = vec![
            ("InterestIncomeExpenseNet", 60),
            ("NoninterestIncome", 40),
            ("InterestExpenseOperating", 25),
            ("ProvisionForLoanLeaseAndOtherLosses", 7),
            ("NoninterestExpense", 33),
            (
                "IncomeLossFromContinuingOperationsBeforeIncomeTaxesExtraordinaryItemsNoncontrollingInterest",
                60,
            ),
        ];
        let result = compare("revenue", &facts, &provider, 100)?;
        assert_eq!(
            result.as_ref().and_then(|v| v.get("residual")),
            Some(&json!("-1"))
        );
        assert!(compare("revenue", &facts, &provider, 99)?.is_none());
        if let Some((_, value)) = facts.last_mut() {
            *value = 61;
        }
        assert!(compare("revenue", &facts, &provider, 100)?.is_none());
        Ok(())
    }
}
