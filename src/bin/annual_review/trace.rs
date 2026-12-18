//! Recheck the source of an annual balance. For amendments always compare
//! against the original. Never promote replacement values from these checks.
use super::{File, Path, Result};
use screener::{
    dossier::sections::render_document,
    model::{MAX_PAYLOAD_BYTES, sha256},
};
use serde_json::json;
use std::io::{Read, Write};

pub(super) fn render(file: &Path, path: &Path) -> Result<()> {
    let mut bytes = Vec::new();
    File::open(file)?
        .take(MAX_PAYLOAD_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len())? > MAX_PAYLOAD_BYTES {
        return Err("oversized comparison document".into());
    }
    let (lines, _) = render_document(std::str::from_utf8(&bytes)?)?;
    let hash = sha256(&bytes);
    let mut f = File::create_new(path)?;
    serde_json::to_writer(&mut f, &json!({"sha256":hash,"lines":lines}))?;
    f.flush()?;
    Ok(())
}

use super::{BTreeMap, BTreeSet, Objects, Row, related::strval};
use rust_decimal::Decimal;
use screener::dossier::{filing, ixbrl};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, BufWriter, Seek};

pub(super) struct Trace<'a> {
    pub rows: &'a [Row],
    pub store: &'a Objects<'a>,
    pub raw: Objects<'a>,
    pub ledger: &'a Path,
    pub cases: &'a Path,
    pub facts: &'a Path,
    pub expected: &'a str,
    pub output: &'a Path,
}

fn pinned(path: &Path, expected: &str) -> Result<File> {
    let mut file = File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut file, &mut h)?;
    if format!("{:x}", h.finalize()) != expected {
        return Err("Companyfacts ZIP digest mismatch".into());
    }
    file.rewind()?;
    Ok(file)
}

fn balances(
    v: &Value,
    source: &Value,
    period: &str,
) -> Result<BTreeMap<String, BTreeSet<Decimal>>> {
    let mut numbers = BTreeMap::<String, BTreeSet<Decimal>>::new();
    let Some(facts) = v.pointer("/facts/us-gaap").and_then(Value::as_object) else {
        return Ok(numbers);
    };
    for (tag, entry) in facts {
        for record in entry
            .pointer("/units/USD")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if record.get("accn") != source.get("accession")
                || record.get("form") != Some(&json!("10-K"))
                || record.get("filed") != source.get("filed")
                || record.get("start").is_some()
                || record.get("end").and_then(Value::as_str) != Some(period)
            {
                continue;
            }
            let text = record
                .get("val")
                .and_then(Value::as_number)
                .ok_or("invalid Companyfacts number")?
                .to_string();
            let value =
                Decimal::from_str_exact(&text).or_else(|_| Decimal::from_scientific(&text))?;
            numbers.entry(tag.clone()).or_default().insert(value);
        }
    }
    Ok(numbers)
}

fn compare(source: &Value, raw: &[u8], cf: &Value, cik: &str, period: &str) -> Result<Value> {
    let Ok(ix) = ixbrl::parse_ixbrl(raw) else {
        return Ok(json!({"reason":"no readable inline source"}));
    };
    if ix.truncated {
        return Ok(json!({"reason":"incomplete inline source"}));
    }
    let available = balances(cf, source, period)?;
    let mut matched = BTreeMap::new();
    let mut disputed = Vec::new();
    let mut unknown = 0usize;
    for ((concept, end, unit), values) in super::examine::facts(&ix, cik) {
        if end != period || unit != "iso4217:USD" {
            continue;
        }
        let tag = concept
            .strip_prefix("us-gaap:")
            .ok_or("unexpected concept")?;
        let Some(others) = available.get(tag) else {
            unknown = unknown.saturating_add(1);
            continue;
        };
        let amount = super::attribution::precise(&values);
        if let Some(x) = amount
            && others.len() == 1
            && others.contains(&x)
        {
            matched.insert(tag.to_owned(), x);
        } else {
            disputed.push(json!({"tag":tag,"inline":amount,"companyfacts":others}));
        }
    }
    let assets = matched.get("Assets").copied();
    let total = matched.get("LiabilitiesAndStockholdersEquity").copied();
    let sum = matched
        .get("Liabilities")
        .zip(matched.get("StockholdersEquity"))
        .and_then(|(a, b)| a.checked_add(*b));
    let tied = assets.is_some_and(|a| a > Decimal::ZERO)
        && assets == total.or(sum)
        && !disputed.iter().any(|d| {
            matches!(
                d.get("tag").and_then(Value::as_str),
                Some(
                    "Assets"
                        | "LiabilitiesAndStockholdersEquity"
                        | "Liabilities"
                        | "StockholdersEquity"
                )
            )
        });
    Ok(json!({"matched_usd":matched,"disputed":disputed,"inline_only":unknown,"assets_tie":tied}))
}

pub(super) fn run(t: Trace<'_>) -> Result<()> {
    let prior = super::related::ledger(t.rows, t.ledger)?;
    let mut cases = BTreeMap::new();
    for l in BufReader::new(File::open(t.cases)?).lines() {
        let v: Value = serde_json::from_str(&l?)?;
        let key = (
            strval(&v, "cik")?.to_owned(),
            strval(&v, "accession")?.to_owned(),
        );
        if cases.insert(key, v).is_some() {
            return Err("duplicate case".into());
        }
    }
    let mut archive = zip::ZipArchive::new(pinned(t.facts, t.expected)?)?;
    let mut writer = BufWriter::new(File::create_new(t.output)?);
    let mut count = 0usize;
    for row in t.rows {
        let key = (row.cik.clone(), row.accession.clone());
        let Some(r) = prior.get(&key) else { continue };
        let case = cases.remove(&key).ok_or("missing prior evidence")?;
        if strval(&case, "raw_hash")? != row.raw_hash
            || strval(&case, "action")? != strval(r, "action")?
            || strval(&case, "parsed_hash")? != strval(r, "parsed_hash")?
            || strval(r, "form")? != row.form
            || strval(r, "filed")? != row.filed
        {
            return Err("review mismatch".into());
        }
        let period = row.indexed_period.as_deref().ok_or("missing period")?;
        let raw = t.raw.read(&row.raw_hash, MAX_PAYLOAD_BYTES)?;
        let mut sections = Vec::new();
        if strval(r, "action")? == "inspect_primary" {
            let report = filing::parse(&raw, Some(&row.form), Some(&row.cik), None)?;
            sections = filing::reviewed_sections(&report)?;
            if sections.iter().any(|s| s.accession != row.accession) {
                return Err("wrong section accession".into());
            }
        }
        let original = case.pointer("/amendment/original");
        let mut proof = Value::Null;
        if let Some(s) = original.or_else(|| (row.form == "10-K").then_some(r)) {
            let h = strval(s, "raw_hash")?;
            screener::model::validate_hash(h)?;
            let other;
            let primary = if original.is_some() {
                if case.pointer("/amendment/archive_link") != Some(&json!(true))
                    || row.form != "10-K/A"
                    || case.pointer("/amendment/amendment_identity_confirmed") != Some(&json!(true))
                    || case
                        .pointer("/amendment/original_header/cik")
                        .and_then(Value::as_str)
                        != Some(row.cik.as_str())
                    || r.pointer("/registration/original_candidates/0/filed") != s.get("filed")
                    || strval(s, "form")? != "10-K"
                    || strval(s, "filed")? > row.filed.as_str()
                    || r.pointer("/registration/original_candidates/0/accession")
                        != s.get("accession")
                {
                    return Err("unverified parent link".into());
                }
                other = if t.raw.dir.join(h).with_extension("gz").try_exists()?
                    || t.raw.dir.join(h).try_exists()?
                {
                    t.raw.read(h, MAX_PAYLOAD_BYTES)?
                } else {
                    t.store.read(h, MAX_PAYLOAD_BYTES)?
                };
                &other
            } else {
                &raw
            };
            let mut b = Vec::new();
            match archive.by_name(&format!("CIK{}.json", row.cik)) {
                Ok(file) => {
                    file.take(MAX_PAYLOAD_BYTES.saturating_add(1))
                        .read_to_end(&mut b)?;
                }
                Err(zip::result::ZipError::FileNotFound) => {}
                Err(e) => return Err(e.into()),
            }
            if u64::try_from(b.len())? > MAX_PAYLOAD_BYTES {
                return Err("oversized facts".into());
            }
            let mut check = Value::Null;
            if !b.is_empty() {
                let cf: Value = serde_json::from_slice(&b)?;
                if screener::sources::normalized_cik(cf.get("cik")).as_deref()
                    != Some(row.cik.as_str())
                {
                    return Err("Companyfacts issuer mismatch".into());
                }
                check = compare(s, primary, &cf, &row.cik, period)?;
            }
            proof = json!({"accession":s.get("accession"),"raw_hash":h,"companyfacts":(!b.is_empty()).then(||sha256(&b)),"check":check});
        }
        let value = json!({"cik":row.cik,"accession":row.accession,"period":period,"raw_hash":row.raw_hash,"original_balance":proof,"sections":sections});
        writeln!(writer, "{value}")?;
        count = count.saturating_add(1);
    }
    if count != prior.len() {
        return Err("incomplete trace".into());
    }
    writer.flush()?;
    eprintln!("{count} unresolved filings traced");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_issuer_strings_and_numeric_keys() -> Result<()> {
        let positives = [json!("0000018672"), json!("18672"), json!(18672)];
        let negatives = [
            json!("00000000000"),
            json!("+18672"),
            json!(0),
            json!(18672.5),
            json!("18672e0"),
        ];
        if positives
            .iter()
            .any(|v| screener::sources::normalized_cik(Some(v)).as_deref() != Some("0000018672"))
            || negatives
                .iter()
                .any(|v| screener::sources::normalized_cik(Some(v)).is_some())
        {
            return Err("unexpected CIK normalization".into());
        }
        Ok(())
    }
    #[test]
    fn exact_fact_identity_keeps_duplicate_disagreements() -> Result<()> {
        let source = json!({"filed":"2026-01-31","accession":"original"});
        let base = json!({"accn":"original","filed":"2026-01-31","form":"10-K","end":"2025-12-31","val":18});
        let mut values = vec![base.clone()];
        for (key, value) in [
            ("val", json!(19)),
            ("accn", json!("different")),
            ("start", json!("2025-01-01")),
            ("end", json!("2024-12-31")),
            ("form", json!("10-K/A")),
            ("filed", json!("2026-02-01")),
        ] {
            let mut v = base.clone();
            v.as_object_mut()
                .ok_or("invalid fixture")?
                .insert(key.into(), value);
            if key != "val" {
                v.as_object_mut()
                    .ok_or("invalid fixture")?
                    .insert("val".into(), json!(20));
            }
            values.push(v);
        }
        let cf = json!({"facts":{"us-gaap":{"Assets":{"units":{"USD":values,"EUR":[base]}}}}});
        let selected = balances(&cf, &source, "2025-12-31")?;
        if selected.get("Assets") != Some(&BTreeSet::from([Decimal::from(18), Decimal::from(19)])) {
            return Err("ambiguous USD set collapsed".into());
        }
        Ok(())
    }
}
