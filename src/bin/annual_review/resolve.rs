//! Preserve the original hashes and all disclosure conflicts. An EDGAR
//! registration proves filing membership, never ownership of every fact.
use super::{Connection, File, Objects, OptionalExtension, Path, Result, Row, params};
use screener::{
    dossier::filing,
    model::{MAX_PAYLOAD_BYTES, validate_date},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufWriter, Write},
};

struct Membership {
    sic: Option<String>,
    count: usize,
    ids: BTreeSet<String>,
}
fn membership(detail: &Value, row: &Row, requested: &str) -> Result<Membership> {
    let period = row
        .indexed_period
        .as_deref()
        .ok_or("missing indexed period")?;
    validate_date(period)?;
    let matches =
        |path: &str, expected: &str| detail.pointer(path).and_then(Value::as_str) == Some(expected);
    if !matches("/filingInfo/accno", &row.accession)
        || !matches("/filingInfo/type", &row.form)
        || !matches("/filingInfo/filing-date", &row.filed)
        || !matches("/filingInfo/period", period)
        || !matches("/filingInfo/withdrawn-flag", "N")
        || !matches("/filingDocs/format-files/files/0/doc", &row.primary)
        || !matches("/filingDocs/format-files/files/0/type", &row.form)
        || detail
            .pointer("/filingDocs/format-files/files/0/seq")
            .and_then(Value::as_u64)
            != Some(1)
    {
        return Err("SEC filing metadata or primary differs".into());
    }
    let filers = detail
        .pointer("/filersInfo/filers")
        .and_then(Value::as_array)
        .ok_or("missing SEC filer list")?;
    if detail.pointer("/filersInfo/count").and_then(Value::as_u64)
        != Some(u64::try_from(filers.len())?)
    {
        return Err("SEC filer count differs".into());
    }
    let mut ids = BTreeSet::new();
    let mut sic = None;
    for f in filers {
        let id = f
            .get("cik")
            .and_then(Value::as_str)
            .ok_or("missing filer CIK")?;
        if id.len() != 10 || !id.bytes().all(|v| v.is_ascii_digit()) || !ids.insert(id) {
            return Err("invalid or duplicate SEC filer".into());
        }
        if id == row.cik {
            if f.get("form-type").and_then(Value::as_str) != Some(&row.form) {
                return Err("SEC filer form differs".into());
            }
            sic = f
                .get("assigned-sic")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
    }
    if !ids.contains(row.cik.as_str()) || !ids.contains(requested) {
        return Err("unlisted SEC filer".into());
    }
    Ok(Membership {
        sic,
        count: ids.len(),
        ids: ids.into_iter().map(str::to_owned).collect(),
    })
}
struct Input<'a> {
    statements: Option<&'a super::statements::Statements>,
    registration: Option<&'a super::registration::Registration>,
    row: &'a Row,
    detail: Option<(String, String)>,
    extra: Option<(String, String)>,
    sic: Option<String>,
    recovery: Option<String>,
}
fn check(input: &Input<'_>, archive: &Objects<'_>, store: &Objects<'_>) -> Result<Value> {
    let row = input.row;
    #[cfg(target_os = "linux")]
    store.check_space(1024)?;
    let bytes = archive.read(&row.raw_hash, MAX_PAYLOAD_BYTES)?;
    let original: Value = serde_json::from_slice(&archive.load(&row.parsed_hash)?)?;
    if original.get("form").and_then(Value::as_str) != Some(&row.form)
        || original.get("sha256").and_then(Value::as_str) != Some(&row.raw_hash)
        || original.get("issues") != Some(&json!(row.issues))
    {
        return Err(format!("baseline association mismatch {}", row.accession).into());
    }
    drop(original);
    let exhibits = input
        .registration
        .into_iter()
        .flat_map(|r| r.exhibits.values())
        .map(|h| store.read(h, MAX_PAYLOAD_BYTES))
        .collect::<Result<Vec<_>>>()?;
    let submission = input
        .recovery
        .as_ref()
        .map(|h| store.read(h, MAX_PAYLOAD_BYTES))
        .transpose()?;
    let recovered = match (submission.as_deref(), input.extra.as_ref()) {
        (Some(full), Some((name, _))) => Some(super::supplement::recover(row, &bytes, full, name)?),
        _ => None,
    };
    let primary = recovered.map_or(bytes.as_slice(), |v| v.0);
    let report =
        filing::parse_with_exhibits(primary, Some(&row.form), Some(&row.cik), None, &exhibits)?;
    let mut recovery = Value::Null;
    if let Some((html, xml)) = recovered {
        recovery = json!({"submission":input.recovery,"primary":store.put(html)?,"xml":store.put(xml)?,"delivered_xml":input.extra.as_ref().map(|p|&p.1)});
    }
    if (recovered.is_none() && report.sha256 != row.raw_hash) || report.form != row.form {
        return Err("primary hash or form mismatch".into());
    }
    let hash = store.put(&serde_json::to_vec(&report)?)?;
    let mut flags = BTreeSet::new();
    let mut detail_hash = None;
    let mut source_cik = None;
    let member = if let Some((cik, h)) = &input.detail {
        let detail: Value = serde_json::from_slice(&store.load(h)?)?;
        detail_hash = Some(h);
        source_cik = Some(cik);
        match membership(&detail, row, cik) {
            Ok(m) => {
                if let Some(reg) = input.registration {
                    reg.validate(
                        &store.read(&reg.header, MAX_PAYLOAD_BYTES)?,
                        row,
                        &detail,
                        &m.ids,
                        m.sic.as_deref(),
                        input.sic.as_deref(),
                    )
                    .map_err(|e| format!("{} {}: {e}", row.cik, row.accession))?;
                }
                Some(m)
            }
            Err(e) => {
                flags.insert(e.to_string());
                None
            }
        }
    } else {
        flags.insert("missing SEC filing detail".into());
        None
    };
    let count = member.as_ref().map(|m| m.count);
    let sic = member.as_ref().and_then(|m| m.sic.as_deref());
    let joint = count.is_some_and(|n| n > 1);
    let abs = sic == Some("6189") && input.sic.as_deref() == sic;
    let history = input.registration.map(|reg| &reg.history);
    let drift = sic != input.sic.as_deref() && sic.is_some();
    let check_single = !joint
        && history.is_some()
        && row.form == "10-K"
        && (row.companyfacts_count == 0
            || !exhibits.is_empty()
            || drift
            || recovered.is_some()
            || report.issues.iter().any(|i| i.contains("CIK")));
    let mut evidence = Value::Null;
    let mut quarterly = Value::Null;
    let mut verified_joint = false;
    let mut verified_submission = false;
    if let (Some(m), Some((file, digest))) = (&member, &input.extra) {
        let digest = recovery
            .get("xml")
            .and_then(Value::as_str)
            .unwrap_or(digest);
        let data = store.read(digest, MAX_PAYLOAD_BYTES)?;
        let proof = if file.ends_with(".xml") {
            match screener::dossier::ixbrl::instance::extracted(&data) {
                Ok(xml) => super::attribution::corroborate(
                    row,
                    &m.ids,
                    report.inline_xbrl.as_ref(),
                    xml,
                    store,
                    check_single,
                ),
                Err(e) => Err(e.into()),
            }
        } else if file.ends_with(".sgml") {
            flags.insert("submission exceeds size limit; header only".into());
            super::supplement::header(row, &data)
        } else {
            super::supplement::submission(row, &bytes, &data)
        };
        match proof {
            Ok(result) => {
                verified_submission = m.count == 1
                    && result.get("matched_primary").and_then(Value::as_bool) == Some(true);
                verified_joint =
                    joint && result.get("attributed").and_then(Value::as_bool) == Some(true);
                if file.ends_with(".xml") {
                    if result.get("cover_consistent").and_then(Value::as_bool) != Some(true) {
                        flags.insert("SEC XML cover conflicts or incomplete".into());
                    }
                    if result.get("xml_identity").and_then(Value::as_bool) != Some(true) {
                        flags.insert("SEC XML issuer mapping ambiguous".into());
                    }
                }
                if result.get("attributed") == Some(&json!(true))
                    && let Some(statements) = input.statements
                {
                    let scope = result
                        .get("scoped_hash")
                        .and_then(Value::as_str)
                        .ok_or("missing scope")?;
                    let scoped = serde_json::from_slice(&store.load(scope)?)?;
                    let compared = if let (Some(reg), Some(_)) = (input.registration, recovered) {
                        let correction = statements
                            .correction(row, &store.read(&reg.header, MAX_PAYLOAD_BYTES)?);
                        statements.compare_checked(row, &m.ids, file, &result, &scoped, correction)
                    } else {
                        statements.compare(row, &m.ids, file, &result, &scoped)
                    };
                    if let Some(record) = compared {
                        if record.get("identity") != Some(&json!(true))
                            || record
                                .get("disputed")
                                .and_then(Value::as_array)
                                .is_none_or(|v| !v.is_empty())
                        {
                            flags.insert("SEC quarterly data conflict".into());
                        }
                        quarterly = record;
                    }
                }
                if !exhibits.is_empty() && result.get("attributed") != Some(&json!(true)) {
                    flags.insert("incomplete cross-document numeric reconciliation".into());
                }
                evidence = json!({"hash":digest,"document":file,"checks":result});
            }
            Err(err) => {
                flags.insert("supporting document failed validation".into());
                evidence = json!({"hash":digest,"document":file,"error":err.to_string()});
            }
        }
    }
    if joint && !verified_joint {
        flags.insert("joint filing requires issuer-specific fact attribution".into());
    }
    let exemption = if row.form == "10-K"
        && report.issues.contains("key annual item 1A not located")
        && !report.lines.iter().any(|l| {
            l.trim_end_matches(['.', ':'])
                .eq_ignore_ascii_case("risk factors")
        })
        && report.items.iter().any(|v| v.item == "1")
        && report.items.iter().any(|v| v.item == "7")
    {
        filing::smaller_reporting_company(&report.lines)
    } else {
        None
    };
    let host_only = evidence.pointer("/checks/host_only") == Some(&json!(true));
    let verified_balances = quarterly.get("verified") == Some(&json!(true));
    let verified_host = host_only
        && verified_balances
        && evidence.pointer("/checks/attributed") == Some(&json!(true));
    if host_only && !verified_host {
        verified_joint = false;
        flags.insert("host-only mapping needs independent balance sheet".into());
    }
    let remaining: BTreeSet<_> = report
        .issues
        .iter()
        .filter(|issue| {
            if exemption.is_some() && issue.as_str() == "key annual item 1A not located" {
                return false;
            }
            if verified_submission
                && issue.as_str() == "expected issuer CIK cannot be verified from document"
            {
                return false;
            }
            !(verified_joint || verified_host)
                || !matches!(
                    issue.as_str(),
                    "conflicting issuer CIKs in filing"
                        | "cover CIK lacks a matching SEC context"
                        | "inline issuer CIK mismatch"
                )
        })
        .cloned()
        .collect();
    if recovered.is_some()
        && (!verified_balances || evidence.pointer("/checks/attributed") != Some(&json!(true)))
    {
        flags.insert("recovered instance needs independent financial validation".into());
    }
    let historical_sic = drift
        && history.is_some()
        && verified_balances
        && !joint
        && sic != Some("6189")
        && input.sic.as_deref() != Some("6189");
    if drift && !historical_sic {
        flags.insert("SEC industry codes differ".into());
    }
    // Recompute parser-dependent checks. Preserve external evidence gaps,
    // including any future flag this version does not understand.
    let concepts = &report.cover_facts;
    let types = concepts.get("dei:DocumentType");
    if !types
        .is_some_and(|t| t.len() == 1 && t.iter().all(|v| v.trim().eq_ignore_ascii_case(&row.form)))
    {
        flags.insert("missing or inconsistent inline form".into());
    }
    if !concepts.contains_key("dei:AmendmentFlag") {
        flags.insert("missing amendment evidence".into());
    }
    if report.report_period_end.is_none() || report.report_period_end != row.indexed_period {
        flags.insert("missing or inconsistent report period".into());
    }
    if report.items.is_empty() {
        flags.insert("missing item boundaries".into());
    }
    for reason in &row.cross_checks {
        if recovered.is_some()
            && verified_balances
            && reason == "Inline facts absent despite Submissions indicator"
            && report.inline_xbrl.is_some()
        {
            continue;
        }

        if !matches!(
            reason.as_str(),
            "Cover form not found" | "Missing report period" | "No items located"
        ) {
            flags.insert(reason.clone());
        }
    }
    if row.companyfacts_count == 0 {
        flags.insert("no corroborating Companyfacts observations".into());
    }
    if !report.amendment && row.companyfacts_at_period_end == 0 {
        flags.insert("no period-end Companyfacts observations".into());
    }
    // Companyfacts omits many dimensional subsidiary observations. Permit
    // a scoped result only for a fully mapped member or single issuer
    // corroborated by the SEC quarterly tables. Never waive a disagreement.
    let mut coverage_gaps = BTreeSet::new();
    let verified_member = verified_joint
        && ["coreg", "consolidated_member"].iter().any(|k| {
            quarterly
                .get(k)
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
        });
    if (verified_member || check_single)
        && row.companyfacts_count == 0
        && row.form == "10-K"
        && verified_balances
    {
        for gap in [
            "no corroborating Companyfacts observations",
            "no period-end Companyfacts observations",
            "Inline facts but no matching Companyfacts observations",
            "Companyfacts issuer identity unverified",
        ] {
            if flags.remove(gap) {
                coverage_gaps.insert(gap);
            }
        }
    }
    let status = if member.is_none() {
        "unverified"
    } else if abs {
        "asset_backed"
    } else if joint && !verified_joint {
        "joint_review"
    } else if remaining.is_empty() && flags.is_empty() {
        "resolved"
    } else {
        "review"
    };
    let scoped_only =
        joint || host_only || historical_sic || !coverage_gaps.is_empty() || recovered.is_some();
    let equities = match (&report.inline_xbrl, &report.report_period_end) {
        (Some(doc), Some(period)) if status == "resolved" && !scoped_only && row.form == "10-K" => {
            super::watchlist::equities(doc, &row.cik, period)
        }
        _ => BTreeSet::new(),
    };
    let action = match status {
        "resolved" if scoped_only => "use_scoped_facts_only",
        "resolved" => "ready_for_screen",
        "unverified" => "check_sec_detail",
        "asset_backed" => "separate_asset_backed_analysis",
        "joint_review" => "attribute_facts_by_registrant",
        _ if remaining
            .iter()
            .any(|s| s.contains("amendment flag") || s.contains("form type mismatch")) =>
        {
            "reconcile_amendment"
        }
        _ if remaining.iter().any(|s| s.contains("CIK")) => "verify_cover_identity",
        _ if remaining.iter().any(|s| s.contains("period")) => "verify_reporting_period",
        _ if !remaining.is_empty() => "inspect_primary",
        _ => "reconcile_external_evidence",
    };
    let path = format!(
        "https://www.sec.gov/Archives/edgar/data/{}/{}/",
        row.cik.trim_start_matches('0'),
        row.accession.replace('-', "")
    );
    let corrected: Vec<_> = row
        .issues
        .iter()
        .filter(|i| !report.issues.contains(*i))
        .collect();
    Ok(
        json!({"cik":row.cik,"accession":row.accession,"form":row.form,"filed":row.filed,
        "raw_hash":row.raw_hash,"previous_hash":row.parsed_hash,"parsed_hash":hash,
        "detail_hash":detail_hash,"detail_cik":source_cik,"filer_count":count,"sic":sic,
        "report_period":report.report_period_end,"item_count":report.items.len(),
        "recovery":recovery,"smaller_reporting_company_line":exemption,"registration":history,"sic_at_filing_only":historical_sic,"quarterly":quarterly,"companyfacts_gaps":coverage_gaps,"evidence":evidence,"remaining_issues":remaining,"status":status,"action":action,"equity_symbols":equities,"primary_url":format!("{path}{}",row.primary),"removed_warnings":corrected,"issues":report.issues,"holds":flags}),
    )
}
pub(super) struct Output<'a> {
    pub path: &'a Path,
    pub watchlist: Option<&'a Path>,
    pub prior: Option<&'a Path>,
    pub statements: Vec<(&'a Path, &'a str)>,
    pub indexes: &'a [std::path::PathBuf],
    pub history: Option<(&'a Path, &'a Path)>,
}
pub(super) fn run(
    details: &Connection,
    store: &Objects<'_>,
    rows: &[Row],
    path: &Path,
    objects: &Path,
    output: Output<'_>,
) -> Result<()> {
    let statements = output
        .statements
        .into_iter()
        .map(|(path, digest)| super::statements::Statements::load(path, digest, rows))
        .collect::<Result<Vec<_>>>()?;
    let required = output
        .prior
        .map(|p| super::supplement::selected(rows, p))
        .transpose()?
        .unwrap_or_default();
    let lock = File::open(path)?;
    lock.try_lock_shared()?;
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let archive = Objects {
        dir: objects,
        gzip: false,
    };
    let notices = output
        .history
        .map(|_| super::notices::load(&db, details, store, rows))
        .transpose()?;
    let mut registration = output
        .history
        .map(|(prior, path)| super::registration::load(path, &db, details, store, rows, prior))
        .transpose()?
        .unwrap_or_default();
    super::master::confirm(output.indexes, rows, &mut registration)?;
    let mut inputs = Vec::new();
    for row in rows {
        let sic:Option<String>=db.query_row("select i.sic from jobs j join issuers i using(cik)
            where j.cik=? and j.accession=? and j.form=? and j.filed=? and j.primary_doc=? and j.raw_hash=? and j.parsed_hash=? and j.state in ('review','parsed')",
            params![row.cik,row.accession,row.form,row.filed,row.primary,row.raw_hash,row.parsed_hash],|r|r.get(0))
            .map_err(|e|format!("archive mismatch for {} {}: {e}",row.cik,row.accession))?;
        let detail: Option<(String, String)> = details
            .query_row(
                "select cik,hash from details where accession=?",
                [&row.accession],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let extra = if let Some((cik, h)) = &detail {
            let detail_json: Value = serde_json::from_slice(&store.load(h)?)?;
            let name = super::supplement::filename(&detail_json, &row.accession)?;
            let hash: Option<String> = details
                .query_row(
                    "select hash from supplements where accession=? and cik=? and doc=?",
                    params![row.accession, cik, name],
                    |r| r.get(0),
                )
                .optional()?;
            hash.map(|digest| (name, digest))
        } else {
            None
        };
        if extra.is_none() && required.contains(&row.accession) {
            return Err(format!(
                "missing required supplemental evidence for {}",
                row.accession
            )
            .into());
        }
        let mut sources = statements.iter().filter(|s| s.contains(&row.accession));
        let source = sources.next();
        if sources.next().is_some() {
            return Err("accession in multiple SEC quarterly ZIPs".into());
        }
        let reg = registration.get(&(row.cik.clone(), row.accession.clone()));
        if reg.is_some() && extra.is_none() {
            return Err("missing corroborated supplement".into());
        }
        let recovery = if reg.is_some()
            && extra
                .as_ref()
                .is_some_and(|(name, _)| name.ends_with(".xml"))
            && row
                .issues
                .iter()
                .any(|s| s.starts_with("inline XBRL unavailable"))
        {
            details
                .query_row(
                    "select hash from supplements where cik=? and accession=? and doc=?",
                    params![row.cik, row.accession, format!("{}.txt", row.accession)],
                    |r| r.get(0),
                )
                .optional()?
        } else {
            None
        };
        inputs.push(Input {
            recovery,
            statements: source,
            registration: reg,
            row,
            detail,
            sic,
            extra,
        });
    }
    let mut counts = BTreeMap::<String, usize>::new();
    let mut candidates = super::watchlist::Candidates::default();
    let mut writer = BufWriter::new(File::create_new(output.path)?);
    for group in inputs.chunks(90) {
        let results = std::thread::scope(|scope| -> Result<Vec<Value>> {
            let archive = &archive;
            let handles = group
                .chunks(30)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|input| check(input, archive, store).map_err(|e| e.to_string()))
                            .collect::<std::result::Result<Vec<_>, _>>()
                    })
                })
                .collect::<Vec<_>>();
            let mut results = Vec::new();
            for handle in handles {
                results.extend(handle.join().map_err(|_| "reparse worker stopped")??);
            }
            Ok(results)
        })?;
        for (input, mut value) in group.iter().zip(results) {
            if let Some(notices) = &notices {
                super::notices::apply(
                    &mut value,
                    notices
                        .get(&input.row.cik)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                );
            }
            let status = value
                .get("status")
                .and_then(Value::as_str)
                .ok_or("missing disposition")?;
            let symbols = value
                .get("equity_symbols")
                .and_then(Value::as_array)
                .ok_or("no equity symbol list")?;
            candidates.add(
                &input.row.cik,
                &input.row.accession,
                &input.row.form,
                if value.get("action").and_then(Value::as_str) == Some("use_scoped_facts_only") {
                    "scoped"
                } else {
                    status
                },
                symbols,
            );
            let n = counts.entry(status.to_owned()).or_default();
            *n = n.saturating_add(1);
            writeln!(writer, "{value}")?;
        }
        writer.flush()?;
    }
    writer.get_ref().sync_all()?;
    println!("{}", serde_json::to_string(&counts)?);
    if counts.contains_key("unverified") {
        return Err("unverified filing details".into());
    }
    if let Some(path) = output.watchlist {
        candidates.write(&db, path)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) fn sample() -> (Row, Value) {
        let row = Row {
            cik: "0000000002".into(),
            accession: "0000000001-26-000001".into(),
            form: "10-K".into(),
            filed: "2026-01-19".into(),
            primary: "both.htm".into(),
            raw_hash: String::new(),
            parsed_hash: String::new(),
            indexed_period: Some("2025-12-31".into()),
            cross_checks: vec![],
            companyfacts_count: 1,
            companyfacts_at_period_end: 1,
            issues: vec![],
        };
        let detail = json!({"filersInfo":{"count":2,"filers":[
                {"cik":"0000000001","form-type":"10-K","assigned-sic":"6798"},
                {"cik":"0000000002","form-type":"10-K","assigned-sic":"6189"}]},
            "filingInfo":{"period":"2025-12-31","type":"10-K","withdrawn-flag":"N","filing-date":"2026-01-19","accno":"0000000001-26-000001"},
            "filingDocs":{"format-files":{"files":[{"doc":"both.htm","seq":1,"type":"10-K"}]}}});
        (row, detail)
    }
    #[test]
    fn joint_filer_gets_its_own_classification() {
        let (row, d) = sample();
        assert!(
            matches!(membership(&d,&row,"0000000001"),Ok(m) if m.count==2&&m.sic.as_deref()==Some("6189"))
        );
        assert!(membership(&d, &row, "0000000003").is_err());
    }
    #[test]
    fn reject_wrong_filer_withdrawal_mismatched_date_or_document() -> Result<()> {
        let (row, d) = sample();
        for (path, val) in [
            ("/filersInfo/count", json!(1)),
            ("/filersInfo/filers/0/cik", json!("0000000002")),
            ("/filersInfo/filers/1/cik", json!("0000000003")),
            ("/filersInfo/filers/1/form-type", json!("10-K/A")),
            ("/filingInfo/withdrawn-flag", json!("Y")),
            ("/filingInfo/period", json!("2024-12-31")),
            ("/filingInfo/filing-date", json!("2026-01-18")),
            ("/filingInfo/accno", json!("0000000001-26-000002")),
            ("/filingDocs/format-files/files/0/doc", json!("other.htm")),
            ("/filingDocs/format-files/files/0/seq", json!(2)),
        ] {
            let mut changed = d.clone();
            *changed.pointer_mut(path).ok_or("fixture path")? = val;
            if membership(&changed, &row, "0000000001").is_ok() {
                return Err(format!("accepted invalid {path}").into());
            }
        }
        Ok(())
    }
}
