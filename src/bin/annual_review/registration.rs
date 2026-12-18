//! Compare the contemporaneous accession header with the pinned bulk
//! submissions history. A false amendment flag stays an open conflict.
use super::{Connection, File, Objects, Path, Result, Row, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(super) struct Registration {
    pub header: String,
    pub exhibits: BTreeMap<String, String>,
    pub history: Value,
}

fn text<'a>(recent: &'a Value, key: &str, i: usize) -> Result<&'a str> {
    recent
        .get(key)
        .and_then(|v| v.get(i))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("invalid recent {key} at {i}").into())
}
fn timestamp(recent: &Value, i: usize) -> Result<OffsetDateTime> {
    Ok(OffsetDateTime::parse(
        text(recent, "acceptanceDateTime", i)?,
        &Rfc3339,
    )?)
}
fn history(record: &Value, row: &Row) -> Result<Value> {
    if record.get("cik").and_then(Value::as_str) != Some(&row.cik) {
        return Err("submissions issuer mismatch".into());
    }
    let recent = record
        .pointer("/filings/recent")
        .ok_or("no recent submissions")?;
    let accessions = recent
        .get("accessionNumber")
        .and_then(Value::as_array)
        .ok_or("no accession list")?;
    let mut indexes = accessions
        .iter()
        .enumerate()
        .filter(|(_, a)| a.as_str() == Some(&row.accession))
        .map(|(i, _)| i);
    let i = indexes.next().ok_or("missing submission")?;
    if indexes.next().is_some()
        || text(recent, "form", i)? != row.form
        || text(recent, "primaryDocument", i)? != row.primary
        || text(recent, "filingDate", i)? != row.filed
        || Some(text(recent, "reportDate", i)?) != row.indexed_period.as_deref()
    {
        return Err("submissions record mismatch".into());
    }
    let accepted = timestamp(recent, i)?;
    let mut originals = Vec::new();
    if let Some(base) = row.form.strip_suffix("/A") {
        for (j, accession) in accessions.iter().enumerate() {
            if text(recent, "form", j)? == base
                && text(recent, "reportDate", j)? == text(recent, "reportDate", i)?
                && text(recent, "filingDate", j)? <= row.filed.as_str()
                && timestamp(recent, j)? < accepted
            {
                originals.push(json!({"accession":accession,"filed":text(recent,"filingDate",j)?,
                "accepted_utc":text(recent,"acceptanceDateTime",j)?,"primary":text(recent,"primaryDocument",j)?}));
            }
        }
    }
    let bool_field = |key: &str| -> Result<bool> {
        match recent
            .get(key)
            .and_then(|v| v.get(i))
            .and_then(Value::as_u64)
        {
            Some(0) => Ok(false),
            Some(1) => Ok(true),
            _ => Err(format!("invalid {key} flag").into()),
        }
    };
    Ok(
        json!({"snapshot_sic":record.get("sic"),"file_number":text(recent,"fileNumber",i)?,
        "film_number":text(recent,"filmNumber",i)?,"accepted_utc":text(recent,"acceptanceDateTime",i)?,
        "is_xbrl":bool_field("isXBRL")?,"is_inline":bool_field("isInlineXBRL")?,"original_candidates":originals}),
    )
}

type Key = (String, String);
pub(super) fn load(
    path: &Path,
    db: &Connection,
    cache: &Connection,
    store: &Objects<'_>,
    rows: &[Row],
    prior: &Path,
) -> Result<BTreeMap<Key, Registration>> {
    let wanted = super::supplement::selected_rows(rows, prior)?;
    let snapshot: String = db.query_row("select config from snapshot", [], |r| r.get(0))?;
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    let digest = format!("{:x}", hasher.finalize());
    if serde_json::from_str::<Value>(&snapshot)?
        .get("submissions_sha256")
        .and_then(Value::as_str)
        != Some(&digest)
    {
        return Err("submissions ZIP differs from archive snapshot".into());
    }
    file.rewind()?;
    let mut zip = zip::ZipArchive::new(file)?;
    let mut out = BTreeMap::new();
    for row in rows {
        let key = (row.cik.clone(), row.accession.clone());
        if !wanted.contains(&key) {
            continue;
        }
        let mut bytes = Vec::new();
        const LIMIT: u64 = 32 * 1024 * 1024;
        zip.by_name(&format!("CIK{}.json", row.cik))?
            .take(LIMIT.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len())? > LIMIT {
            return Err("oversized issuer history".into());
        }
        let mut history = history(&serde_json::from_slice(&bytes)?, row)
            .map_err(|e| format!("{} {}: {e}", row.cik, row.accession))?;
        let (cik, detail): (String, String) = cache.query_row(
            "select cik,hash from details where accession=?",
            [&row.accession],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let get = |name: &str| -> Result<String> {
            cache
                .query_row(
                    "select hash from supplements where accession=? and cik=? and doc=?",
                    params![row.accession, cik, name],
                    |r| r.get(0),
                )
                .map_err(|e| format!("missing evidence for {} {name}: {e}", row.accession).into())
        };
        let header = get(&format!("{}.hdr.sgml", row.accession))?;
        let mut exhibits = BTreeMap::new();
        for name in super::supplement::exhibits(&serde_json::from_slice(&store.load(&detail)?)?)? {
            exhibits.insert(name.clone(), get(&name)?);
        }
        let fields = history.as_object_mut().ok_or("invalid history")?;
        fields.insert("submissions_sha256".into(), json!(digest));
        fields.insert("header_sha256".into(), json!(header));
        fields.insert("inline_exhibits".into(), json!(exhibits));
        out.insert(
            key,
            Registration {
                header,
                exhibits,
                history,
            },
        );
    }
    Ok(out)
}

fn field<'a>(text: &'a str, key: &str) -> Result<Option<&'a str>> {
    let mut fields = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix(key))
        .map(str::trim);
    let first = fields.next();
    if fields.next().is_some() {
        return Err(format!("duplicate header field {key}").into());
    }
    Ok(first)
}

impl Registration {
    pub(super) fn validate(
        &self,
        bytes: &[u8],
        row: &Row,
        detail: &Value,
        ids: &BTreeSet<String>,
        sic: Option<&str>,
        snapshot_sic: Option<&str>,
    ) -> Result<()> {
        let header = std::str::from_utf8(bytes)?;
        let mut sections = header.split("<FILER>");
        let top = sections.next().ok_or("missing SEC header")?;
        let accepted = detail
            .pointer("/filingInfo/acceptance-datetime")
            .and_then(Value::as_str)
            .ok_or("missing acceptance time")?
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>();
        let utc = OffsetDateTime::parse(
            self.history
                .get("accepted_utc")
                .and_then(Value::as_str)
                .ok_or("missing submissions timestamp")?,
            &Rfc3339,
        )?;
        let local = screener::calendar::eastern_time_for(utc)?;
        let format = time::format_description::parse_borrowed::<2>(
            "[year][month][day][hour][minute][second]",
        )?;
        if local.format(&format)? != accepted {
            return Err("submissions and EDGAR acceptance instants differ".into());
        }
        let count = detail
            .pointer("/filingInfo/public-document-count")
            .and_then(Value::as_u64)
            .ok_or("missing document count")?;
        if !header.starts_with("<SEC-HEADER>")
            || !header.trim_end().ends_with("</SEC-HEADER>")
            || field(top, "<ACCESSION-NUMBER>")? != Some(&row.accession)
            || field(top, "<TYPE>")? != Some(&row.form)
            || field(top, "<FILING-DATE>")? != Some(&row.filed.replace('-', ""))
            || field(top, "<ACCEPTANCE-DATETIME>")? != Some(&accepted)
            || field(top, "<PERIOD>")?
                != Some(
                    &row.indexed_period
                        .as_ref()
                        .ok_or("no period")?
                        .replace('-', ""),
                )
            || field(top, "<PUBLIC-DOCUMENT-COUNT>")? != Some(&count.to_string())
            || self
                .history
                .get("snapshot_sic")
                .and_then(Value::as_str)
                .unwrap_or_default()
                != snapshot_sic.unwrap_or_default()
        {
            return Err("archived metadata and header disagree".into());
        }
        let mut found = BTreeSet::new();
        for section in sections {
            let (body, _) = section.split_once("</FILER>").ok_or("incomplete filer")?;
            let id = field(body, "<CIK>")?.ok_or("no header CIK")?;
            if !found.insert(id.to_owned()) || field(body, "<FORM-TYPE>")? != Some(&row.form) {
                return Err("invalid header filer".into());
            }
            if id == row.cik
                && (field(body, "<ASSIGNED-SIC>")? != sic
                    || field(body, "<FILE-NUMBER>")?
                        != self.history.get("file_number").and_then(Value::as_str)
                    || field(body, "<FILM-NUMBER>")?
                        != self.history.get("film_number").and_then(Value::as_str))
            {
                return Err("header issuer identifiers disagree".into());
            }
        }
        if &found != ids {
            return Err("header filer set differs".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn amendment_requires_earlier_acceptance_even_on_same_day() -> Result<()> {
        let (mut r, _) = super::super::resolve::tests::sample();
        r.form = "10-K/A".into();
        let mut v = json!({"cik":r.cik,"filings":{"recent":{
            "accessionNumber":[r.accession,"original","later","different_year"],
            "form":["10-K/A","10-K","10-K","10-K"],
            "primaryDocument":[r.primary,"before.htm","later.htm","other.htm"],
            "filingDate":[r.filed,r.filed,r.filed,r.filed],
            "reportDate":["2025-12-31","2025-12-31","2025-12-31","2024-12-31"],
            "acceptanceDateTime":["2026-01-19T16:00:02Z","2026-01-19T16:00:01Z","2026-01-19T16:00:03Z","2026-01-19T15:00:00Z"],
            "isXBRL":[1],"isInlineXBRL":[1],"fileNumber":["001"],"filmNumber":["77"]
        }}});
        let h = history(&v, &r)?;
        if h.pointer("/original_candidates/0/accession") != Some(&json!("original"))
            || h.pointer("/original_candidates/1").is_some()
        {
            return Err("incorrect parent".into());
        }
        *v.pointer_mut("/filings/recent/accessionNumber/1")
            .ok_or("test accession")? = json!(r.accession);
        if history(&v, &r).is_ok() || field("<CIK>1\n<CIK>2", "<CIK>").is_ok() {
            return Err("accepted duplicate identity".into());
        }
        Ok(())
    }
}
