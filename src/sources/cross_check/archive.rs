//! Bound comparisons to the verified issuer, accession, reporting period and
//! units. Report missing evidence, including where facts are derived.
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use super::{PublicReport, statements};
mod bridge;
use crate::{
    dossier::{
        ixbrl::parse_ixbrl,
        types::{FactKind, IxbrlDocument, XbrlPeriod},
    },
    error::{Error, Result},
    market_evidence_store::{PriceBasis, ProviderState, StoredCapture},
    model::{
        AttemptState, Dataset, Issuer, PayloadRef, RawPayload, SecAnnualRecord, SecFactState,
        SecFactValue, Security, Snapshot,
    },
    store::Store,
};

type Blockers = BTreeSet<String>;
const FIELDS: &[&str] = &[
    "revenue",
    "operatingIncome",
    "netIncome",
    "weightedAverageShsOutDil",
    "operatingCashFlow",
    "capitalExpenditure",
    "totalAssets",
    "totalLiabilities",
    "cashAndCashEquivalents",
    "totalStockholdersEquity",
    "totalCurrentAssets",
    "totalCurrentLiabilities",
    "totalDebt",
];

/// Build once per verified snapshot. Only successful, issuer-attributed
/// receipts participate. The input snapshot owns all document metadata.
pub struct ArchiveIndex<'a> {
    snapshot: &'a Snapshot,
    issuers: BTreeMap<&'a str, &'a Issuer>,
    securities: BTreeMap<&'a str, &'a Security>,
    documents: BTreeMap<&'a str, Vec<&'a PayloadRef>>,
}

impl<'a> ArchiveIndex<'a> {
    pub fn new(snapshot: &'a Snapshot) -> Self {
        let relevant = |d: &Dataset| {
            matches!(
                d,
                Dataset::AnnualReport
                    | Dataset::AnnualReportAmendment
                    | Dataset::SecCompanyFacts
                    | Dataset::SecFilingDetail
                    | Dataset::SecFilingBundle
            )
        };
        let successes = snapshot
            .attempts
            .iter()
            .filter(|a| a.state == AttemptState::Success && relevant(&a.dataset))
            .filter_map(|a| {
                Some((
                    a.subject.as_deref()?,
                    &a.dataset,
                    &a.source,
                    a.payload_hash.as_ref()?,
                ))
            })
            .collect::<BTreeSet<_>>();
        let mut documents = BTreeMap::<_, Vec<_>>::new();
        for p in &snapshot.payloads {
            if relevant(&p.dataset)
                && let Some(id) = p.subject.as_deref()
                && successes.contains(&(id, &p.dataset, &p.source, &p.hash))
            {
                documents.entry(id).or_default().push(p);
            }
        }
        Self {
            snapshot,
            documents,
            issuers: snapshot
                .issuers
                .iter()
                .map(|i| (i.id.as_str(), i))
                .collect(),
            securities: snapshot
                .securities
                .iter()
                .map(|s| (s.ticker.as_str(), s))
                .collect(),
        }
    }
}

fn annual_document<'a>(
    s: &Snapshot,
    docs: &[&'a PayloadRef],
    issuer: &Issuer,
    year: &SecAnnualRecord,
) -> Option<&'a PayloadRef> {
    let cik = issuer.cik.as_deref()?;
    let filing = issuer.filings.iter().find(|f| {
        f.accession == year.accession
            && f.filing_date == year.filing_date
            && f.filing_date <= s.as_of
            && f.form == year.form
    })?;
    let suffix = format!(
        "sec/Archives/edgar/data/{}/{}/{}",
        cik.trim_start_matches('0'),
        year.accession.replace('-', ""),
        filing.primary_document
    );
    let mut candidates = docs.iter().copied().filter(|p| {
        p.subject.as_deref() == Some(issuer.id.as_str())
            && matches!(
                p.dataset,
                Dataset::AnnualReport | Dataset::AnnualReportAmendment
            )
            && p.source.strip_prefix("synthetic:").unwrap_or(&p.source) == suffix
    });
    let p = candidates.next()?;
    candidates.all(|other| other.hash == p.hash).then_some(p)
}

fn legacy_instance(
    store: &Store,
    docs: &[&PayloadRef],
    issuer: &Issuer,
    year: &SecAnnualRecord,
) -> Result<Option<(Value, Result<IxbrlDocument>)>> {
    use crate::dossier::ixbrl;
    let Some(cik) = issuer.cik.as_deref() else {
        return Ok(None);
    };
    let acc = &year.accession;
    let Some(f) = issuer.filings.iter().find(|f| {
        f.accession == *acc
            && f.report_date.as_deref() == Some(year.period_end.as_str())
            && f.form == year.form
            && f.filing_date == year.filing_date
    }) else {
        return Ok(None);
    };
    let base = format!(
        "sec/Archives/edgar/data/{}/{}/{acc}",
        cik.trim_start_matches('0'),
        acc.replace('-', "")
    );
    let receipt = |dataset, suffix: &str| {
        let source = format!("{base}{suffix}");
        let mut matches = docs.iter().copied().filter(|p| {
            p.dataset == dataset && p.source == source && p.subject.as_ref() == Some(&issuer.id)
        });
        let first = matches.next()?;
        matches.all(|p| p.hash == first.hash).then_some(first)
    };
    let (Some(detail), Some(package)) = (
        receipt(Dataset::SecFilingDetail, "-index.json"),
        receipt(Dataset::SecFilingBundle, ".zip"),
    ) else {
        return Ok(None);
    };
    let Ok(data) = serde_json::from_slice::<Value>(&store.payload_bytes(&detail.hash)?) else {
        return Ok(None);
    };
    let Some(name) = ixbrl::instance_name(&data) else {
        return Ok(None);
    };
    let result = ixbrl::instance::from_bundle(&store.payload_bytes(&package.hash)?, &data, f, cik);
    Ok(Some((
        json!({"detail":detail,"package":package,"filename":name}),
        result,
    )))
}

fn additive_debt(tags: &[String]) -> bool {
    let mut names: Vec<_> = tags.iter().map(String::as_str).collect();
    names.sort_unstable();
    matches!(
        names.as_slice(),
        ["LongTermDebtCurrent", "LongTermDebtNoncurrent"]
            | [
                "CommercialPaper",
                "LongTermDebtCurrent",
                "LongTermDebtNoncurrent"
            ]
            | [
                "LongTermDebtCurrent",
                "LongTermDebtNoncurrent",
                "ShortTermBorrowings"
            ]
            | [
                "CommercialPaper",
                "LongTermDebtAndCapitalLeaseObligationsIncludingCurrentMaturities"
            ]
            | [
                "LongTermDebtAndCapitalLeaseObligationsIncludingCurrentMaturities",
                "ShortTermBorrowings"
            ]
    )
}

fn inline(
    doc: &IxbrlDocument,
    cik: &str,
    end: &str,
    field: &str,
    fact: &SecFactValue,
) -> Option<(Decimal, String)> {
    if doc.truncated
        || fact.locations.is_empty()
        || fact.state != SecFactState::Value
        || fact
            .locations
            .iter()
            .any(|p| !p.starts_with("/facts/us-gaap/"))
    {
        return None;
    }
    let tags = &fact.concepts;
    let physical_and_intangible = field == "capitalExpenditure"
        && fact.start_date.is_some()
        && matches!(tags.as_slice(), [a,b] if a=="PaymentsToAcquireIntangibleAssets" && b=="PaymentsToAcquirePropertyPlantAndEquipment");
    if field == "totalDebt"
        && let [tag] = tags.as_slice()
    {
        // A directly reported total is an instant, never a maturity component.
        if fact.start_date.is_some()
            || fact.unit != "USD"
            || !super::super::companyfacts::DIRECT_DEBT.contains(&tag.as_str())
        {
            return None;
        }
        return inline_concept(doc, cik, end, field, fact, tag);
    }
    if field == "totalDebt" || physical_and_intangible {
        // Reproduce only known additive mappings, never a total plus its components.
        if (!physical_and_intangible && (!additive_debt(tags) || fact.start_date.is_some()))
            || fact.unit != "USD"
        {
            return None;
        }
        let mut total = Decimal::ZERO;
        let mut ids = Vec::new();
        for tag in tags {
            let (n, id) = inline_concept(doc, cik, end, field, fact, tag)?;
            total = total.checked_add(n)?;
            ids.push(id);
        }
        return Some((total, ids.join(",")));
    }
    let [tag] = tags.as_slice() else {
        return None;
    };
    inline_concept(doc, cik, end, field, fact, tag)
}

fn inline_concept(
    doc: &IxbrlDocument,
    cik: &str,
    end: &str,
    field: &str,
    fact: &SecFactValue,
    tag: &str,
) -> Option<(Decimal, String)> {
    let path = format!("/facts/us-gaap/{tag}/units/{}/", fact.unit);
    if tag.is_empty() || !fact.locations.iter().any(|v| v.starts_with(&path)) {
        return None;
    }
    let unit = match fact.unit.as_str() {
        "USD" => "iso4217:USD",
        "shares" => "xbrli:shares",
        _ => return None,
    };
    let (amount, context) = consolidated(doc, cik, end, fact.start_date.as_deref(), tag, unit)?;
    let n = if field == "capitalExpenditure" {
        Decimal::ZERO.checked_sub(amount)?
    } else {
        amount
    };
    Some((n, context))
}

fn consolidated(
    doc: &IxbrlDocument,
    cik: &str,
    end: &str,
    start: Option<&str>,
    tag: &str,
    unit: &str,
) -> Option<(Decimal, String)> {
    if doc.truncated || cik.trim_start_matches('0').is_empty() {
        return None;
    }
    let mut found = Vec::new();
    for item in &doc.facts {
        if item.kind != FactKind::NonFraction || item.concept.strip_prefix("us-gaap:") != Some(tag)
        {
            continue;
        }
        let Some(ctx) = doc.contexts.get(&item.context_ref) else {
            continue;
        };
        if !ctx.dimensions.is_empty()
            || ctx.has_typed_dimension
            || !matches!(
                ctx.entity_scheme.as_str(),
                "http://www.sec.gov/CIK" | "https://www.sec.gov/CIK"
            )
            || ctx.entity_id.trim_start_matches('0') != cik.trim_start_matches('0')
        {
            continue;
        }
        match (&ctx.period, start) {
            (XbrlPeriod::Instant { date }, None) if date == end => {}
            (XbrlPeriod::Duration { start, end: date }, Some(from))
                if date == end && start == from => {}
            _ => continue,
        }
        if doc.units.get(item.unit_ref.as_ref()?)?.as_str() != unit {
            continue;
        }
        let n = item.amount?;
        found.push((n, ctx.id.as_str(), item.decimals.as_deref()));
    }
    precise_amount(&found)
}

// Compare duplicates within a single filing and context scope only. Do not
// apply any tolerance to comparisons between the provider and the SEC.
fn precise_amount(values: &[(Decimal, &str, Option<&str>)]) -> Option<(Decimal, String)> {
    let &(first, context, _) = values.first()?;
    if values.iter().all(|(n, _, _)| *n == first) {
        return Some((first, context.into()));
    }
    let mut levels = BTreeMap::new();
    for &(amount, id, declared) in values {
        let precision = match declared?.trim() {
            "INF" => i32::MAX,
            text => text
                .parse::<i32>()
                .ok()
                .filter(|v| (-18..=18).contains(v))?,
        };
        if let Some((prior, _)) = levels.insert(precision, (amount, id))
            && prior != amount
        {
            return None;
        }
    }
    let (_, &(best, id)) = levels.last_key_value()?;
    for (precision, (amount, _)) in levels {
        if precision == i32::MAX {
            continue;
        }
        let unit = if precision >= 0 {
            Decimal::new(1, u32::try_from(precision).ok()?)
        } else {
            Decimal::from(10_u64.checked_pow(precision.unsigned_abs())?)
        };
        let distance = amount.checked_sub(best)?.abs();
        if !amount.checked_rem(unit)?.is_zero() || distance.checked_mul(Decimal::TWO)? >= unit {
            return None;
        }
    }
    Some((best, id.to_owned()))
}

fn mapped_years(
    store: &Store,
    s: &Snapshot,
    issuer: &Issuer,
    docs: &[&PayloadRef],
) -> Result<Vec<SecAnnualRecord>> {
    let Some(cik) = issuer.cik.as_deref() else {
        return Ok(vec![]);
    };
    let mut candidates = docs.iter().copied().filter(|p| {
        p.dataset == Dataset::SecCompanyFacts && p.subject.as_deref() == Some(issuer.id.as_str())
    });
    let Some(p) = candidates.next() else {
        return Ok(vec![]);
    };
    if candidates.any(|other| other.hash != p.hash) {
        return Err(Error::Integrity(
            "conflicting Company Facts payloads".into(),
        ));
    }
    let payload = RawPayload {
        reference: p.clone(),
        bytes: store.payload_bytes(&p.hash)?,
    };
    Ok(
        super::super::map_companyfacts_annual(&payload, cik, &issuer.filings, &s.as_of)?
            .sec_annuals,
    )
}

fn financials(
    store: &Store,
    docs: &[&PayloadRef],
    s: &Snapshot,
    issuer: &Issuer,
    public: Option<&PublicReport>,
    blockers: &mut Blockers,
) -> Result<Vec<Value>> {
    let sec_basis = s.financial_basis.is_some();
    let mapped;
    let years = if sec_basis {
        &issuer.sec_annuals
    } else {
        mapped = mapped_years(store, s, issuer, docs)?;
        &mapped
    };
    let mut periods: BTreeSet<&str> = if sec_basis {
        years.iter().map(|y| y.period_end.as_str()).collect()
    } else {
        issuer
            .annuals
            .iter()
            .map(|y| y.period_end.as_str())
            .collect()
    };
    periods.extend(issuer.annuals.iter().map(|a| a.period_end.as_str()));
    if let Some(feed) = public {
        periods.extend(feed.nasdaq_annuals.iter().map(|y| y.period_end.as_str()));
    }
    if periods.is_empty() {
        blockers.insert("snapshot annuals unavailable".into());
    }
    if years.is_empty() {
        blockers.insert("SEC annuals unavailable".into());
    }
    let mut results = Vec::new();
    for end in periods.into_iter().rev() {
        let mut candidates = years
            .iter()
            .filter(|y| y.period_end == end && y.period_end <= s.as_of && y.filing_date <= s.as_of);
        let sec = candidates.next();
        if candidates.next().is_some() {
            return Err(Error::Integrity("duplicate SEC period".into()));
        }
        let feed = issuer
            .annuals
            .iter()
            .find(|y| y.period_end == end && y.period_end <= s.as_of && y.currency == "USD");
        let reference = sec.and_then(|y| annual_document(s, docs, issuer, y));
        let document = reference
            .map(|r| store.payload_bytes(&r.hash))
            .transpose()?
            .map(|body| parse_ixbrl(&body));
        let legacy = if reference.is_some()
            && document
                .as_ref()
                .is_some_and(|d| d.as_ref().is_ok_and(|v| v.facts.is_empty() && !v.truncated))
            && let Some(year) = sec
        {
            legacy_instance(store, docs, issuer, year)?
        } else {
            None
        };
        let chosen = legacy.as_ref().map(|(_, d)| d).or(document.as_ref());
        let doc = chosen.and_then(|d| d.as_ref().ok());
        let sec_field = |name: &str| sec.filter(|y| y.currency == "USD")?.fields.get(name);
        // Immutable old snapshots can still carry a single short-term
        // component as debt. Preserve the raw evidence, exclude it from ratios.
        let partial_debt = sec_field("totalDebt").is_some_and(|f| {
            matches!(f.concepts.as_slice(), [tag] if matches!(tag.as_str(),
                "CommercialPaper"|"ShortTermBorrowings"|"DebtCurrent"|"LongTermDebtCurrent"|"LongTermDebtNoncurrent"|"LongTermDebtAndCapitalLeaseObligationsCurrent"|"LongTermDebtAndCapitalLeaseObligations"))
        });
        if partial_debt {
            blockers.insert(format!(
                "{end} partial debt disclosure cannot establish total debt"
            ));
        }
        let sec_amount = |name: &str| {
            if name == "totalDebt" && partial_debt {
                return None;
            }
            sec_field(name)
                .filter(|f| {
                    f.state == SecFactState::Value
                        && f.unit
                            == if name == "weightedAverageShsOutDil" {
                                "shares"
                            } else {
                                "USD"
                            }
                })?
                .amount
        };
        let primary = |name: &str| {
            if sec_basis {
                sec_amount(name)
            } else {
                feed?.fields.get(name)?.amount()
            }
        };
        let mut fields = BTreeMap::new();
        for &field in FIELDS {
            let fact = sec_field(field);
            let inline_value = doc
                .zip(fact)
                .and_then(|(doc, f)| inline(doc, issuer.cik.as_deref()?, end, field, f));
            let amount = primary(field);
            let provider = feed
                .and_then(|r| r.fields.get(field))
                .and_then(|v| v.amount());
            let provider_check = feed.map(|_| statements::equality(provider, sec_amount(field)));
            if sec_basis
                && let Some(check) = provider_check
                && check != "matched"
            {
                blockers.insert(format!("{end} {check} provider vs SEC"));
            }
            let comparator = if sec_basis {
                inline_value.as_ref().map(|v| v.0)
            } else {
                sec_amount(field)
            };
            let status = if fact.is_some_and(|f| f.state == SecFactState::Conflict)
                || inline_value
                    .as_ref()
                    .zip(sec_amount(field))
                    .is_some_and(|(v, n)| v.0 != n)
            {
                "conflict"
            } else {
                statements::equality(amount, comparator)
            };
            if status != "matched" {
                blockers.insert(format!("{end} {status} annual fields"));
            }
            let bridge = if provider_check == Some("conflict")
                && inline_value.as_ref().map(|v| v.0) == sec_amount(field)
            {
                doc.zip(fact).zip(feed).and_then(|((doc, f), row)| {
                    bridge::explain(doc, issuer.cik.as_deref()?, end, field, f, row)
                })
            } else {
                None
            };
            fields.insert(field,json!({"bridge":bridge,"status":status,"snapshot":amount,"sec":sec_amount(field),
                "provider":provider,"provider_vs_sec":provider_check,"inline":inline_value.as_ref().filter(|_|legacy.is_none()),"standalone":inline_value.as_ref().filter(|_|legacy.is_some()),"unit":fact.map(|f|&f.unit),"concepts":fact.map(|f|&f.concepts),
                "locations":fact.map(|f|&f.locations),"reason":if field=="totalDebt" && partial_debt {Some("partial debt disclosure cannot establish total debt")}else{fact.and_then(|f|f.reason.as_deref())}}));
        }
        let arithmetic =
            feed.map(|row| statements::feed_checks(|key| row.fields.get(key)?.amount()));
        if let Some(checks) = &arithmetic {
            for (name, status) in checks {
                if *status != "matched" {
                    blockers.insert(format!("{end} provider {name} {status}"));
                }
            }
        }
        let ratios = statements::ratios(primary);
        let mut comparison = BTreeMap::new();
        let mut display_scopes = Vec::new();
        if let Some(annual) =
            public.and_then(|p| p.nasdaq_annuals.iter().find(|a| a.period_end == end))
        {
            if let (Some(doc), Some(cik), Some(year)) = (doc, issuer.cik.as_deref(), sec) {
                display_scopes = bridge::display_scopes(doc, cik, year, annual);
            }
            for (key, value) in &ratios {
                let status =
                    statements::equality(*value, annual.ratios.get(key).copied().flatten());
                if status != "matched" {
                    blockers.insert(format!("{end} {status} Nasdaq ratios"));
                }
                comparison.insert(key, status);
            }
        }
        results.push(json!({"period_end":end,"accession":sec.map(|y|&y.accession),
            "companyfacts_sha256":sec.map(|y|&y.payload_hash),"filing":reference,
            "standalone_source":legacy.as_ref().map(|(source,_)|source),
            "filing_parse_error":chosen.and_then(|d|d.as_ref().err()).map(ToString::to_string),
            "fields":fields,"provider_arithmetic":arithmetic,"ratios":ratios,"nasdaq_ratio_checks":comparison,"nasdaq_scope_checks":display_scopes}));
    }
    Ok(results)
}

fn session_close(security: &Security, as_of: &str) -> Option<Decimal> {
    // Same-session comparisons do not require a historical split conversion.
    security.price.amount().filter(|n| {
        *n > Decimal::ZERO
            && security.price_unit() == Some("USD_per_share")
            && security.price_date.as_deref() == Some(as_of)
            && crate::calendar::price_age(as_of, as_of).is_ok()
    })
}

/// Each provider is checked separately. Preserve exact differences even if
/// two decimal strings round to the same cent.
pub fn receipt_checks(
    receipt: &StoredCapture,
    snapshot: Option<&Snapshot>,
    public: Option<&PublicReport>,
    blockers: &mut Blockers,
) -> Result<Vec<Value>> {
    receipt_checks_with_quote(
        receipt,
        snapshot,
        public.map(|p| (p.ticker.as_str(), p.as_of.as_str(), p.nasdaq_close_last)),
        blockers,
    )
}

/// Compare using the frozen public quote, including when no display price was available.
pub fn receipt_checks_with_quote(
    receipt: &StoredCapture,
    snapshot: Option<&Snapshot>,
    public: Option<(&str, &str, Option<Decimal>)>,
    blockers: &mut Blockers,
) -> Result<Vec<Value>> {
    let capture = &receipt.capture;
    if public.is_some_and(|(ticker, date, _)| ticker != capture.symbol || date != capture.as_of)
        || snapshot.is_some_and(|s| s.as_of != capture.as_of)
    {
        return Err(Error::Invalid("market receipt scope mismatch".into()));
    }
    let security = snapshot
        .map(|s| {
            s.securities
                .iter()
                .find(|sec| sec.ticker == capture.symbol)
                .ok_or_else(|| Error::NotFound("receipt ticker not in snapshot".into()))
        })
        .transpose()?;
    let mut rows = Vec::new();
    for provider in &capture.providers {
        let price = match provider.prices.as_slice() {
            [row]
                if provider.state == ProviderState::Success
                    && row.date == capture.as_of
                    && row.request_symbol == capture.symbol
                    && row.currency.as_deref() == Some("USD")
                    && row.raw_usd_close_usable
                    && row.basis == PriceBasis::Raw =>
            {
                row.close.filter(|v| *v > Decimal::ZERO)
            }
            _ => None,
        };
        let frozen =
            security.map(|sec| statements::equality(session_close(sec, &capture.as_of), price));
        let nasdaq = public.map(|(_, _, quote)| statements::equality(quote, price));
        if price.is_none()
            || [frozen, nasdaq]
                .into_iter()
                .flatten()
                .any(|v| v != "matched")
            || !provider.conflicts.is_empty()
        {
            blockers.insert(format!(
                "{} price or event review required",
                provider.provider
            ));
        }
        let mut events = BTreeMap::new();
        if let Some(sec) = security {
            for split in &provider.splits {
                let matching = sec.splits.iter().find(|s| s.date == split.date);
                let result = match matching
                    .and_then(|s| s.numerator.amount().zip(s.denominator.amount()))
                {
                    Some((a, b)) if a > Decimal::ZERO && b > Decimal::ZERO => statements::equality(
                        a.checked_mul(split.denominator),
                        b.checked_mul(split.numerator),
                    ),
                    _ => "unavailable",
                };
                events.insert(&split.date, result);
            }
            for split in &sec.splits {
                if split.date >= capture.from_date && split.date <= capture.as_of {
                    events.entry(&split.date).or_insert("unavailable");
                }
            }
            if events.values().any(|s| *s != "matched") {
                blockers.insert(format!("{} split review required", provider.provider));
            }
        }
        rows.push(json!({"provider":provider.provider,"state":provider.state,"snapshot_close_comparison":frozen,
            "nasdaq_display_comparison":nasdaq,"raw_usd_close":price,"snapshot_event_checks":events,
            "splits":provider.splits,"coverage":provider.coverage,"conflicts":provider.conflicts,"gaps":provider.gaps}));
    }
    Ok(rows)
}

pub fn archived_checks(
    store: &Store,
    index: &ArchiveIndex<'_>,
    ticker: &str,
    public: Option<&PublicReport>,
    blockers: &mut Blockers,
) -> Result<Value> {
    let s = index.snapshot;
    let security = index
        .securities
        .get(ticker)
        .ok_or_else(|| Error::NotFound("ticker not in snapshot".into()))?;
    let issuer = index
        .issuers
        .get(security.issuer_id.as_str())
        .ok_or_else(|| Error::Integrity("issuer missing".into()))?;
    let docs = index
        .documents
        .get(issuer.id.as_str())
        .map_or(&[][..], Vec::as_slice);
    let close = session_close(security, &s.as_of);
    if close.is_none() {
        blockers.insert("snapshot exact USD close unavailable".into());
    }
    if !security
        .split_history_coverage
        .as_ref()
        .is_some_and(|c| c.complete && c.through_date >= s.as_of)
    {
        blockers.insert("snapshot split coverage unverified".into());
    }
    let split_audit = super::super::split_audit::report(store, s, security, docs).unwrap_or_else(
        |e| json!({"verified":false,"error":e,"coverage":security.split_history_coverage}),
    );
    if split_audit.get("verified").and_then(Value::as_bool) == Some(false) {
        blockers.insert("split evidence failed independent replay or SEC ratio review".into());
    }
    let price_check = public.map(|p| statements::equality(close, p.nasdaq_close_last));
    if price_check.is_some_and(|state| state != "matched") {
        blockers.insert("Nasdaq close needs review".into());
    }
    let annuals = match financials(store, docs, s, issuer, public, blockers) {
        Ok(years) => years,
        Err(Error::Source(reason)) => {
            blockers.insert(format!("annual evidence unavailable: {reason}"));
            vec![]
        }
        Err(error) => return Err(error),
    };
    let mut macro_checks = BTreeMap::new();
    if let Some(report) = public {
        if report.ticker != ticker || report.as_of != s.as_of {
            return Err(Error::Invalid("public report scope mismatch".into()));
        }
        for check in &report.macro_checks {
            let frozen = s
                .macro_series
                .iter()
                .find(|series| series.series_id == check.series)
                .and_then(|series| {
                    series
                        .observations
                        .iter()
                        .find(|row| Some(&row.date) == check.latest_date.as_ref())
                })
                .and_then(|row| match &row.value {
                    crate::model::Observation::Value { amount, provenance }
                        if provenance.unit == check.unit =>
                    {
                        Some(*amount)
                    }
                    _ => None,
                });
            let status = statements::equality(frozen, check.latest_value);
            if status != "matched" {
                blockers.insert(format!("{} {status} snapshot vs FRED", check.series));
            }
            macro_checks.insert(&check.series,json!({"date":check.latest_date,"snapshot":frozen,"public":check.latest_value,"status":status}));
        }
    }
    Ok(
        json!({"mode":s.mode,"issuer":issuer.id,"name":issuer.name,"exact_usd_close":close,"split_audit":split_audit,
        "nasdaq_display_comparison":price_check,
        "financial_comparison":if s.financial_basis.is_some() {"SEC mapping vs filing text"}else{"provider vs SEC mapping"},
        "annuals":annuals,"snapshot_vs_fred":macro_checks}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_rounding_is_order_independent_and_rejects_ties() {
        let fine = (Decimal::from(6693000000_i64), "fine", Some("-6"));
        let coarse = (Decimal::from(6700000000_i64), "coarse", Some("-8"));
        for values in [[fine, coarse], [coarse, fine]] {
            assert_eq!(precise_amount(&values), Some((fine.0, "fine".into())));
        }
        for bad in [
            (coarse.0, "same", Some("-6")),
            (coarse.0, "missing", None),
            (coarse.0, "excess", Some("-9999")),
            (Decimal::from(6650000000_i64), "tie", Some("-6")),
            (Decimal::from(6693100000_i64), "off grid", Some("-6")),
        ] {
            assert!(precise_amount(&[fine, coarse, bad]).is_none());
        }
        assert!(
            precise_amount(&[(Decimal::from(6650000000_i64), "tie", Some("-6")), coarse]).is_none()
        );
    }

    #[test]
    fn direct_debt_requires_a_consolidated_usd_instant_and_an_aggregate() -> Result<()> {
        for tag in [
            "DebtLongtermAndShorttermCombinedAmount",
            "DebtAndCapitalLeaseObligations",
            "LongTermDebtNoncurrent",
            "CommercialPaper",
            "ShortTermBorrowings",
            "LongTermDebtCurrent",
        ] {
            let text = format!(
                r#"<html xmlns:i="http://www.xbrl.org/2003/instance" xmlns:d="http://xbrl.org/2006/xbrldi">
            <i:context id="fy"><i:entity><i:identifier scheme="http://www.sec.gov/CIK">123</i:identifier></i:entity>
            <i:period><i:instant>2025-12-31</i:instant></i:period></i:context>
            <i:unit id="usd"><i:measure>iso4217:USD</i:measure></i:unit>
            <ix:nonFraction name="us-gaap:{tag}" contextRef="fy" unitRef="usd">13</ix:nonFraction></html>"#
            );
            let mut fact = SecFactValue {
                amount: Some(Decimal::from(13)),
                state: SecFactState::Value,
                concepts: vec![tag.into()],
                unit: "USD".into(),
                locations: vec![format!("/facts/us-gaap/{tag}/units/USD/0")],
                start_date: None,
                reason: None,
                transformations: vec![],
            };
            let check = |xml: &str, fact: &SecFactValue| -> Result<_> {
                Ok(inline(
                    &parse_ixbrl(xml.as_bytes())?,
                    "123",
                    "2025-12-31",
                    "totalDebt",
                    fact,
                ))
            };
            let expected = matches!(
                tag,
                "DebtLongtermAndShorttermCombinedAmount" | "DebtAndCapitalLeaseObligations"
            )
            .then(|| (Decimal::from(13), "fy".to_owned()));
            if check(&text, &fact)? != expected {
                return Err(Error::Invalid(format!("wrong total debt for {tag}")));
            }
            for member in [
                r#"<d:explicitMember dimension="abc:Axis">abc:Member</d:explicitMember>"#,
                r#"<d:typedMember dimension="abc:Axis"/>"#,
            ] {
                let segment = text.replace(
                    "</i:entity>",
                    &format!("<i:segment>{member}</i:segment></i:entity>"),
                );
                if check(&segment, &fact)?.is_some() {
                    return Err(Error::Invalid("segment was consolidated".into()));
                }
            }
            fact.start_date = Some("2025-01-01".into());
            if check(&text, &fact)?.is_some() {
                return Err(Error::Invalid("duration debt accepted".into()));
            }
        }
        Ok(())
    }

    #[test]
    fn debt_never_combines_overlapping_aggregates() {
        let mut tags = vec![
            "LongTermDebtCurrent".into(),
            "LongTermDebtNoncurrent".into(),
        ];
        assert!(additive_debt(&tags));
        tags.push("CommercialPaper".into());
        assert!(additive_debt(&tags));
        tags.push("ShortTermBorrowings".into());
        assert!(!additive_debt(&tags));
        assert!(!additive_debt(&[
            "LongTermDebtCurrent".into(),
            "LongTermDebtCurrent".into()
        ]));
    }

    #[test]
    fn filing_comparison_requires_exact_context_and_unambiguous_rows() -> Result<()> {
        let text = r#"<html>
        <xbrli:context id="fy"><xbrli:entity><xbrli:identifier scheme="http://www.sec.gov/CIK">0000000123</xbrli:identifier></xbrli:entity>
        <xbrli:period><xbrli:startDate>2025-01-01</xbrli:startDate><xbrli:endDate>2025-12-31</xbrli:endDate></xbrli:period></xbrli:context>
        <xbrli:unit id="usd"><xbrli:measure>iso4217:USD</xbrli:measure></xbrli:unit>
        <ix:nonFraction name="us-gaap:Revenues" contextRef="fy" unitRef="usd" scale="3">13</ix:nonFraction>
        </html>"#;
        let fact = SecFactValue {
            amount: Some(Decimal::from(13000)),
            state: SecFactState::Value,
            concepts: vec!["Revenues".into()],
            unit: "USD".into(),
            locations: vec!["/facts/us-gaap/Revenues/units/USD/0".into()],
            start_date: Some("2025-01-01".into()),
            reason: None,
            transformations: vec![],
        };
        let mut doc = parse_ixbrl(text.as_bytes())?;
        let read = |doc: &IxbrlDocument| inline(doc, "123", "2025-12-31", "revenue", &fact);
        assert_eq!(read(&doc), Some((Decimal::from(13000), "fy".into())));
        assert_eq!(inline(&doc, "124", "2025-12-31", "revenue", &fact), None);
        for invalid in [
            text.replace("2025-01-01","2025-04-01"),
            text.replace("iso4217:USD","iso4217:EUR"),
            text.replace("<xbrli:period>","<xbrldi:typedMember/><xbrli:period>"),
            text.replace("</html>",r#"<ix:nonFraction name="us-gaap:Revenues" contextRef="fy" unitRef="usd">12</ix:nonFraction></html>"#),
        ] {assert_eq!(read(&parse_ixbrl(invalid.as_bytes())?),None);}
        doc.truncated = true;
        assert_eq!(read(&doc), None);
        Ok(())
    }
}
