//! Parsers for public reference data. Missing releases are never zeroes.
use rust_decimal::Decimal;
use serde_json::Value;
use std::collections::BTreeMap;

use super::super::parse;
use crate::{
    error::{Error, Result},
    model::{RawPayload, validate_date},
};

pub(super) type Points = BTreeMap<String, Option<Decimal>>;

fn invalid() -> Error {
    Error::Source("invalid public reference value, identity or layout".into())
}

fn number(text: &str) -> Result<Decimal> {
    if text.is_empty()
        || text.len() > 48
        || !text
            .strip_prefix('-')
            .unwrap_or(text)
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.')
    {
        return Err(invalid());
    }
    Decimal::from_str_exact(text).map_err(|_| invalid())
}

fn us_date(text: &str) -> Result<String> {
    let mut parts = text.split('/');
    let (Some(mm), Some(dd), Some(yyyy), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    let date = format!("{yyyy}-{mm}-{dd}");
    validate_date(&date)?;
    Ok(date)
}

pub(super) fn bls(payload: &RawPayload) -> Result<Points> {
    let data = parse::json(payload)?;
    let [series] = parse::rows(data.pointer("/Results/series").ok_or_else(invalid)?, 1)? else {
        return Err(invalid());
    };
    if data.get("status").and_then(Value::as_str) != Some("REQUEST_SUCCEEDED")
        || series.get("seriesID").and_then(Value::as_str) != Some("CUSR0000SA0")
    {
        return Err(invalid());
    }
    let mut points = Points::new();
    for row in parse::rows(series.get("data").ok_or_else(invalid)?, 150)? {
        let year = parse::required_string(row, "year")?;
        let period = parse::required_string(row, "period")?;
        if period == "M13" {
            continue;
        }
        let month = period.strip_prefix('M').ok_or_else(invalid)?;
        let date = format!("{year}-{month}-01");
        validate_date(&date)?;
        let value = parse::required_string(row, "value")?;
        let amount = if value == "-" {
            None
        } else {
            let n = number(&value)?;
            if n <= Decimal::ZERO {
                return Err(invalid());
            }
            Some(n)
        };
        if points.insert(date, amount).is_some() {
            return Err(invalid());
        }
    }
    if points.is_empty() {
        return Err(invalid());
    }
    Ok(points)
}

fn column(headers: &csv::StringRecord, label: &str) -> Result<usize> {
    let mut matches = headers
        .iter()
        .enumerate()
        .filter(|(_, name)| *name == label);
    let (index, _) = matches.next().ok_or_else(invalid)?;
    if matches.next().is_some() {
        return Err(invalid());
    }
    Ok(index)
}

pub(super) fn treasury(payload: &RawPayload, year: &str) -> Result<(Points, Points)> {
    let mut csv = csv::Reader::from_reader(payload.bytes.as_slice());
    let headers = csv.headers()?;
    let date_col = column(headers, "Date")?;
    let ten = column(headers, "10 Yr")?;
    let three = column(headers, "3 Mo")?;
    let mut long = Points::new();
    let mut short = Points::new();
    for record in csv.records().take(367) {
        let record = record?;
        let date = us_date(record.get(date_col).ok_or_else(invalid)?)?;
        if !date.starts_with(year) || long.contains_key(&date) || long.len() >= 366 {
            return Err(invalid());
        }
        let rate = |index| match record.get(index) {
            Some("" | "N/A") => Ok(None),
            Some(value) => number(value).map(Some),
            None => Err(invalid()),
        };
        long.insert(date.clone(), rate(ten)?);
        short.insert(date, rate(three)?);
    }
    if long.is_empty() {
        return Err(invalid());
    }
    Ok((long, short))
}

/// Nasdaq's Close/Last column does not certify an unadjusted USD price.
pub(super) fn nasdaq(payload: &RawPayload, ticker: &str, as_of: &str) -> Result<Decimal> {
    let value = parse::json(payload)?;
    if value.pointer("/status/rCode").and_then(Value::as_u64) != Some(200)
        || value.pointer("/data/symbol").and_then(Value::as_str) != Some(ticker)
        || value
            .pointer("/data/tradesTable/headers/close")
            .and_then(Value::as_str)
            != Some("Close/Last")
    {
        return Err(invalid());
    }
    let rows = parse::rows(
        value
            .pointer("/data/tradesTable/rows")
            .ok_or_else(invalid)?,
        10,
    )?;
    if value.pointer("/data/totalRecords").and_then(Value::as_u64) != u64::try_from(rows.len()).ok()
    {
        return Err(invalid());
    }
    let mut close = None;
    for row in rows {
        if us_date(&parse::required_string(row, "date")?)? != as_of {
            continue;
        }
        if close.is_some() {
            return Err(invalid());
        }
        let raw = parse::required_string(row, "close")?;
        let amount = number(raw.strip_prefix('$').ok_or_else(invalid)?)?;
        if amount <= Decimal::ZERO {
            return Err(invalid());
        }
        close = Some(amount);
    }
    close.ok_or_else(|| Error::Source("no exact-date Nasdaq close".into()))
}
