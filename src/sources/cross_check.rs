//! Public reference checks. These compare two publications of the same economic
//! measure, never two independent estimates of its underlying truth.
mod archive;
pub use archive::{ArchiveIndex, archived_checks, receipt_checks, receipt_checks_with_quote};
mod public;
mod statements;
pub use statements::Statement;

use super::{
    collect::Collector,
    enrich, fred, parse,
    transport::{Provider, PublicFeed, Request, Service},
};
use crate::{
    error::{Error, Result},
    model::{
        Dataset, FetchAttempt, Gap, MacroSeries, Observation, PayloadRef, RawPayload, validate_date,
    },
    policy::Policy,
};
use public::Points;
use rust_decimal::Decimal;
use serde::Serialize;

fn capture<T>(
    provider: &mut Provider,
    collector: &mut Collector,
    request: Request,
    parse: impl FnOnce(&RawPayload) -> Result<T>,
) -> Result<Option<T>> {
    let Some(index) = collector.fetch(provider, &request)? else {
        return Ok(None);
    };
    match parse(collector.payload(index)?) {
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            collector.parse_gap(&request, &e)?;
            Ok(None)
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MacroCheck {
    pub series: String,
    pub unit: &'static str,
    pub latest_date: Option<String>,
    pub latest_value: Option<Decimal>,
    pub comparison_source: Option<&'static str>,
    pub comparison_latest_date: Option<String>,
    pub comparison_on_same_date: Option<Decimal>,
    pub matching_dates: usize,
    pub conflicts: usize,
    pub status: &'static str,
}

fn compare(
    series: &mut MacroSeries,
    as_of: &str,
    reference: Option<&Points>,
    gaps: &mut Vec<Gap>,
) -> Result<MacroCheck> {
    let id = series.series_id.as_str();
    let (dataset, source, unit) = match id {
        "CPIAUCSL" => (Dataset::Cpi, Some("BLS CUSR0000SA0"), "index_1982_1984_100"),
        "DGS3MO" | "DGS10" => (
            Dataset::TreasuryYield,
            Some("Treasury daily par yield curve"),
            "percent",
        ),
        "DTB3" => (Dataset::TreasuryYield, None, "percent"),
        "BAMLC0A0CMEY" => (Dataset::IgYield, None, "percent"),
        _ => return Err(Error::Invalid("unsupported comparison series".into())),
    };
    let mut report = MacroCheck {
        series: id.into(),
        unit,
        latest_date: None,
        latest_value: None,
        comparison_source: source,
        comparison_latest_date: reference.and_then(|rows| {
            rows.iter()
                .rev()
                .find(|(d, v)| d.as_str() <= as_of && v.is_some())
                .map(|(d, _)| d.clone())
        }),
        comparison_on_same_date: None,
        matching_dates: 0,
        conflicts: 0,
        status: "missing",
    };
    let mut latest_conflict = false;
    for row in &mut series.observations {
        if row.date.as_str() > as_of {
            continue;
        }
        let Observation::Value { amount, provenance } = &row.value else {
            continue;
        };
        if provenance.unit != unit || provenance.fiscal_period.as_deref() != Some(row.date.as_str())
        {
            return Err(Error::Integrity(
                "macro observation unit or date mismatch".into(),
            ));
        }
        let other = reference.and_then(|points| points.get(&row.date).copied().flatten());
        let conflict = other.is_some_and(|n| n != *amount);
        if report.latest_date.as_ref().is_none_or(|d| d < &row.date) {
            report.latest_date = Some(row.date.clone());
            report.latest_value = Some(*amount);
            report.comparison_on_same_date = other;
            latest_conflict = conflict;
        }
        if let Some(n) = other {
            if conflict {
                report.conflicts = report.conflicts.saturating_add(1);
                let reason = format!(
                    "{} FRED {amount} vs {} {n} ({unit})",
                    row.date,
                    source.unwrap_or_default()
                );
                parse::add_gap(
                    gaps,
                    Some(id),
                    dataset.clone(),
                    "macro_source_conflict",
                    &reason,
                )?;
                row.value = Observation::Missing { reason };
            } else {
                report.matching_dates = report.matching_dates.saturating_add(1);
            }
        }
    }
    if latest_conflict && id != "CPIAUCSL" {
        // Consumers skip missing values. Do not let a disputed latest rate
        // silently turn into an older 'verified' rate.
        series.observations.clear();
    }
    report.status = if report.conflicts > 0 {
        "conflict"
    } else if report.latest_date.is_none() {
        "missing"
    } else if source.is_none() {
        "single_source"
    } else if report.comparison_on_same_date.is_none() {
        "unconfirmed"
    } else if report.comparison_latest_date > report.latest_date {
        "publisher_newer"
    } else {
        "matched"
    };
    if report.comparison_latest_date > report.latest_date && report.latest_date.is_some() {
        parse::add_gap(
            gaps,
            Some(id),
            dataset.clone(),
            "macro_publication_lag",
            "publisher has a later observation than the latest FRED value",
        )?;
    }
    if source.is_some() && report.comparison_on_same_date.is_none() {
        parse::add_gap(
            gaps,
            Some(id),
            dataset,
            "macro_unconfirmed",
            "no comparable publisher value for latest FRED period",
        )?;
    }
    Ok(report)
}

pub(super) fn check_macro(
    as_of: &str,
    provider: &mut Provider,
    collector: &mut Collector,
    series: &mut [MacroSeries],
) -> Result<Vec<MacroCheck>> {
    validate_date(as_of)?;
    let year = as_of
        .get(..4)
        .ok_or_else(|| Error::Invalid("year".into()))?;
    let bls = capture(
        provider,
        collector,
        Request {
            dataset: Dataset::Cpi,
            subject: Some("CUSR0000SA0".into()),
            service: Service::Public(PublicFeed::Bls),
            endpoint: "publicAPI/v1/timeseries/data/CUSR0000SA0".into(),
            query: vec![],
        },
        public::bls,
    )?;
    let treasury = capture(
        provider,
        collector,
        Request {
            dataset: Dataset::TreasuryYield,
            subject: Some("daily_treasury_yield_curve".into()),
            service: Service::Public(PublicFeed::Treasury),
            endpoint: format!(
                "resource-center/data-chart-center/interest-rates/daily-treasury-rates.csv/{year}/all"
            ),
            query: vec![
                ("type", "daily_treasury_yield_curve".into()),
                ("field_tdr_date_value", year.into()),
                ("_format", "csv".into()),
            ],
        },
        |payload| public::treasury(payload, year),
    )?;
    series
        .iter_mut()
        .map(|item| {
            let reference = match item.series_id.as_str() {
                "CPIAUCSL" => bls.as_ref(),
                "DGS10" => treasury.as_ref().map(|pair| &pair.0),
                "DGS3MO" => treasury.as_ref().map(|pair| &pair.1),
                _ => None,
            };
            compare(item, as_of, reference, &mut collector.gaps)
        })
        .collect()
}

/// Reparse published figures from the pinned response before using them on replay.
/// A failed acquisition has no accepted figure to verify.
pub fn verify_nasdaq(
    payload: &RawPayload,
    ticker: &str,
    date: &str,
    close: Option<Decimal>,
    annuals: &[serde_json::Value],
) -> Result<()> {
    let valid = payload.reference.subject.as_deref() == Some(ticker)
        && match payload.reference.dataset {
            Dataset::Prices => Some(public::nasdaq(payload, ticker, date)?) == close,
            Dataset::Income => {
                let parsed = statements::annuals(payload, ticker, date)?;
                serde_json::to_value(parsed)?.as_array().map(Vec::as_slice) == Some(annuals)
            }
            _ => false,
        };
    if !valid {
        return Err(Error::Integrity(format!(
            "Nasdaq evidence differs for {ticker}"
        )));
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct PublicReport {
    pub as_of: String,
    pub ticker: String,
    pub nasdaq_annuals: Vec<Statement>,
    pub nasdaq_close_last: Option<Decimal>,
    pub macro_checks: Vec<MacroCheck>,
    pub payloads: Vec<PayloadRef>,
    pub attempts: Vec<FetchAttempt>,
    pub gaps: Vec<Gap>,
}

/// Explicit credential-free probe. Raw evidence is returned to the CLI for
/// writing alongside the report. It must never populate a snapshot quote.
pub fn public_report(
    policy: &Policy,
    as_of: &str,
    ticker: &str,
) -> Result<(PublicReport, Vec<RawPayload>)> {
    let ticker = parse::ticker(&ticker.to_ascii_uppercase())?;
    let (mut batch, mut bodies) = PublicBatch::start(policy, as_of)?;
    let (report, extra) = batch.check(&ticker)?;
    bodies.extend(extra);
    Ok((report, bodies))
}

/// Fetch common releases once, sharing rate limits and the exact same
/// macro observations across all securities in this screen.
pub struct PublicBatch {
    provider: Provider,
    as_of: String,
    max_attempts: u32,
    checks: Vec<MacroCheck>,
    references: Vec<PayloadRef>,
    attempts: Vec<FetchAttempt>,
    gaps: Vec<Gap>,
}
impl PublicBatch {
    pub fn start(policy: &Policy, as_of: &str) -> Result<(Self, Vec<RawPayload>)> {
        policy.validate()?;
        crate::calendar::price_age(as_of, as_of)?;
        let mut provider = Provider::live_free(policy);
        let mut collector = Collector::new(policy.data.max_attempts, None);
        let mut series = Vec::new();
        for (dataset, id, days) in [
            (Dataset::Cpi, "CPIAUCSL", 5200),
            (Dataset::IgYield, "BAMLC0A0CMEY", 1100),
            (Dataset::TreasuryYield, "DGS10", 400),
            (Dataset::TreasuryYield, "DGS3MO", 400),
            (Dataset::TreasuryYield, "DTB3", 400),
        ] {
            let start = enrich::offset_date(as_of, days)?;
            let request = enrich::public_fred_request(dataset, id);
            let mut gaps = Vec::new();
            let parsed = capture(&mut provider, &mut collector, request, |payload| {
                fred::public_csv(payload, id, &start, as_of, &mut gaps)
            })?;
            collector.gaps.extend(gaps);
            series.push(parsed.unwrap_or_else(|| MacroSeries {
                series_id: id.into(),
                observations: vec![],
            }));
        }
        let macro_checks = check_macro(as_of, &mut provider, &mut collector, &mut series)?;
        Ok((
            Self {
                provider,
                as_of: as_of.into(),
                max_attempts: policy.data.max_attempts,
                checks: macro_checks,
                references: collector.references,
                attempts: collector.attempts,
                gaps: collector.gaps,
            },
            collector.payloads,
        ))
    }

    /// Only the additional ticker-specific bodies are returned here.
    pub fn check(&mut self, ticker: &str) -> Result<(PublicReport, Vec<RawPayload>)> {
        let ticker = parse::ticker(&ticker.to_ascii_uppercase())?;
        let as_of = self.as_of.as_str();
        let mut collector = Collector::new(self.max_attempts, None);
        let nasdaq_close_last = capture(
            &mut self.provider,
            &mut collector,
            Request {
                dataset: Dataset::Prices,
                subject: Some(ticker.clone()),
                service: Service::Public(PublicFeed::Nasdaq),
                endpoint: format!("api/quote/{ticker}/historical"),
                query: vec![
                    ("assetclass", "stocks".into()),
                    ("fromdate", enrich::offset_date(as_of, 1)?),
                    ("todate", as_of.into()),
                    ("limit", "10".into()),
                ],
            },
            |payload| public::nasdaq(payload, &ticker, as_of),
        )?;
        let nasdaq_annuals = capture(
            &mut self.provider,
            &mut collector,
            Request {
                dataset: Dataset::Income,
                subject: Some(ticker.clone()),
                service: Service::Public(PublicFeed::Nasdaq),
                endpoint: format!("api/company/{ticker}/financials"),
                query: vec![("frequency", "1".into())],
            },
            |payload| statements::annuals(payload, &ticker, as_of),
        )?
        .unwrap_or_default();
        let report = PublicReport {
            nasdaq_annuals,
            as_of: as_of.into(),
            ticker,
            nasdaq_close_last,
            macro_checks: self.checks.clone(),
            payloads: self
                .references
                .iter()
                .cloned()
                .chain(collector.references)
                .collect(),
            attempts: self
                .attempts
                .iter()
                .cloned()
                .chain(collector.attempts)
                .collect(),
            gaps: self.gaps.iter().cloned().chain(collector.gaps).collect(),
        };
        Ok((report, collector.payloads))
    }
}
#[cfg(test)]
mod tests;
