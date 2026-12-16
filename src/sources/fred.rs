//! FRED observations as reported, without annualization or vintage inference.
//!
//! Endpoint: <https://api.stlouisfed.org/fred/series/observations>.
//! Schema: <https://fred.stlouisfed.org/docs/api/fred/series_observations.html>.
//! Units: <https://fred.stlouisfed.org/series/BAMLC0A0CMEY> and
//! <https://fred.stlouisfed.org/series/CPIAUCSL> (verified 2026-12-03).

use std::collections::BTreeSet;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::model::{DatedObservation, Gap, MacroSeries, RawPayload, validate_date};

use super::parse::{self, NumericContext, add_gap};

pub(super) const MAX_OBSERVATIONS: usize = 20_000;

pub(super) fn series(
    payload: &RawPayload,
    series_id: &str,
    as_of: &str,
    gaps: &mut Vec<Gap>,
) -> Result<MacroSeries> {
    validate_date(as_of)?;
    let value = parse::json(payload)?;
    let observations = value
        .get("observations")
        .ok_or_else(|| Error::Source("FRED observations absent".into()))?;
    let rows = parse::rows(observations, MAX_OBSERVATIONS)?;
    if let Some(count) = value.get("count").and_then(Value::as_u64) {
        let returned =
            u64::try_from(rows.len()).map_err(|_| Error::Limit("FRED observation count".into()))?;
        if count > returned {
            add_gap(
                gaps,
                Some(series_id),
                payload.reference.dataset.clone(),
                "series_truncated",
                "FRED reported more observations than this bounded response; no pagination implemented",
            )?;
        }
    }
    let unit = series_unit(series_id)?;
    let mut result = Vec::new();
    let mut dates = BTreeSet::new();
    result
        .try_reserve(rows.len())
        .map_err(|_| Error::Limit("FRED observation allocation".into()))?;
    for (index, row) in rows.iter().enumerate() {
        let date = parse::date(row, "date")?;
        if date.as_str() > as_of {
            continue;
        }
        if !dates.insert(date.clone()) {
            return Err(Error::Source("duplicate FRED observation date".into()));
        }
        let location = format!("/observations/{index}");
        let context = NumericContext {
            reference: &payload.reference,
            subject: series_id,
            period: &date,
            location: &location,
            unit,
        };
        let value = parse::number(row.get("value"), "value", &context, gaps)?;
        result.push(DatedObservation { date, value });
    }
    result.sort_by(|left, right| left.date.cmp(&right.date));
    if result.is_empty() {
        add_gap(
            gaps,
            Some(series_id),
            payload.reference.dataset.clone(),
            "empty_dataset",
            "no FRED observations on or before as_of",
        )?;
    }
    Ok(MacroSeries {
        series_id: series_id.into(),
        observations: result,
    })
}

/// FRED's public graph export contains the full available history. Keep the
/// same bounded observation window and units as the authenticated API.
pub(super) fn public_csv(
    payload: &RawPayload,
    id: &str,
    start: &str,
    as_of: &str,
    gaps: &mut Vec<Gap>,
) -> Result<MacroSeries> {
    let mut csv = csv::Reader::from_reader(payload.bytes.as_slice());
    let header = csv.headers()?;
    if header.len() != 2 || header.get(0) != Some("observation_date") || header.get(1) != Some(id) {
        return Err(Error::Source("unexpected FRED CSV series or layout".into()));
    }
    let mut observations = Vec::new();
    let mut previous = String::new();
    // DTB3 runs back to 1954. Bound all rows, including excluded dates.
    for (index, row) in csv.records().take(30_001).enumerate() {
        if index >= 30_000 {
            return Err(Error::Limit("public FRED CSV history".into()));
        }
        let row = row?;
        let date = row.get(0).unwrap_or_default();
        validate_date(date)?;
        if date <= previous.as_str() || (id == "CPIAUCSL" && !date.ends_with("-01")) {
            return Err(Error::Source("invalid or duplicate FRED CSV period".into()));
        }
        previous.clear();
        previous.push_str(date);
        if date < start || date > as_of {
            continue;
        }
        if observations.len() >= MAX_OBSERVATIONS {
            return Err(Error::Limit("FRED CSV observation count".into()));
        }
        let context = NumericContext {
            reference: &payload.reference,
            subject: id,
            period: date,
            location: &format!("csv/records/{index}"),
            unit: series_unit(id)?,
        };
        let text = Value::String(row.get(1).unwrap_or_default().to_owned());
        let value = parse::number(Some(&text), id, &context, gaps)?;
        observations.push(DatedObservation {
            date: date.into(),
            value,
        });
    }
    if !observations
        .iter()
        .any(|item| item.value.amount().is_some())
    {
        return Err(Error::Source(
            "no usable FRED CSV data in requested window".into(),
        ));
    }
    Ok(MacroSeries {
        series_id: id.into(),
        observations,
    })
}

fn series_unit(id: &str) -> Result<&'static str> {
    match id {
        "BAMLC0A0CMEY" | "DGS10" | "DGS3MO" | "DTB3" => Ok("percent"),
        "CPIAUCSL" => Ok("index_1982_1984_100"),
        _ => Err(Error::Invalid("unsupported FRED series".into())),
    }
}
