//! XBRL's entity identifier can be the parent even for a subsidiary. Require
//! explicit, one-to-one legal-entity bindings from *both* SEC representations.
use super::{Objects, Result, Row};
use rust_decimal::Decimal;
use screener::dossier::types::{IxbrlDocument, XbrlContext, XbrlPeriod};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Scope {
    host: String,
    axis: Option<String>,
    member: Option<String>,
}
fn scope(ctx: &XbrlContext) -> Option<Scope> {
    if ctx.has_typed_dimension
        || !matches!(
            ctx.entity_scheme.as_str(),
            "http://www.sec.gov/CIK" | "https://www.sec.gov/CIK"
        )
    {
        return None;
    }
    let member = match ctx.dimensions.as_slice() {
        [] => None,
        [dim]
            if matches!(
                dim.axis.as_str(),
                "dei:LegalEntityAxis" | "srt:ConsolidatedEntitiesAxis"
            ) && !dim.member.trim().is_empty() =>
        {
            Some(dim.member.clone())
        }
        _ => return None,
    };
    Some(Scope {
        host: ctx.entity_id.clone(),
        axis: ctx.dimensions.first().map(|d| d.axis.clone()),
        member,
    })
}
fn end(ctx: &XbrlContext) -> Option<&str> {
    match &ctx.period {
        XbrlPeriod::Duration { end, .. } | XbrlPeriod::Instant { date: end } => Some(end),
        XbrlPeriod::Forever => None,
    }
}

fn bindings(
    doc: &IxbrlDocument,
    filers: &BTreeSet<String>,
    period: &str,
) -> Option<BTreeMap<String, Scope>> {
    if doc.truncated {
        return None;
    }
    let mut scopes = BTreeMap::new();
    let mut reverse = BTreeMap::new();
    let mut labels = BTreeMap::new();
    for fact in doc
        .facts
        .iter()
        .filter(|f| f.concept == "dei:EntityCentralIndexKey")
    {
        let cik = fact.text.trim().to_string();
        let ctx = doc.contexts.get(&fact.context_ref)?;
        let key = scope(ctx)?;
        // SEC quarterly tables omit member namespace prefixes. Refuse
        // collisions even when the full XML QNames are different.
        if let Some(member) = &key.member {
            let (prefix, local) = member.split_once(':')?;
            if prefix.is_empty()
                || local.is_empty()
                || labels
                    .insert(local.to_owned(), cik.clone())
                    .is_some_and(|prev| prev != cik)
            {
                return None;
            }
        }
        if fact.nil
            || !filers.contains(&cik)
            || !filers.contains(&key.host)
            || end(ctx) != Some(period)
            || (key.member.is_none() && key.host != cik)
            || scopes
                .insert(cik.clone(), key.clone())
                .is_some_and(|prev| prev != key)
            || reverse
                .insert(key, cik.clone())
                .is_some_and(|prev| prev != cik)
        {
            return None;
        }
    }
    if !scopes.keys().eq(filers.iter())
        || scopes.values().any(|key| {
            !scopes
                .get(&key.host)
                .is_some_and(|base| base.member.is_none())
        })
    {
        return None;
    }
    Some(scopes)
}

fn non_nil_values<'a>(doc: &'a IxbrlDocument, concept: &str) -> BTreeSet<&'a str> {
    doc.facts
        .iter()
        .filter(|f| f.concept == concept && !f.nil)
        .map(|f| f.text.trim())
        .collect()
}
// Require identical (amount, declared precision) sets on both sides.
// A rounded duplicate must agree strictly inside half its reporting unit.
// Equal precision disagreements, ties, unparsed values and overflow fail closed.
pub(super) type Amounts<'a> = BTreeSet<(Option<Decimal>, Option<&'a str>)>;
pub(super) fn precise(values: &Amounts<'_>) -> Option<Decimal> {
    let Some((Some(first), _)) = values.first() else {
        return None;
    };
    if values.iter().all(|(n, _)| n.as_ref() == Some(first)) {
        return Some(*first);
    }
    let mut precision = BTreeMap::new();
    for (value, places) in values {
        let (Some(n), Some(d)) = (value, places) else {
            return None;
        };
        let places = if *d == "INF" {
            i32::MAX
        } else {
            let Ok(d) = d.parse::<i32>() else {
                return None;
            };
            if !(-18..=18).contains(&d) {
                return None;
            }
            d
        };
        if precision.insert(places, *n).is_some() {
            return None;
        }
    }
    let (_, fine) = precision.pop_last()?;
    precision
        .into_iter()
        .all(|(d, coarse)| {
            let Some(delta) = fine
                .checked_sub(coarse)
                .and_then(|n| n.abs().checked_mul(Decimal::TWO))
            else {
                return false;
            };
            let Some(power) = 10u64.checked_pow(d.unsigned_abs()).map(Decimal::from) else {
                return false;
            };
            if d < 0 {
                coarse.checked_rem(power) == Some(Decimal::ZERO) && delta < power
            } else {
                coarse
                    .checked_mul(power)
                    .is_some_and(|n| n.fract().is_zero())
                    && delta.checked_mul(power).is_some_and(|v| v < Decimal::ONE)
            }
        })
        .then_some(fine)
}

type Measurements<'a> = BTreeMap<(&'a str, &'a str, &'a str), Amounts<'a>>;
fn measurements<'a>(doc: &'a IxbrlDocument, owner: &Scope) -> Measurements<'a> {
    let mut values = Measurements::new();
    for f in doc
        .facts
        .iter()
        .filter(|f| f.concept.starts_with("us-gaap:") && !f.nil)
    {
        let (Some(ctx), Some(id)) = (doc.contexts.get(&f.context_ref), &f.unit_ref) else {
            continue;
        };
        if scope(ctx).as_ref() != Some(owner) {
            continue;
        }
        let unit = doc.units.get(id).map_or("", String::as_str);
        values
            .entry((&f.concept, &f.context_ref, unit))
            .or_default()
            .insert((f.amount, f.decimals.as_deref()));
    }
    values
}

// A co-filer may have no separate DEI cover or a conflicting member.
// Isolate only the explicit undimensioned host. The caller also requires
// exact agreement with SEC quarterly balances before using this scope.
fn retain_host(doc: &mut IxbrlDocument, cik: &str) {
    doc.contexts
        .retain(|_, c| c.entity_id == cik && scope(c).is_some_and(|s| s.member.is_none()));
    doc.facts
        .retain(|f| doc.contexts.contains_key(&f.context_ref));
}

pub(super) fn corroborate(
    row: &Row,
    filers: &BTreeSet<String>,
    inline: Option<&IxbrlDocument>,
    mut xml: IxbrlDocument,
    store: &Objects<'_>,
    check_single: bool,
) -> Result<Value> {
    let period = row
        .indexed_period
        .as_deref()
        .ok_or("missing report period")?;
    let periods = non_nil_values(&xml, "dei:DocumentPeriodEndDate");
    let forms = non_nil_values(&xml, "dei:DocumentType");
    let amendments = non_nil_values(&xml, "dei:AmendmentFlag");
    let expected = if row.form.ends_with("/A") {
        "true"
    } else {
        "false"
    };
    let form_ok = forms == BTreeSet::from([row.form.as_str()]);
    let date_ok = periods == BTreeSet::from([period]);
    let flag_ok = amendments == BTreeSet::from([expected]);
    let mapping = bindings(&xml, filers, period);
    if mapping.is_none()
        && (filers.len() > 1 || check_single)
        && let Some(source) = inline
    {
        let mut left = source.clone();
        let mut right = xml.clone();
        retain_host(&mut left, &row.cik);
        retain_host(&mut right, &row.cik);
        let host_ids = BTreeSet::from([row.cik.clone()]);
        if bindings(&left, &host_ids, period).is_some()
            && bindings(&right, &host_ids, period).is_some()
            && form_ok
            && date_ok
            && flag_ok
        {
            let mut narrowed = corroborate(row, &host_ids, Some(&left), right, store, true)?;
            narrowed
                .as_object_mut()
                .ok_or("evidence is not an object")?
                .insert("host_only".into(), json!(true));
            return Ok(narrowed);
        }
    }
    let cover = |concept: &str| {
        xml.facts.iter().filter(|f| f.concept == concept).all(|f| {
            !f.nil
                && xml.contexts.get(&f.context_ref).is_some_and(|ctx| {
                    scope(ctx).is_some_and(|s| {
                        mapping
                            .as_ref()
                            .is_some_and(|m| m.values().any(|k| k == &s))
                    }) && filers.contains(&ctx.entity_id)
                        && end(ctx) == Some(period)
                })
        })
    };
    let controls = form_ok
        && date_ok
        && flag_ok
        && [
            "dei:DocumentType",
            "dei:DocumentPeriodEndDate",
            "dei:AmendmentFlag",
        ]
        .into_iter()
        .all(cover);
    let mut proof = json!({"kind":"extracted_xml","document_types":forms,"periods":periods,"amendment_flags":amendments,
        "cover_consistent":controls,"attributed":false});
    let Some(bindings_xml) = mapping else {
        return Ok(proof);
    };
    let Some(owner) = bindings_xml.get(&row.cik) else {
        return Ok(proof);
    };
    let fields = proof.as_object_mut().ok_or("evidence object")?;
    fields.insert("xml_identity".into(), json!(true));
    if filers.len() < 2 && !check_single {
        return Ok(proof);
    }
    let Some(source) = inline else {
        return Ok(proof);
    };
    if bindings(source, filers, period).as_ref() != Some(&bindings_xml) {
        return Ok(proof);
    }
    // Isolate undimensioned parent facts or exactly one legal entity member.
    // Never copy geographic, segment, other member or typed totals to a filer.
    xml.contexts
        .retain(|_, ctx| scope(ctx).as_ref() == Some(owner));
    xml.facts
        .retain(|fact| xml.contexts.contains_key(&fact.context_ref));
    let mut matched = 0usize;
    let mut conflicts = 0usize;
    let mut numeric = 0usize;
    let mut period_end = 0usize;
    let values = measurements(source, owner);
    let extracted = measurements(&xml, owner);
    let unmatched = values
        .keys()
        .filter(|k| !extracted.contains_key(*k))
        .count();
    let mut rounded = 0usize;
    for f in xml
        .facts
        .iter()
        .filter(|f| f.concept.starts_with("us-gaap:") && !f.nil && f.unit_ref.is_some())
    {
        numeric = numeric.saturating_add(1);
        let Some(ctx) = xml.contexts.get(&f.context_ref) else {
            continue;
        };
        let Some(unit) = f.unit_ref.as_ref().and_then(|u| xml.units.get(u)) else {
            continue;
        };
        let key = (f.concept.as_str(), f.context_ref.as_str(), unit.as_str());
        let Some(numbers) = values.get(&key) else {
            continue;
        };
        if source.contexts.get(&f.context_ref) != Some(ctx)
            || extracted.get(&key) != Some(numbers)
            || precise(numbers).is_none()
        {
            conflicts = conflicts.saturating_add(1);
            continue;
        }
        if numbers.len() > 1 {
            rounded = rounded.saturating_add(1);
        }
        matched = matched.saturating_add(1);
        if end(ctx) == Some(period) {
            period_end = period_end.saturating_add(1);
        }
    }
    fields.insert("multi_precision_matches".into(), json!(rounded));
    fields.insert("inline_only_keys".into(), json!(unmatched));
    let hash = store.put(&serde_json::to_vec(&xml)?)?;
    fields.insert("scoped_hash".into(), json!(hash));
    fields.insert("host_cik".into(), json!(owner.host));
    fields.insert("entity_axis".into(), json!(owner.axis));
    fields.insert("legal_entity_member".into(), json!(owner.member));
    fields.insert("numeric".into(), json!(numeric));
    fields.insert("matched".into(), json!(matched));
    fields.insert("period_end_matches".into(), json!(period_end));
    fields.insert("conflicts".into(), json!(conflicts));
    fields.insert(
        "attributed".into(),
        json!(controls && period_end > 0 && numeric == matched && conflicts == 0 && unmatched == 0),
    );
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_duplicates_and_rounding_ties_fail() {
        let amounts = |n: i32, d| {
            Amounts::from([
                (Some(Decimal::from(1900)), Some("-2")),
                (Some(Decimal::from(n)), Some(d)),
            ])
        };
        assert_eq!(precise(&amounts(1916, "0")), Some(Decimal::from(1916)));
        assert!(precise(&amounts(1950, "0")).is_none());
        assert_eq!(
            precise(&Amounts::from([
                (Some(Decimal::from(1_600_000_000)), Some("-8")),
                (Some(Decimal::from(1_583_399_000)), Some("-3"))
            ])),
            Some(Decimal::from(1_583_399_000))
        );
        assert!(
            precise(&Amounts::from([
                (Some(Decimal::from(1901)), Some("-2")),
                (Some(Decimal::from(1916)), Some("0"))
            ]))
            .is_none()
        );
        assert!(precise(&amounts(1901, "-2")).is_none());
        assert!(precise(&amounts(1849, "INF")).is_none());
        assert!(precise(&Amounts::from([(None, Some("0"))])).is_none());
    }

    const XML: &str = r#"<xbrl xmlns="http://www.xbrl.org/2003/instance"
      xmlns:dei="http://xbrl.sec.gov/dei/2025" xmlns:us-gaap="http://fasb.org/us-gaap/2025"
      xmlns:xbrldi="http://xbrl.org/2006/xbrldi" xmlns:co="https://example.com/taxonomy">
      <context id="p"><entity><identifier scheme="http://www.sec.gov/CIK">0000000001</identifier></entity><period><instant>2025-12-31</instant></period></context>
      <context id="s"><entity><identifier scheme="http://www.sec.gov/CIK">0000000001</identifier><segment><xbrldi:explicitMember dimension="dei:LegalEntityAxis">co:SubMember</xbrldi:explicitMember></segment></entity><period><instant>2025-12-31</instant></period></context>
      <unit id="n"><measure>pure</measure></unit>
      <dei:DocumentType contextRef="p">10-K</dei:DocumentType>
      <dei:DocumentPeriodEndDate contextRef="p">2025-12-31</dei:DocumentPeriodEndDate>
      <dei:AmendmentFlag contextRef="p">false</dei:AmendmentFlag>
      <dei:EntityCentralIndexKey contextRef="p">0000000001</dei:EntityCentralIndexKey>
      <dei:EntityCentralIndexKey contextRef="s">0000000002</dei:EntityCentralIndexKey>
      <us-gaap:NumberOfReportableSegments contextRef="s" unitRef="n" decimals="0">2</us-gaap:NumberOfReportableSegments>
      <us-gaap:NumberOfReportableSegments contextRef="p" unitRef="n" decimals="0">8</us-gaap:NumberOfReportableSegments>
    </xbrl>"#;

    #[test]
    fn compare_both_directions_and_isolate_subsidiary() -> Result<()> {
        use screener::dossier::ixbrl::instance::extracted;
        let (row, _) = crate::resolve::tests::sample();
        let filers = BTreeSet::from(["0000000001".into(), "0000000002".into()]);
        let dir = tempfile::tempdir()?;
        let store = Objects {
            dir: dir.path(),
            gzip: true,
        };
        let source = extracted(XML.as_bytes())?;
        let check = |text: &str| -> Result<Value> {
            corroborate(
                &row,
                &filers,
                Some(&source),
                extracted(text.as_bytes())?,
                &store,
                false,
            )
        };
        let result = check(XML)?;
        if result.get("attributed") != Some(&json!(true)) {
            return Err(format!("failed good attribution {result}").into());
        }
        let hash = result
            .get("scoped_hash")
            .and_then(Value::as_str)
            .ok_or("no scope")?;
        let doc: IxbrlDocument = serde_json::from_slice(&store.load(hash)?)?;
        if doc.contexts.len() != 1
            || doc.facts.iter().any(|f| f.context_ref != "s")
            || doc.units.get("n").map(String::as_str) != Some("xbrli:pure")
        {
            return Err("wrong scope or unit".into());
        }
        for bad in [
            XML.replace("co:SubMember", "co:OtherMember"),
            XML.replace("dei:LegalEntityAxis", "co:GeographyAxis"),
            XML.replace("0000000002", "0000000001"),
            XML.replace("2025-12-31", "2024-12-31"),
            XML.replace(">2</us-gaap", ">8</us-gaap"),
            XML.replace("false", "true"),
            XML.replace("decimals=\"0\"", "decimals=\"1\""),
            XML.replace("NumberOfReportableSegments", "Count"),
        ] {
            if check(&bad)?.get("attributed") != Some(&json!(false)) {
                return Err("accepted conflicting evidence".into());
            }
        }
        Ok(())
    }
}
