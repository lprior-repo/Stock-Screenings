//! Verify the complete interval of observed trading sessions. A vendor's
//! empty event set on its own is never sufficient evidence of no actions.
use super::{
    collect::Collector,
    parse::add_gap,
    transport::{Provider, PublicFeed, Request, Service},
};
use crate::{
    calendar,
    error::Result,
    model::{Dataset, Security, SplitHistoryCoverage},
};
use rust_decimal::Decimal as D;
use serde_json::Value;
use std::collections::BTreeMap;

const START: &str = "2016-01-01";
const SOURCE: &str = "checked:alpaca_actions+alpaca_sip_raw_split+yahoo_chart";
type Check<T> = std::result::Result<T, String>;
type Events = BTreeMap<String, (D, D)>;
fn positive(value: &Value) -> Check<D> {
    value
        .as_number()
        .and_then(|v| v.as_str().parse::<D>().ok())
        .filter(|n| *n > D::ZERO)
        .ok_or_else(|| "invalid positive decimal".into())
}
fn ds(input: &str) -> Check<time::Date> {
    let f = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
        .map_err(|e| e.to_string())?;
    time::Date::parse(input, &f).map_err(|e| e.to_string())
}
fn session(ts: &Value) -> Check<String> {
    let t = time::OffsetDateTime::from_unix_timestamp(ts.as_i64().ok_or("bad time")?)
        .map_err(|e| e.to_string())?;
    calendar::eastern_date_for(t).map_err(|e| e.to_string())
}
fn check_ratio(n: D, d: D, a: D, b: D) -> bool {
    n > D::ZERO
        && d > D::ZERO
        && a > D::ZERO
        && b > D::ZERO
        && n != d
        && n.checked_mul(b)
            .is_some_and(|v| v > D::ZERO && Some(v) == d.checked_mul(a))
}
fn yahoo_events(chart: &Value, days: &[&str]) -> Check<Events> {
    let mut events = Events::new();
    let Some(root) = chart.get("events") else {
        return Ok(events);
    };
    let Some(splits) = root.as_object().ok_or("bad event object")?.get("splits") else {
        if root.as_object().is_some_and(|o| o.is_empty()) {
            return Ok(events);
        }
        return Err("unrecognized event response".into());
    };
    for e in splits.as_object().ok_or("bad split object")?.values() {
        let day = session(&e["date"])?;
        let (n, d) = (positive(&e["numerator"])?, positive(&e["denominator"])?);
        let (a, b) = e["splitRatio"]
            .as_str()
            .and_then(|s| s.split_once(':'))
            .ok_or("bad ratio")?;
        if !check_ratio(
            n,
            d,
            a.parse().map_err(|_| "bad numerator")?,
            b.parse().map_err(|_| "bad denominator")?,
        ) || days.binary_search(&day.as_str()).is_err()
            || events.insert(day.clone(), (n, d)).is_some()
        {
            return Err(format!("invalid, duplicate or out-of-range split on {day}"));
        }
    }
    Ok(events)
}
fn agree(a: &Events, b: &Events) -> Check<()> {
    for day in a.keys().chain(b.keys()) {
        match (a.get(day), b.get(day)) {
            (Some(&(n, d)), Some(&(x, y))) if check_ratio(n, d, x, y) => {}
            (left, right) => {
                let event = |v: Option<&(D, D)>| {
                    v.map_or_else(
                        || "no event".to_string(),
                        |(num, den)| format!("{} for {}", num.normalize(), den.normalize()),
                    )
                };
                return Err(format!(
                    "The feeds disagree on {day}. Alpaca reports {} and Yahoo reports {}.",
                    event(left),
                    event(right)
                ));
            }
        }
    }
    Ok(())
}
fn bars<'a>(v: &'a Value, t: &str, n: usize) -> Check<&'a [Value]> {
    if !v.get("next_page_token").is_some_and(Value::is_null)
        || v["bars"].as_object().is_none_or(|o| o.len() != 1)
    {
        return Err("incomplete or unexpected SIP page".into());
    }
    v.pointer("/bars")
        .and_then(|b| b.get(t))
        .ok_or("missing ticker")?
        .as_array()
        .filter(|a| a.len() == n)
        .map(Vec::as_slice)
        .ok_or_else(|| "missing or extra SIP sessions".into())
}
fn close(bar: &Value, day: &str) -> Check<D> {
    let stamp = bar["t"].as_str().ok_or("bad SIP date")?;
    if stamp != format!("{day}T04:00:00Z") && stamp != format!("{day}T05:00:00Z") {
        return Err(format!("unexpected SIP session, wanted {day}"));
    }
    positive(&bar["c"])
}
fn compatible(raw: D, adj: D, factor: D) -> bool {
    let Some(implied) = raw.checked_div(factor) else {
        return false;
    };
    if factor == D::ONE {
        return raw == adj;
    }
    implied
        .checked_sub(adj)
        .is_some_and(|v| v.abs() <= D::new(5, 3))
}
fn compare(
    sec: &Security,
    start: &str,
    end: &str,
    chart: &Value,
    raw: &Value,
    adj: &Value,
) -> Check<usize> {
    let days: Vec<_> = calendar::sessions()
        .iter()
        .copied()
        .filter(|d| *d >= start && *d <= end)
        .collect();
    let n = days.len();
    if n < 2 || days.last().copied() != sec.price_date.as_deref() || end > "2035-12-31" {
        return Err("incomplete quote interval".into());
    }
    let y = chart
        .pointer("/chart/result")
        .and_then(Value::as_array)
        .filter(|a| a.len() == 1)
        .and_then(|a| a.first())
        .ok_or("missing Yahoo result")?;
    if !chart.pointer("/chart/error").is_some_and(Value::is_null)
        || y.pointer("/meta/symbol").and_then(Value::as_str) != Some(sec.ticker.as_str())
        || y.pointer("/meta/instrumentType").and_then(Value::as_str) != Some("EQUITY")
        || y.pointer("/meta/currency").and_then(Value::as_str) != Some("USD")
        || y.pointer("/meta/exchangeTimezoneName")
            .and_then(Value::as_str)
            != Some("America/New_York")
    {
        return Err("Yahoo instrument, currency or timezone mismatch".into());
    }
    let stamps = y["timestamp"]
        .as_array()
        .filter(|a| a.len() == n)
        .ok_or("Yahoo session count mismatch")?;
    let quotes = y
        .pointer("/indicators/quote/0/close")
        .and_then(Value::as_array)
        .filter(|a| a.len() == n)
        .ok_or("Yahoo close count mismatch")?;
    let events = yahoo_events(y, &days)?;
    let mut known = Events::new();
    for s in &sec.splits {
        if s.date.as_str() >= start
            && known
                .insert(
                    s.date.clone(),
                    (
                        s.numerator.amount().ok_or("missing numerator")?,
                        s.denominator.amount().ok_or("missing denominator")?,
                    ),
                )
                .is_some()
        {
            return Err("duplicate Alpaca action".into());
        }
    }
    agree(&known, &events)?;
    let a = bars(raw, &sec.ticker, n)?;
    let b = bars(adj, &sec.ticker, n)?;
    let mut factor = D::ONE;
    let mut months = BTreeMap::new();
    for ((((&day, x), z), ts), q) in days.iter().zip(a).zip(b).zip(stamps).zip(quotes).rev() {
        let r = close(x, day)?;
        let v = close(z, day)?;
        if session(ts)? != day || !compatible(r, v, factor) {
            return Err(format!("session or split factor mismatch {day}"));
        }
        let other = positive(q)?;
        if other
            .checked_div(v)
            .and_then(|p| p.checked_sub(D::ONE))
            .is_none_or(|d| d.abs() > D::new(5, 3))
        {
            return Err(format!(
                "Adjusted closes differ by over 0.5% on {day}. Yahoo reported {other} and SIP reported {v}."
            ));
        }
        if Some(day) == sec.price_date.as_deref() && Some(r) != sec.price.amount() {
            return Err("quote differs from daily raw SIP".into());
        }
        months.entry(day.get(..7).ok_or("month")?).or_insert(factor);
        if let Some((num, den)) = events.get(day) {
            factor = factor
                .checked_mul(*num)
                .and_then(|p| p.checked_div(*den))
                .filter(|f| *f > D::ZERO)
                .ok_or("factor overflow")?;
        }
    }
    let h = sec
        .price_history
        .as_ref()
        .filter(|h| {
            h.complete
                && !h.raw_monthly.is_empty()
                && h.raw_monthly.len() == h.split_adjusted_monthly.len()
        })
        .ok_or("monthly history incomplete")?;
    let completed: Vec<_> = months
        .keys()
        .copied()
        .filter(|m| Some(*m) < end.get(..7))
        .collect();
    let observed: Vec<_> = h
        .raw_monthly
        .iter()
        .map(|x| x.month.as_str())
        .filter(|m| Some(*m) >= start.get(..7))
        .collect();
    if completed != observed {
        return Err("missing, duplicate, or unexpected SIP month".into());
    }
    for (x, y) in h.raw_monthly.iter().zip(&h.split_adjusted_monthly) {
        if x.month.as_str() < start.get(..7).ok_or("month")? {
            continue;
        }
        if x.month != y.month
            || !months
                .get(x.month.as_str())
                .is_some_and(|f| compatible(x.close, y.close, *f))
        {
            return Err(format!("monthly factor mismatch {}", x.month));
        }
    }
    Ok(n)
}
fn capture(provider: &mut Provider, c: &mut Collector, r: Request) -> Result<Option<Value>> {
    let Some(i) = c.fetch(provider, &r)? else {
        return Ok(None);
    };
    Ok(serde_json::from_slice(&c.payload(i)?.bytes).ok())
}
pub(super) fn audit(
    provider: &mut Provider,
    c: &mut Collector,
    sec: &mut Security,
    from: &str,
    end: &str,
) -> Result<()> {
    let start = from.max(START);
    let t = sec.ticker.clone();
    if !t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || start >= end {
        return Ok(());
    }
    let Some((first, last)) = ds(start).ok().zip(ds(end).ok().and_then(|d| d.next_day())) else {
        return Ok(());
    };
    let unix = |d: time::Date| d.midnight().assume_utc().unix_timestamp().to_string();
    let y = capture(
        provider,
        c,
        Request {
            dataset: Dataset::Splits,
            subject: Some(format!("split_chart:{t}")),
            service: Service::Public(PublicFeed::Yahoo),
            endpoint: format!("v8/finance/chart/{t}"),
            query: vec![
                ("period1", unix(first)),
                ("period2", unix(last)),
                ("interval", "1d".into()),
                ("events", "splits".into()),
            ],
        },
    )?;
    let daily = |mode: &str| Request {
        dataset: Dataset::Prices,
        subject: Some(format!("split_daily:{mode}:{t}")),
        service: Service::Alpaca,
        endpoint: "v2/stocks/bars".into(),
        query: vec![
            ("symbols", t.clone()),
            ("timeframe", "1Day".into()),
            ("start", start.into()),
            ("end", end.into()),
            ("asof", end.into()),
            ("adjustment", mode.into()),
            ("feed", "sip".into()),
            ("currency", "USD".into()),
            ("limit", "10000".into()),
        ],
    };
    let raw = capture(provider, c, daily("raw"))?;
    let adj = capture(provider, c, daily("split"))?;
    let preliminary = |code: &str| {
        matches!(
            code,
            "free_split_history_incomplete" | "split_history_coverage_unverified"
        )
    };
    let result = if c.gaps.iter().any(|g| {
        g.dataset == Dataset::Splits
            && !preliminary(&g.code)
            && g.subject.as_ref().is_none_or(|s| s == &t)
    }) || sec.split_history_coverage.as_ref().is_none_or(|cov| {
        cov.source != "alpaca:corporate_actions"
            || cov.from_date.as_deref() != Some(from)
            || cov.through_date != end
    }) {
        Err("incomplete Alpaca actions".into())
    } else if let (Some(y), Some(raw), Some(adj)) = (y, raw, adj) {
        compare(sec, start, end, &y, &raw, &adj)
    } else {
        Err("daily split audit response missing or unreadable".into())
    };
    if let Err(detail) = &result {
        add_gap(
            &mut c.gaps,
            Some(&t),
            Dataset::Splits,
            "split_verification_failed",
            detail.clone(),
        )?;
    } else {
        c.gaps.retain(|g| {
            g.dataset != Dataset::Splits || g.subject.as_ref() != Some(&t) || !preliminary(&g.code)
        });
    }
    sec.split_history_coverage = Some(SplitHistoryCoverage {
        from_date: Some(start.into()),
        through_date: end.into(),
        source: SOURCE.into(),
        complete: result.is_ok(),
        limitation: result.err(),
    });
    Ok(())
}

// SEC conversion ratios are issuer evidence, not an ex-date calendar. A
// Friday context may describe the split effective at Monday's open.
fn sec_ratios(facts: &Value, start: &str, end: &str, sec: &Security) -> Check<Vec<Value>> {
    let Some(concept) =
        facts.pointer("/facts/us-gaap/StockholdersEquityNoteStockSplitConversionRatio1")
    else {
        return Ok(Vec::new());
    };
    let rows = concept
        .pointer("/units/pure")
        .and_then(Value::as_array)
        .ok_or("SEC conversion ratio units")?;
    let mut out = Vec::new();
    for row in rows {
        let day = row
            .get("end")
            .and_then(Value::as_str)
            .ok_or("SEC split context")?;
        let filed = row
            .get("filed")
            .and_then(Value::as_str)
            .ok_or("SEC split filing date")?;
        ds(day)?;
        ds(filed)?;
        if day < start || day > end || filed > end {
            continue;
        }
        let ratio = positive(row.get("val").ok_or("SEC split value")?)?;
        let mut matches = sec.splits.iter().filter(|e| {
            let aligned =
                day == e.date || calendar::last_session_before(&e.date).is_ok_and(|d| day == d);
            aligned
                && e.numerator
                    .amount()
                    .zip(e.denominator.amount())
                    .is_some_and(|(n, d)| check_ratio(n, d, ratio, D::ONE))
        });
        let hit = matches.next();
        let ok = hit.is_some() && matches.next().is_none();
        out.push(serde_json::json!({"context":day,"filed":filed,"accession":row.get("accn"),"ratio":ratio,"matched":ok,"trading_date":hit.filter(|_|ok).map(|s|&s.date)}));
    }
    Ok(out)
}

/// Apply issuer evidence before any split-dependent valuation is calculated.
/// Missing concepts do not establish an event-free history.
pub(super) fn apply_facts(collector: &mut Collector, sec: &mut Security, end: &str) -> Result<()> {
    let Some(start) = sec
        .split_history_coverage
        .as_ref()
        .filter(|c| c.complete && c.source == SOURCE)
        .and_then(|c| c.from_date.clone())
    else {
        return Ok(());
    };
    let facts = collector.issuer_facts(&sec.issuer_id)?;
    let check = facts
        .as_deref()
        .ok_or_else(|| "missing or ambiguous SEC Companyfacts receipt".to_owned())
        .and_then(|body| validate_facts(body, &start, end, sec))
        .and_then(|rows| {
            if rows
                .iter()
                .any(|r| r.get("matched").and_then(Value::as_bool) != Some(true))
            {
                Err("SEC split conversion ratio not uniquely matched to observed split".into())
            } else {
                Ok(())
            }
        });
    if let Err(detail) = check {
        if let Some(c) = &mut sec.split_history_coverage {
            c.complete = false;
            c.limitation = Some(detail.clone());
        }
        add_gap(
            &mut collector.gaps,
            Some(&sec.ticker),
            Dataset::Splits,
            "split_sec_review",
            detail,
        )?;
    }
    Ok(())
}
fn validate_facts(body: &[u8], start: &str, end: &str, sec: &Security) -> Check<Vec<Value>> {
    let facts: Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    if facts
        .get("cik")
        .and_then(Value::as_u64)
        .map(|id| format!("cik:{id:010}"))
        .as_ref()
        != Some(&sec.issuer_id)
        || !facts
            .pointer("/facts/us-gaap")
            .is_some_and(Value::is_object)
    {
        return Err("SEC facts issuer or taxonomy mismatch".into());
    }
    sec_ratios(&facts, start, end, sec)
}

pub(super) fn report(
    store: &crate::store::Store,
    s: &crate::model::Snapshot,
    sec: &Security,
    docs: &[&crate::model::PayloadRef],
) -> Check<Value> {
    use crate::model::AttemptState;
    use serde_json::json;
    let Some(c) = sec
        .split_history_coverage
        .as_ref()
        .filter(|c| c.source == SOURCE)
    else {
        return Ok(json!({"coverage":sec.split_history_coverage,"daily_replay":"not captured"}));
    };
    let start = c.from_date.as_deref().ok_or("no start")?;
    let mut hashes = BTreeMap::new();
    let mut read = |name: &str, source: &str, dataset: Dataset| -> Check<Value> {
        let subject = format!("{name}:{}", sec.ticker);
        let mut refs = s.payloads.iter().filter(|p| {
            p.subject.as_ref() == Some(&subject) && p.source == source && p.dataset == dataset
        });
        let p = refs.next().ok_or("missing split evidence")?;
        if refs.next().is_some()
            || !s.attempts.iter().any(|a| {
                a.state == AttemptState::Success
                    && a.dataset == dataset
                    && a.subject == p.subject
                    && a.source == source
                    && a.payload_hash.as_ref() == Some(&p.hash)
            })
        {
            return Err("unbound split evidence".into());
        }
        hashes.insert(name.to_owned(), p.hash.clone());
        serde_json::from_slice(&store.payload_bytes(&p.hash).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    };
    let chart = read(
        "split_chart",
        &format!("query1.finance.yahoo.com/v8/finance/chart/{}", sec.ticker),
        Dataset::Splits,
    )?;
    let raw = read("split_daily:raw", "alpaca:historical_sip", Dataset::Prices)?;
    let adj = read(
        "split_daily:split",
        "alpaca:historical_sip",
        Dataset::Prices,
    )?;
    let result = compare(sec, start, &s.as_of, &chart, &raw, &adj);
    let mut fact_refs = docs
        .iter()
        .filter(|p| p.dataset == Dataset::SecCompanyFacts);
    let p = fact_refs.next().ok_or("missing SEC facts")?;
    if fact_refs.next().is_some() {
        return Err("ambiguous SEC facts".into());
    }
    let body = store.payload_bytes(&p.hash).map_err(|e| e.to_string())?;
    let rows = validate_facts(&body, start, &s.as_of, sec)?;
    let conflict = rows
        .iter()
        .any(|r| r.get("matched").and_then(Value::as_bool) != Some(true));
    Ok(
        json!({"coverage":c,"session_count":result.as_ref().ok(),"error":result.as_ref().err(),
 "payloads":hashes,"sec_payload":p.hash,"sec_conversion_ratios":rows,"events":sec.splits,
 "verified":c.complete&&c.through_date==s.as_of&&result.is_ok()&&!conflict}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn reverse_ratios_are_directional_and_exact() {
        assert!(check_ratio(D::ONE, D::TEN, D::from(2), D::from(20)));
        assert!(!check_ratio(D::ONE, D::TEN, D::TEN, D::ONE));
        assert!(!check_ratio(D::ONE, D::ONE, D::ONE, D::ONE));
        assert!(!check_ratio(D::MAX, D::TEN, D::MAX, D::TEN));
    }
    #[test]
    fn mismatches_and_missing_actions_fail_both_directions() {
        let mut a = Events::new();
        a.insert("2020-08-31".into(), (D::from(4), D::ONE));
        assert!(agree(&a, &Events::new()).is_err());
        assert!(agree(&Events::new(), &a).is_err());
        let e = json!({"date":1598880600,"numerator":4,"denominator":1,"splitRatio":"4:1"});
        let single = json!({"events":{"splits":{"group":e}}});
        assert_eq!(yahoo_events(&single, &["2020-08-31"]).ok(), Some(a));
        assert!(yahoo_events(&single, &["2020-09-01"]).is_err());
        assert!(
            yahoo_events(
                &json!({"events":{"splits":{"first":e,"second":e}}}),
                &["2020-08-31"]
            )
            .is_err()
        );
        assert!(yahoo_events(&json!({"events":{"splits":null}}), &[]).is_err());
    }
    #[test]
    fn fractional_cents_and_bad_daily_pages() {
        assert!(compatible(D::new(10002, 2), D::new(2501, 2), D::from(4)));
        assert!(!compatible(D::new(10002, 2), D::new(2502, 2), D::from(4)));
        assert!(!compatible(D::ONE, D::new(1001, 3), D::ONE));
        assert!(bars(&json!({"bars":{"O":[1]},"next_page_token":"more"}), "O", 1).is_err());
        assert!(bars(&json!({"bars":{"O":[1]},"next_page_token":null}), "O", 2).is_err());
    }
}

#[cfg(test)]
mod interval_tests {
    use super::*;
    use crate::model::{MonthlyClose, Observation, PriceHistory, Provenance, Split};
    use serde_json::json;
    fn observed(n: i32) -> Observation {
        Observation::Value {
            amount: D::from(n),
            provenance: Provenance {
                payload_hash: "fixture".into(),
                source: "test".into(),
                location: String::new(),
                fiscal_period: None,
                unit: "USD_per_share".into(),
                retrieved_at: String::new(),
                transformations: Vec::new(),
            },
        }
    }
    fn example() -> Security {
        let month = MonthlyClose {
            month: "2020-08".into(),
            close: D::from(101),
        };
        Security {
            ticker: "TEST".into(),
            issuer_id: "cik:0000000001".into(),
            exchange: None,
            price: observed(102),
            price_date: Some("2020-09-01".into()),
            splits: vec![Split {
                date: "2020-08-31".into(),
                numerator: observed(4),
                denominator: observed(1),
            }],
            split_history_coverage: None,
            share_basis: None,
            share_basis_override: None,
            price_history: Some(PriceHistory {
                source: "test".into(),
                payload_hashes: Vec::new(),
                complete: true,
                raw_monthly: vec![month.clone()],
                split_adjusted_monthly: vec![month],
                daily_endpoints: Vec::new(),
            }),
        }
    }
    #[test]
    fn merged_sec_receipts_can_veto_otherwise_verified_split_coverage() -> Result<()> {
        use crate::sources::{entities::SecurityWork, free};
        for (ratio, complete) in [(4, true), (3, false)] {
            let mut sec = example();
            sec.split_history_coverage = Some(SplitHistoryCoverage {
                from_date: Some("2020-01-01".into()),
                through_date: "2020-12-31".into(),
                complete: true,
                source: SOURCE.into(),
                limitation: None,
            });
            let facts = json!({"cik":1,"facts":{"us-gaap":{
                "StockholdersEquityNoteStockSplitConversionRatio1":{"units":{"pure":[
                    {"val":ratio,"end":"2020-08-28","filed":"2020-10-30","accn":"abc"}
                ]}}
            }}});
            let mut issuer = Collector::new(1, None);
            issuer.record_preloaded(
                crate::model::RawPayload::new(
                    "sec/fixture",
                    Dataset::SecCompanyFacts,
                    Some(sec.issuer_id.clone()),
                    "2020-12-31T12:00:00Z",
                    serde_json::to_vec(&facts)?,
                )?,
                "SEC test",
            )?;
            let mut combined = Collector::new(1, None);
            combined.merge(issuer)?;
            let mut work = SecurityWork::new(sec);
            free::verify_splits(&mut combined, std::slice::from_mut(&mut work), "2020-12-31")?;
            if work
                .security
                .split_history_coverage
                .as_ref()
                .map(|c| c.complete)
                != Some(complete)
                || work.security.usd_price_per_share().is_some() != complete
                || combined
                    .gaps
                    .iter()
                    .any(|g| g.code == "split_sec_review" && g.subject.as_deref() == Some("TEST"))
                    == complete
            {
                return Err(crate::error::Error::Invalid(
                    "issuer split veto missing or spurious".into(),
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn day_before_action_and_month_end_have_different_bases() {
        let mut sec = example();
        let chart = json!({"chart":{"error":null,"result":[{
        "meta":{"symbol":"TEST","instrumentType":"EQUITY","currency":"USD","exchangeTimezoneName":"America/New_York"},
        "timestamp":[1598621400,1598880600,1598967000],
        "indicators":{"quote":[{"close":[100,101,102]}]},
        "events":{"splits":{"key":{"date":1598880600,"numerator":4,"denominator":1,"splitRatio":"4:1"}}}
        }]}});
        let series = |first: i32, middle: i32| json!({"bars":{"TEST":[{"t":"2020-08-28T04:00:00Z","c":first},{"t":"2020-08-31T04:00:00Z","c":middle},{"t":"2020-09-01T04:00:00Z","c":102}]},"next_page_token":null});
        let check = |s: &Security, a: Value| {
            compare(s, "2020-08-28", "2020-09-01", &chart, &series(400, 101), &a)
        };
        assert_eq!(check(&sec, series(100, 101)), Ok(3));
        assert!(check(&sec, series(100, 100)).is_err());
        assert!(check(&sec, series(400, 101)).is_err());
        sec.splits.clear();
        assert!(check(&sec, series(100, 101)).is_err());
    }
    #[test]
    fn sec_context_can_precede_trading_by_a_weekend_but_cannot_change_the_ratio() {
        let sec = example();
        let facts = |ratio: i32| json!({"cik":1,"facts":{"us-gaap":{"StockholdersEquityNoteStockSplitConversionRatio1":{"units":{"pure":[{"val":ratio,"end":"2020-08-28","filed":"2020-10-30","accn":"abc"}]}}}}});
        let matches = |ratio: i32| {
            sec_ratios(&facts(ratio), "2020-01-01", "2020-12-31", &sec)
                .ok()
                .and_then(|rows| rows.first()?.get("matched")?.as_bool())
        };
        assert_eq!(matches(4), Some(true));
        assert_eq!(matches(3), Some(false));
        assert_eq!(
            sec_ratios(&facts(4), "2020-01-01", "2020-09-30", &sec),
            Ok(vec![])
        );
    }
}
