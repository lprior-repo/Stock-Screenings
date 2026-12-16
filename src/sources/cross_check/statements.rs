//! Nasdaq annual financials are display values with no scale metadata in
//! the response. Use only internal identities and ratios, never dollar levels.
use super::super::parse;
use crate::{
    error::{Error, Result},
    model::{RawPayload, validate_date},
};
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

type Fields = BTreeMap<&'static str, Decimal>;
type Mapping = &'static [(&'static str, &'static str)];
const INCOME: Mapping = &[
    ("Total Revenue", "revenue"),
    ("Cost of Revenue", "cost"),
    ("Gross Profit", "grossProfit"),
    ("Operating Income", "operatingIncome"),
    ("Net Income", "netIncome"),
];
const BALANCE: Mapping = &[
    ("Total Assets", "totalAssets"),
    ("Total Liabilities", "totalLiabilities"),
    ("Total Equity", "equity"),
    ("Total Liabilities & Equity", "claims"),
    ("Total Current Assets", "totalCurrentAssets"),
    ("Total Current Liabilities", "totalCurrentLiabilities"),
    ("Cash and Cash Equivalents", "cashAndCashEquivalents"),
];
const CASH: Mapping = &[
    ("Net Income", "cashFlowNetIncome"),
    ("Net Cash Flow-Operating", "operatingCashFlow"),
    ("Capital Expenditures", "capitalExpenditure"),
    ("Net Cash Flows-Investing", "investing"),
    ("Net Cash Flows-Financing", "financing"),
    ("Effect of Exchange Rate", "fx"),
    ("Net Cash Flow", "netCashFlow"),
];

#[derive(Debug, Serialize)]
pub struct Statement {
    pub period_end: String,
    pub display_values: Fields,
    pub arithmetic: BTreeMap<&'static str, &'static str>,
    pub ratios: BTreeMap<&'static str, Option<Decimal>>,
}

fn invalid() -> Error {
    Error::Source("invalid annual financial table, period or display amount".into())
}

fn money(text: &str) -> Result<Option<Decimal>> {
    if matches!(text, "" | "--") {
        return Ok(None);
    }
    if text.len() > 48 {
        return Err(invalid());
    }
    let (negative, raw) = if let Some(n) = text.strip_prefix("-$") {
        (true, n)
    } else {
        (false, text.strip_prefix('$').ok_or_else(invalid)?)
    };
    let mut digits = String::new();
    for (i, part) in raw.split(',').enumerate() {
        if !part.bytes().all(|b| b.is_ascii_digit())
            || part.is_empty()
            || (i == 0 && raw.contains(',') && part.len() > 3)
            || (i > 0 && part.len() != 3)
        {
            return Err(invalid());
        }
        digits.push_str(part);
    }
    let n = Decimal::from_str_exact(&digits).map_err(|_| invalid())?;
    Ok(Some(if negative {
        Decimal::ZERO.checked_sub(n).ok_or_else(invalid)?
    } else {
        n
    }))
}

fn period(text: &str) -> Result<String> {
    let mut parts = text.split('/');
    let (Some(m), Some(d), Some(y), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    if !(1..=2).contains(&m.len()) || !(1..=2).contains(&d.len()) {
        return Err(invalid());
    }
    let date = format!("{y}-{m:0>2}-{d:0>2}");
    validate_date(&date)?;
    Ok(date)
}

fn table(data: &Value, key: &str, fields: Mapping) -> Result<BTreeMap<String, Fields>> {
    let table = data.get(key).ok_or_else(invalid)?;
    let headers = table
        .get("headers")
        .and_then(Value::as_object)
        .ok_or_else(invalid)?;
    if headers.get("value1").and_then(Value::as_str) != Some("Period Ending:")
        || !(2..=11).contains(&headers.len())
    {
        return Err(invalid());
    }
    let rows = parse::rows(table.get("rows").ok_or_else(invalid)?, 256)?;
    let mut out = BTreeMap::new();
    for (column, header) in headers {
        if column == "value1" {
            continue;
        }
        let date = period(header.as_str().ok_or_else(invalid)?)?;
        let mut values = Fields::new();
        for &(label, field) in fields {
            let mut matching = rows
                .iter()
                .filter(|r| r.get("value1").and_then(Value::as_str) == Some(label));
            let Some(row) = matching.next() else { continue };
            if matching.next().is_some() {
                return Err(invalid());
            }
            if let Some(n) = money(
                row.get(column)
                    .and_then(Value::as_str)
                    .ok_or_else(invalid)?,
            )? {
                values.insert(field, n);
            }
        }
        if out.insert(date, values).is_some() {
            return Err(invalid());
        }
    }
    Ok(out)
}

pub(super) fn equality(left: Option<Decimal>, right: Option<Decimal>) -> &'static str {
    match (left, right) {
        (Some(a), Some(b)) if a == b => "matched",
        (Some(_), Some(_)) => "conflict",
        _ => "unavailable",
    }
}

pub(super) fn ratios(
    value: impl Fn(&str) -> Option<Decimal>,
) -> BTreeMap<&'static str, Option<Decimal>> {
    let ratio =
        |n: Option<Decimal>, d: &str| n?.checked_div(value(d).filter(|v| *v > Decimal::ZERO)?);
    let fcf = value("operatingCashFlow").and_then(|cash| {
        cash.checked_add(value("capitalExpenditure").filter(|n| *n <= Decimal::ZERO)?)
    });
    BTreeMap::from([
        (
            "operating_margin",
            ratio(value("operatingIncome"), "revenue"),
        ),
        ("net_margin", ratio(value("netIncome"), "revenue")),
        (
            "operating_cash_margin",
            ratio(value("operatingCashFlow"), "revenue"),
        ),
        ("free_cash_margin", ratio(fcf, "revenue")),
        ("free_cash_to_positive_net_income", ratio(fcf, "netIncome")),
        (
            "liabilities_to_assets",
            ratio(value("totalLiabilities"), "totalAssets"),
        ),
        (
            "cash_to_assets",
            ratio(value("cashAndCashEquivalents"), "totalAssets"),
        ),
        (
            "current_ratio",
            ratio(value("totalCurrentAssets"), "totalCurrentLiabilities"),
        ),
    ])
}

fn statement(period_end: String, display_values: Fields) -> Statement {
    let get = |key: &str| display_values.get(key).copied();
    let sum = |keys: &[&str]| {
        keys.iter()
            .try_fold(Decimal::ZERO, |s, k| s.checked_add(get(k)?))
    };
    let arithmetic = BTreeMap::from([
        (
            "gross_profit_plus_cost_equals_revenue",
            equality(sum(&["cost", "grossProfit"]), get("revenue")),
        ),
        (
            "net_income_across_statements",
            equality(get("netIncome"), get("cashFlowNetIncome")),
        ),
        (
            "assets_equal_reported_claims",
            equality(get("totalAssets"), get("claims")),
        ),
        (
            "assets_equal_liabilities_plus_equity",
            equality(get("totalAssets"), sum(&["totalLiabilities", "equity"])),
        ),
        (
            "cash_flows_including_fx",
            equality(
                get("netCashFlow"),
                sum(&["operatingCashFlow", "investing", "financing", "fx"]),
            ),
        ),
    ]);
    let ratios = ratios(get);
    Statement {
        period_end,
        display_values,
        arithmetic,
        ratios,
    }
}

pub(super) fn annuals(payload: &RawPayload, ticker: &str, as_of: &str) -> Result<Vec<Statement>> {
    let root = parse::json(payload)?;
    let data = root.get("data").ok_or_else(invalid)?;
    if root.pointer("/status/rCode").and_then(Value::as_u64) != Some(200)
        || data.get("symbol").and_then(Value::as_str) != Some(ticker)
    {
        return Err(invalid());
    }
    let income = table(data, "incomeStatementTable", INCOME)?;
    let mut balance = table(data, "balanceSheetTable", BALANCE)?;
    let mut cash = table(data, "cashFlowTable", CASH)?;
    if !income.keys().eq(balance.keys()) || !income.keys().eq(cash.keys()) {
        return Err(invalid());
    }
    let mut annuals = Vec::new();
    for (end, mut fields) in income.into_iter().rev() {
        if end.as_str() > as_of {
            continue;
        }
        fields.extend(balance.remove(&end).ok_or_else(invalid)?);
        fields.extend(cash.remove(&end).ok_or_else(invalid)?);
        annuals.push(statement(end, fields));
    }
    if annuals.is_empty() {
        return Err(invalid());
    }
    Ok(annuals)
}

/// Cross-statement identities use amounts from the same provider period
/// and currency. A missing FX line is never interpreted as zero.
pub(super) fn feed_checks(
    get: impl Fn(&str) -> Option<Decimal>,
) -> BTreeMap<&'static str, &'static str> {
    let sum = |keys: &[&str]| {
        keys.iter()
            .try_fold(Decimal::ZERO, |n, k| n.checked_add(get(k)?))
    };
    let cash = get("operatingCashFlow");
    let fcf = cash
        .and_then(|n| n.checked_add(get("capitalExpenditure").filter(|x| *x <= Decimal::ZERO)?));
    BTreeMap::from([
        (
            "gross_profit_bridge",
            equality(get("revenue"), sum(&["grossProfit", "costOfRevenue"])),
        ),
        (
            "assets_equal_claims",
            equality(get("totalAssets"), get("totalLiabilitiesAndTotalEquity")),
        ),
        (
            "balance_sheet",
            equality(
                get("totalAssets"),
                sum(&["totalLiabilities", "totalEquity"]),
            ),
        ),
        (
            "net_income",
            equality(get("netIncome"), get("cashFlowNetIncome")),
        ),
        (
            "operating_cash",
            equality(cash, get("netCashProvidedByOperatingActivities")),
        ),
        ("free_cash_flow", equality(fcf, get("freeCashFlow"))),
        (
            "cash_roll_forward",
            equality(
                get("cashAtEndOfPeriod"),
                sum(&["cashAtBeginningOfPeriod", "netChangeInCash"]),
            ),
        ),
        (
            "cash_flow_bridge",
            equality(
                get("netChangeInCash"),
                sum(&[
                    "operatingCashFlow",
                    "netCashProvidedByInvestingActivities",
                    "netCashProvidedByFinancingActivities",
                    "effectOfForexChangesOnCash",
                ]),
            ),
        ),
    ])
}
