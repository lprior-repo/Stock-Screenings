//! Evidence for the remaining queue. Classification of an amendment, a
//! printed equality or a subsequent filing never releases an issuer hold.
use super::{
    BTreeMap, Connection, File, Objects, Path, Result, Row, printed,
    related::{self, quote, strval},
};
use screener::{dossier::types::IxbrlDocument, model::MAX_PAYLOAD_BYTES};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, BufWriter, Write};

pub(super) struct Run<'a> {
    pub db: &'a Connection,
    pub store: &'a Objects<'a>,
    pub rows: &'a [Row],
    pub archive: &'a Connection,
    pub raw: &'a Objects<'a>,
    pub prior: &'a Path,
    pub replay: &'a Path,
    pub locations: &'a Path,
    pub output: &'a Path,
}

fn section_evidence(doc: &Value, lines: &[String]) -> Result<Vec<Value>> {
    let mut sections = Vec::new();
    for item in doc
        .get("items")
        .and_then(Value::as_array)
        .ok_or("missing items")?
    {
        let Some(positions) = item
            .get("occurrences")
            .and_then(Value::as_array)
            .filter(|p| p.len() > 1)
        else {
            continue;
        };
        let mut occurrences = Vec::new();
        for n in positions {
            let i = usize::try_from(n.as_u64().ok_or("invalid occurrence")?)?
                .checked_sub(1)
                .ok_or("zero line")?;
            let line = lines.get(i).ok_or("occurrence outside filing")?;
            occurrences.push(quote(i, line));
        }
        sections.push(json!({"item":strval(item,"item")?,"candidates":occurrences}));
    }
    Ok(sections)
}
fn mapping(report: &Value, doc: &Value, store: &Objects<'_>) -> Result<Value> {
    let detail: Value = serde_json::from_slice(&store.load(strval(report, "detail_hash")?)?)?;
    let filers = detail
        .pointer("/filersInfo/filers")
        .and_then(Value::as_array)
        .ok_or("missing filers")?;
    let mut other_abs = false;
    let cik = strval(report, "cik")?;
    let mut registrations = Vec::new();
    for f in filers {
        let id = strval(f, "cik")?;
        let code = f.get("assigned-sic");
        other_abs |= id != cik && code == Some(&json!("6189"));
        registrations.push(json!({"cik":id,"sic":code}));
    }
    let mut bindings = Vec::new();
    if let Some(v) = doc.get("inline_xbrl").filter(|v| v.is_object()) {
        let ix: IxbrlDocument = serde_json::from_value(v.clone())?;
        for f in ix
            .facts
            .iter()
            .filter(|f| f.concept == "dei:EntityCentralIndexKey" && !f.nil)
        {
            let context = ix.contexts.get(&f.context_ref);
            let count = ix
                .facts
                .iter()
                .filter(|n| {
                    !n.nil
                        && n.unit_ref.is_some()
                        && n.concept.starts_with("us-gaap:")
                        && context
                            .zip(ix.contexts.get(&n.context_ref))
                            .is_some_and(|(a, b)| {
                                a.entity_id == b.entity_id
                                    && a.entity_scheme == b.entity_scheme
                                    && a.dimensions == b.dimensions
                                    && !a.has_typed_dimension
                                    && !b.has_typed_dimension
                            })
                })
                .count();
            bindings.push(
                json!({"reported_cik":f.text.trim(),"context":context,"numeric_candidates":count}),
            );
        }
    }
    let direct = bindings
        .iter()
        .filter(|b| b.get("reported_cik").and_then(Value::as_str) == Some(cik))
        .count();
    let classification = if other_abs {
        "separate_asset_backed_cofiler"
    } else if direct == 0 {
        "no_cover_for_target"
    } else if direct > 1 {
        "multiple_target_contexts"
    } else if report
        .pointer("/evidence/checks/conflicts")
        .and_then(Value::as_u64)
        .is_some_and(|n| n > 0)
    {
        "numeric_disagreement"
    } else if report.pointer("/evidence/checks/numeric") == Some(&json!(0)) {
        "no_numeric_facts_for_cover_scope"
    } else {
        "inspect_issuer_bindings"
    };
    Ok(json!({"registered":registrations,"cover_contexts":bindings,"finding":classification}))
}

fn amendment(
    row: &Row,
    r: &Value,
    lines: &[String],
    parent: &Value,
    header: Value,
) -> Result<Value> {
    let mut first = None;
    let mut description = None;
    let mut signals = Vec::new();
    for (i, line) in lines.iter().take(520).enumerate() {
        let s = line.to_lowercase().replace(['–', '—', '‑'], "-");
        if first.is_none()
            && (s.contains("10-k/a")
                || s.contains("amendment no.")
                || s.contains("amendment number"))
        {
            first = Some(quote(i, line))
        }
        if s.len() > 60
            && s.contains("amend")
            && (s.contains("10-k") || s.contains("annual report") || s.contains("original report"))
        {
            if description.is_none() {
                description = Some(quote(i, line))
            }
            if signals.len() < 4
                && [
                    "restat",
                    "financial statements",
                    "part iii",
                    "exhibit",
                    "sole purpose",
                    "solely",
                ]
                .iter()
                .any(|v| s.contains(v))
            {
                signals.push(quote(i, line))
            }
        }
    }
    let selected = r
        .pointer("/registration/original_candidates")
        .and_then(Value::as_array)
        .ok_or("missing parent list")?;
    let [original] = selected.as_slice() else {
        return Err("ambiguous parent".into());
    };
    let archive_link = original.get("accession") == parent.get("accession")
        && original.get("filed") == parent.get("filed")
        && original.get("master_sha256").is_some()
        && strval(original, "accepted_utc")?
            < r.pointer("/registration/accepted_utc")
                .and_then(Value::as_str)
                .ok_or("missing acceptance")?;
    let parent_identity = archive_link
        && parent.get("periods") == Some(&json!([row.indexed_period]))
        && parent.get("types") == Some(&json!(["10-K"]))
        && parent.get("ciks") == Some(&json!([row.cik]))
        && parent.get("amendment_flags") == Some(&json!(["false"]));
    let literal = lines
        .iter()
        .take(25)
        .any(|l| l.trim().eq_ignore_ascii_case("FORM 10-K/A"));
    let confirmed = archive_link
        && header.get("cik") == Some(&json!(row.cik))
        && first.is_some()
        && (description.is_some() || literal)
        && r.get("form") == Some(&json!("10-K/A"))
        && r.get("report_period") == Some(&json!(row.indexed_period));
    Ok(
        json!({"original_header":header,"archive_link":archive_link,"original_cover_matches":parent_identity,"original":parent,
        "amendment_text":first,"description":description,"scope_references":signals,
        "amendment_identity_confirmed":confirmed,"xml_amendment_flags":r.pointer("/evidence/checks/amendment_flags"),
        "xml_document_types":r.pointer("/evidence/checks/document_types")}),
    )
}

pub(super) fn run(cfg: Run<'_>) -> Result<()> {
    let mut selected = related::ledger(cfg.rows, cfg.prior)?;
    let mut locations = printed::load(cfg.locations)?;
    let sources = related::list(cfg.archive, &selected)?;
    let mut reports = BTreeMap::new();
    for source in sources
        .iter()
        .filter(|s| !matches!(s.form.as_str(), "SGML" | "HEADER"))
    {
        let raw = source.data(cfg.raw, cfg.store, cfg.db)?;
        reports.insert(
            (source.cik.clone(), source.accession.clone()),
            related::summarize(source, &raw)?,
        );
    }
    let rows = cfg
        .rows
        .iter()
        .map(|r| ((r.cik.clone(), r.accession.clone()), r))
        .collect::<BTreeMap<_, _>>();
    let mut output = BufWriter::new(File::create_new(cfg.output)?);
    let mut seen = std::collections::BTreeSet::new();
    for line in BufReader::new(File::open(cfg.replay)?).lines() {
        let r: Value = serde_json::from_str(&line?)?;
        let key = (
            strval(&r, "cik")?.to_owned(),
            strval(&r, "accession")?.to_owned(),
        );
        let row = rows.get(&key).ok_or("unknown replay key")?;
        if !seen.insert(key.clone())
            || strval(&r, "raw_hash")? != row.raw_hash
            || strval(&r, "form")? != row.form
            || strval(&r, "filed")? != row.filed
        {
            return Err("invalid replay key".into());
        }
        let Some(old) = selected.remove(&key) else {
            continue;
        };
        let doc: Value = serde_json::from_slice(&cfg.store.load(strval(&r, "parsed_hash")?)?)?;
        let effective = r
            .pointer("/recovery/primary")
            .and_then(Value::as_str)
            .unwrap_or(&row.raw_hash);
        if strval(&doc, "sha256")? != effective
            || strval(&doc, "form")? != row.form
            || old.get("registration") != r.get("registration")
        {
            return Err("source or registration drift".into());
        }
        cfg.raw.read(&row.raw_hash, MAX_PAYLOAD_BYTES)?;
        let lines: Vec<String> =
            serde_json::from_value(doc.get("lines").ok_or("missing lines")?.clone())?;
        let mut entry = json!({"cik":row.cik,"accession":row.accession,"form":row.form,"filed":row.filed,"raw_hash":row.raw_hash,
            "parsed_hash":r.get("parsed_hash"),"primary_url":r.get("primary_url"),"before":old.get("action"),"action":r.get("action"),
            "status":r.get("status"),"issues":r.get("remaining_issues"),"holds":r.get("holds"),"screen_holds":r.get("screen_holds")});
        if row.form == "10-K"
            && r.get("filer_count") == Some(&json!(1))
            && r.get("status") != Some(&json!("resolved"))
            && r.pointer("/evidence/checks/kind") == Some(&json!("extracted_xml"))
            && r.pointer("/evidence/checks/scoped_hash").is_none()
            && let Some(h) = r.pointer("/evidence/hash").and_then(Value::as_str)
            && let Some(inline) = doc.get("inline_xbrl").filter(|v| v.is_object())
        {
            let ix: IxbrlDocument = serde_json::from_value(inline.clone())?;
            let xml = screener::dossier::ixbrl::instance::extracted(
                &cfg.store.read(h, MAX_PAYLOAD_BYTES)?,
            )?;
            let proof = super::attribution::corroborate(
                row,
                &std::collections::BTreeSet::from([row.cik.clone()]),
                Some(&ix),
                xml,
                cfg.store,
                true,
            )?;
            entry
                .as_object_mut()
                .ok_or("invalid case")?
                .insert("financial_cross_check".into(), proof);
        }
        if let Some(location) = locations.remove(&key) {
            if r.pointer("/registration/is_xbrl") != Some(&json!(false)) {
                return Err("unexpected structured filing".into());
            }
            entry
                .as_object_mut()
                .ok_or("evidence is not an object")?
                .insert(
                    "printed_balance".into(),
                    match location.verify(row, &lines) {
                        Ok(proof) => proof,
                        Err(e) => json!({"error":e.to_string()}),
                    },
                );
        }
        if let Some(acc) = r
            .pointer("/registration/original_candidates/0/accession")
            .and_then(Value::as_str)
        {
            let source = sources
                .iter()
                .find(|s| s.cik == row.cik && s.accession == acc && s.form == "10-K")
                .ok_or("parent not found")?;
            entry.as_object_mut().ok_or("invalid case")?.insert(
                "gaap_comparison".into(),
                amendment_values(&doc, row, source, &cfg)?,
            );
            let original = source.data(cfg.raw, cfg.store, cfg.db)?;
            let (original_lines, _) =
                screener::dossier::sections::render_document(&String::from_utf8_lossy(&original))?;
            entry.as_object_mut().ok_or("invalid case")?.insert(
                "percentage_changes".into(),
                json!(changed_percentages(&original_lines, &lines)?),
            );
            let header_source = sources
                .iter()
                .find(|s| s.cik == row.cik && s.accession == acc && s.form == "HEADER")
                .ok_or("missing original header")?;
            let header = related::original_header(
                header_source,
                &header_source.data(cfg.raw, cfg.store, cfg.db)?,
                r.pointer("/registration/original_candidates/0")
                    .ok_or("missing original")?,
                row.indexed_period.as_deref().ok_or("unknown period")?,
            )?;
            let parent = reports
                .get(&(row.cik.clone(), acc.to_owned()))
                .ok_or("unmatched original")?;
            entry
                .as_object_mut()
                .ok_or("evidence is not an object")?
                .insert(
                    "amendment".into(),
                    amendment(row, &r, &lines, parent, header)?,
                );
        }
        if let Some(since) = r
            .get("non_reliance_notices")
            .and_then(Value::as_array)
            .and_then(|ns| ns.iter().filter_map(|n| n.get("filed")?.as_str()).min())
        {
            let mut later = reports
                .iter()
                .filter(|((cik, _), v)| {
                    cik == &row.cik
                        && v.get("filed")
                            .and_then(Value::as_str)
                            .is_some_and(|d| d >= since)
                })
                .map(|(_, v)| v)
                .collect::<Vec<_>>();
            later.sort_by_key(|v| v.get("filed").and_then(Value::as_str));
            entry
                .as_object_mut()
                .ok_or("evidence is not an object")?
                .insert("post_notice_reports".into(), json!(later));
            entry
                .as_object_mut()
                .ok_or("evidence is not an object")?
                .insert("notices".into(), json!(r.get("non_reliance_notices")));
        }
        if r.get("filer_count")
            .and_then(Value::as_u64)
            .is_some_and(|v| v > 1)
            || old.get("action") == Some(&json!("verify_cover_identity"))
        {
            entry
                .as_object_mut()
                .ok_or("evidence is not an object")?
                .insert("issuer_evidence".into(), mapping(&r, &doc, cfg.store)?);
        }
        if r.get("action") == Some(&json!("inspect_primary")) {
            entry
                .as_object_mut()
                .ok_or("evidence is not an object")?
                .insert(
                    "section_evidence".into(),
                    json!(section_evidence(&doc, &lines)?),
                );
        }
        writeln!(output, "{entry}")?;
    }
    if !selected.is_empty() || !locations.is_empty() || seen.len() != rows.len() {
        return Err("incomplete replay or missing statement locations".into());
    }
    output.flush()?;
    eprintln!("{} related reports reviewed", reports.len());
    Ok(())
}

// Compare amendment and original on economic keys. XBRL IDs are local
// to each filing, and segment values must never replace a company total.
pub(super) fn facts<'a>(
    doc: &'a IxbrlDocument,
    cik: &str,
) -> BTreeMap<(String, String, String), super::attribution::Amounts<'a>> {
    use screener::dossier::types::XbrlPeriod;
    let mut out = BTreeMap::<_, super::attribution::Amounts<'a>>::new();
    for f in &doc.facts {
        if f.nil || !f.concept.starts_with("us-gaap:") {
            continue;
        }
        let (Some(ctx), Some(unit)) = (
            doc.contexts.get(&f.context_ref),
            f.unit_ref.as_ref().and_then(|u| doc.units.get(u)),
        ) else {
            continue;
        };
        if ctx.entity_id != cik
            || !matches!(
                ctx.entity_scheme.as_str(),
                "http://www.sec.gov/CIK" | "https://www.sec.gov/CIK"
            )
            || ctx.has_typed_dimension
            || !ctx.dimensions.is_empty()
        {
            continue;
        }
        let period = match &ctx.period {
            XbrlPeriod::Instant { date } => date.clone(),
            XbrlPeriod::Duration { start, end } => format!("{start}/{end}"),
            XbrlPeriod::Forever => continue,
        };
        out.entry((f.concept.clone(), period, unit.clone()))
            .or_default()
            .insert((f.amount, f.decimals.as_deref()));
    }
    out
}
fn compare_original(cik: &str, amended: &IxbrlDocument, original: &IxbrlDocument) -> Value {
    let a = facts(amended, cik);
    let b = facts(original, cik);
    let mut changed = Vec::new();
    let mut ambiguous = 0usize;
    let mut same = 0usize;
    let mut added = 0usize;
    for (key, current) in &a {
        let Some(previous) = b.get(key) else {
            added = added.saturating_add(1);
            continue;
        };
        match (
            super::attribution::precise(previous),
            super::attribution::precise(current),
        ) {
            (Some(old), Some(new)) if old != new => changed.push(
                json!({"concept":key.0,"period":key.1,"unit":key.2,"original":old,"amended":new}),
            ),
            (Some(_), Some(_)) => same = same.saturating_add(1),
            _ => ambiguous = ambiguous.saturating_add(1),
        }
    }
    json!({"original_keys":b.len(),"amended_keys":a.len(),"equal":same,"different":changed,"amendment_only":added,"ambiguous":ambiguous})
}
fn amendment_values(
    doc: &Value,
    row: &Row,
    source: &related::Source,
    cfg: &Run<'_>,
) -> Result<Value> {
    let Some(v) = doc.get("inline_xbrl").filter(|v| v.is_object()) else {
        return Ok(json!({"finding":"no_inline_document"}));
    };
    let a: IxbrlDocument = serde_json::from_value(v.clone())?;
    if a.truncated {
        return Ok(json!({"finding":"incomplete_inline_document"}));
    }
    if !a
        .facts
        .iter()
        .any(|f| f.concept.starts_with("us-gaap:") && f.unit_ref.is_some() && !f.nil)
    {
        return Ok(json!({"finding":"no_tagged_gaap_amounts_in_amendment_primary"}));
    }
    let raw = source.data(cfg.raw, cfg.store, cfg.db)?;
    match screener::dossier::ixbrl::parse_ixbrl(&raw) {
        Ok(b) if !b.truncated => Ok(compare_original(&row.cik, &a, &b)),
        _ => Ok(json!({"finding":"original_inline_unavailable"})),
    }
}

// Only compare unique, otherwise identical lines. A percentage extracted
// from prose is a review lead, never a substitute for a financial fact.
fn changed_percentages(original: &[String], amended: &[String]) -> Result<Vec<Value>> {
    let pattern = regex::Regex::new(r"[0-9]+(?:\.[0-9]+)?%")?;
    let index = |lines: &[String]| {
        let mut map = BTreeMap::new();
        for (i, line) in lines.iter().enumerate() {
            if !line.contains('%')
                || line.contains('|')
                || line.contains('\u{1f}')
                || line.split_whitespace().count() < 8
                || line.len() > 8192
            {
                continue;
            }
            let parts = pattern.find_iter(line).collect::<Vec<_>>();
            if parts.is_empty()
                || parts.iter().any(|m| {
                    line.get(..m.start())
                        .and_then(|s| s.chars().next_back())
                        .is_some_and(|c| {
                            c.is_alphanumeric() || matches!(c, '.' | ',' | '−' | '-' | '+')
                        })
                })
            {
                continue;
            }
            let key = pattern.replace_all(line, "\u{1f}").into_owned();
            let values = parts
                .iter()
                .map(|m| m.as_str().to_owned())
                .collect::<Vec<_>>();
            map.entry(key)
                .and_modify(|v| *v = None)
                .or_insert(Some((i, values)));
        }
        map
    };
    let prior = index(original);
    let mut changed = Vec::new();
    for (key, candidate) in index(amended) {
        if let (Some((a, new)), Some(Some((b, old)))) = (candidate, prior.get(&key))
            && &new != old
        {
            let before = original.get(*b).ok_or("missing original line")?;
            let after = amended.get(a).ok_or("missing amended line")?;
            changed.push(json!({"original":quote(*b,before),"amended":quote(a,after),
                "original_percentages":old,"amended_percentages":new}));
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prose_changes_require_unique_lines_and_identical_surroundings() -> Result<()> {
        let a = "Shipments rose 31% and selling prices increased by 15.2% in 2025.".to_owned();
        let b = "Shipments rose 15.2% and selling prices increased by 31% in 2025.".to_owned();
        let amendments = std::slice::from_ref(&b);
        let before = std::slice::from_ref(&a);
        let change = changed_percentages(before, amendments)?;
        if change.len() != 1
            || change.first().and_then(|v| v.get("amended_percentages"))
                != Some(&json!(["15.2%", "31%"]))
        {
            return Err("missed prose change".into());
        }
        for other in [
            vec![a.clone()],
            vec![b.clone(), b.clone()],
            vec![b.replace("2025", "2024")],
            vec![b.replace("31%", "1,031%")],
            vec![b.replace("31%", "-31%")],
        ] {
            if !changed_percentages(before, &other)?.is_empty()
                || !changed_percentages(&other, before)?.is_empty()
            {
                return Err("unsafe prose comparison".into());
            }
        }
        Ok(())
    }

    #[test]
    fn compare_only_the_identical_period_issuer_and_unit() -> Result<()> {
        let make = |id: &str, cik: &str, unit: &str, period: &str, value: &str| {
            screener::dossier::ixbrl::parse_ixbrl(format!(r#"<html><ix:resources>
            <xbrli:context id="{id}"><xbrli:entity><xbrli:identifier scheme="http://www.sec.gov/CIK">{cik}</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:instant>{period}</xbrli:instant></xbrli:period></xbrli:context>
            <xbrli:unit id="u"><xbrli:measure>{unit}</xbrli:measure></xbrli:unit></ix:resources>
            <ix:nonFraction name="us-gaap:Assets" unitRef="u" contextRef="{id}" decimals="0">{value}</ix:nonFraction></html>"#).as_bytes())
        };
        let cik = "0000000001";
        let date = "2025-12-31";
        let usd = "iso4217:USD";
        let b = make("first", cik, usd, date, "150")?;
        for (issuer, unit, period, count) in [
            (cik, usd, date, 1),
            ("0000000002", usd, date, 0),
            (cik, "iso4217:CAD", date, 0),
            (cik, usd, "2024-12-31", 0),
        ] {
            let a = make("second", issuer, unit, period, "180")?;
            let v = compare_original(cik, &a, &b);
            if v.get("different").and_then(Value::as_array).map(Vec::len) != Some(count) {
                return Err("unsafe amendment pairing".into());
            }
        }
        Ok(())
    }
}
