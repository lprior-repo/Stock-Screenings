//! Supplemental evidence for amendments, damaged deliveries and subsequent
//! reports. Do not presume that an amendment cures a non-reliance notice.
use super::{
    BTreeMap, BTreeSet, Connection, File, Objects, OptionalExtension, Path, Result, Row,
    SecDocumentFetcher, params,
};
use screener::{
    dossier::{ixbrl, sections::render_document},
    error::Error,
    model::MAX_PAYLOAD_BYTES,
};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};

type Key = (String, String);
pub(super) fn strval<'a>(r: &'a Value, k: &str) -> Result<&'a str> {
    r.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing {k}").into())
}
pub(super) fn ledger(rows: &[Row], path: &Path) -> Result<BTreeMap<Key, Value>> {
    let wanted = super::supplement::selected_rows(rows, path)?;
    let mut out = BTreeMap::new();
    for l in BufReader::new(File::open(path)?).lines() {
        let v: Value = serde_json::from_str(&l?)?;
        let key = (strval(&v, "cik")?.into(), strval(&v, "accession")?.into());
        if wanted.contains(&key) {
            out.insert(key, v);
        }
    }
    Ok(out)
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Source {
    pub cik: String,
    pub accession: String,
    pub form: String,
    pub filed: String,
    pub doc: String,
    pub hash: Option<String>,
}
impl Source {
    fn cache_key(&self) -> String {
        if self.form == "SGML" {
            self.doc.clone()
        } else {
            self.accession.clone()
        }
    }
    pub(super) fn url(&self) -> String {
        format!(
            "https://www.sec.gov/Archives/edgar/data/{}/{}/{}",
            self.cik.trim_start_matches('0'),
            self.accession.replace('-', ""),
            self.doc
        )
    }
    pub(super) fn data(
        &self,
        archive: &Objects<'_>,
        store: &Objects<'_>,
        db: &Connection,
    ) -> Result<Vec<u8>> {
        if let Some(h) = &self.hash {
            return archive.read(h, MAX_PAYLOAD_BYTES);
        }
        let h = self
            .cached(db)?
            .ok_or_else(|| format!("run fetch-related for {}", self.accession))?;
        store.read(&h, MAX_PAYLOAD_BYTES)
    }
    fn cached(&self, db: &Connection) -> Result<Option<String>> {
        Ok(db
            .query_row(
                "select hash from supplements where accession=? and cik=? and doc=?",
                params![self.accession, self.cik, self.doc],
                |r| r.get(0),
            )
            .optional()?)
    }
}

pub(super) fn list(db: &Connection, prior: &BTreeMap<Key, Value>) -> Result<Vec<Source>> {
    let mut found = BTreeMap::new();
    let mut add = |s: Source| -> Result<()> {
        if s.accession.len() != 20
            || !s.accession.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 10 | 13) {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
            || s.doc.is_empty()
            || !s
                .doc
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err("invalid related source identifier".into());
        }
        if found
            .insert(
                (s.cik.clone(), s.accession.clone(), s.doc.clone()),
                s.clone(),
            )
            .is_some_and(|old| old != s)
        {
            return Err("conflicting source".into());
        }
        Ok(())
    };
    for ((cik, accession), r) in prior {
        if let Some(parents) = r
            .pointer("/registration/original_candidates")
            .and_then(Value::as_array)
        {
            for parent in parents {
                let a = strval(parent, "accession")?;
                let filed = strval(parent, "filed")?;
                let doc = strval(parent, "primary")?;
                let form = strval(r, "form")?
                    .strip_suffix("/A")
                    .ok_or("invalid parent")?;
                add(Source {
                    cik: cik.clone(),
                    accession: a.into(),
                    form: "HEADER".into(),
                    filed: filed.into(),
                    doc: format!("{a}.hdr.sgml"),
                    hash: None,
                })?;
                let hash:Option<String>=db.query_row("select raw_hash from jobs where cik=? and accession=? and filed=? and primary_doc=? and form=?",params![cik,a,filed,doc,form],|v|v.get(0)).optional()?.flatten();
                add(Source {
                    cik: cik.clone(),
                    accession: a.into(),
                    form: form.into(),
                    filed: filed.into(),
                    doc: doc.into(),
                    hash,
                })?;
            }
        }
        if r.pointer("/evidence/error").is_some()
            && r.pointer("/registration/is_inline") == Some(&json!(true))
        {
            add(Source {
                cik: cik.clone(),
                accession: accession.clone(),
                form: "SGML".into(),
                filed: strval(r, "filed")?.into(),
                doc: format!("{accession}.txt"),
                hash: None,
            })?;
        }
        if let Some(date) = r
            .get("non_reliance_notices")
            .and_then(Value::as_array)
            .and_then(|ns| ns.iter().filter_map(|v| v.get("filed")?.as_str()).min())
        {
            let mut q=db.prepare("select accession,form,filed,primary_doc,raw_hash from jobs where cik=? and filed>=? and form in ('10-Q','10-Q/A','10-K','10-K/A','8-K/A')")?;
            for s in q.query_map(params![cik, date], |v| {
                Ok(Source {
                    cik: cik.clone(),
                    accession: v.get(0)?,
                    form: v.get(1)?,
                    filed: v.get(2)?,
                    doc: v.get(3)?,
                    hash: v.get(4)?,
                })
            })? {
                add(s?)?;
            }
        }
    }
    Ok(found.into_values().collect())
}
pub(super) fn fetch(
    sources: Vec<Source>,
    db: &Connection,
    store: &Objects<'_>,
    mut client: SecDocumentFetcher,
) -> Result<()> {
    let mut failed = false;
    for source in sources {
        if source.hash.is_some() {
            continue;
        }
        if let Some(h) = source.cached(db)? {
            store.read(&h, MAX_PAYLOAD_BYTES)?;
            continue;
        }
        let data = match client.document(&source.cik, &source.accession, &source.doc, false) {
            Ok(d) => d,
            Err(Error::Source(reason)) => {
                eprintln!("{} {reason}", source.accession);
                failed = true;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let valid = if matches!(source.form.as_str(), "SGML" | "HEADER") {
            super::supplement::valid_response(&source.doc, &source.accession, &data)
        } else {
            data.windows(5).any(|v| v.eq_ignore_ascii_case(b"<html"))
                && data.windows(7).any(|v| v.eq_ignore_ascii_case(b"</html>"))
        };
        if !valid {
            eprintln!("{} invalid report", source.accession);
            failed = true;
            continue;
        }
        let hash = store.put(&data)?;
        db.execute(
            "insert into supplements(accession,cik,doc,hash) values(?,?,?,?)",
            params![source.accession, source.cik, source.doc, hash],
        )?;
        println!("{} {hash}", source.cache_key());
    }
    if failed {
        return Err("missing related reports".into());
    }
    Ok(())
}
fn values(doc: &screener::dossier::types::IxbrlDocument, concept: &str) -> BTreeSet<String> {
    doc.facts
        .iter()
        .filter(|f| f.concept == concept && !f.nil)
        .map(|f| {
            let raw = f.text.trim();
            if concept == "dei:AmendmentFlag" {
                return f
                    .amendment_flag()
                    .map_or_else(|| "unknown".to_string(), |v| v.to_string());
            }
            if concept == "dei:DocumentPeriodEndDate" {
                for fmt in [
                    "[year]-[month]-[day]",
                    "[month repr:long case_sensitive:false] [day padding:none], [year]",
                    "[month padding:none]/[day padding:none]/[year]",
                ] {
                    if let Ok(format) = time::format_description::parse_borrowed::<2>(fmt)
                        && let Ok(day) = time::Date::parse(raw, &format)
                    {
                        return day.to_string();
                    }
                }
            }
            raw.to_owned()
        })
        .collect()
}
pub(super) fn quote(line: usize, text: &str) -> Value {
    json!({"line":line.saturating_add(1),"sha256":screener::model::sha256(text.as_bytes()),"excerpt":text.chars().take(340).collect::<String>()})
}
pub(super) fn summarize(source: &Source, bytes: &[u8]) -> Result<Value> {
    let text = String::from_utf8_lossy(bytes);
    let (lines, _) = render_document(&text)?;
    let doc = ixbrl::parse_ixbrl(bytes);
    let mut info = json!({"accession":source.accession,"form":source.form,"filed":source.filed,"url":source.url(),"raw_hash":screener::model::sha256(bytes)});
    match doc {
        Ok(d) if !d.truncated => {
            info.as_object_mut()
                .ok_or("evidence is not an object")?
                .insert(
                    "ciks".into(),
                    json!(values(&d, "dei:EntityCentralIndexKey")),
                );
            info.as_object_mut()
                .ok_or("evidence is not an object")?
                .insert("types".into(), json!(values(&d, "dei:DocumentType")));
            info.as_object_mut()
                .ok_or("evidence is not an object")?
                .insert(
                    "periods".into(),
                    json!(values(&d, "dei:DocumentPeriodEndDate")),
                );
            info.as_object_mut()
                .ok_or("evidence is not an object")?
                .insert(
                    "amendment_flags".into(),
                    json!(values(&d, "dei:AmendmentFlag")),
                );
            info.as_object_mut()
                .ok_or("evidence is not an object")?
                .insert(
                    "restatement_flags".into(),
                    json!(values(&d, "dei:DocumentFinStmtErrorCorrectionFlag")),
                );
            info.as_object_mut()
                .ok_or("evidence is not an object")?
                .insert(
                    "balance_sheet_tags".into(),
                    json!(
                        d.facts
                            .iter()
                            .filter(|f| f.concept == "us-gaap:Assets" && !f.nil)
                            .count()
                    ),
                );
        }
        Ok(_) => {
            info.as_object_mut()
                .ok_or("evidence is not an object")?
                .insert("error".into(), json!("truncated"));
        }
        Err(e) => {
            info.as_object_mut()
                .ok_or("evidence is not an object")?
                .insert("error".into(), json!(e.to_string()));
        }
    }
    let mut excerpts = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        if lower.len() > 50
            && [
                "should no longer be relied",
                "previously issued financial",
                "restat",
                "non-reliance",
                "material error",
                "amendment no.",
                "sole purpose",
            ]
            .iter()
            .any(|s| lower.contains(s))
        {
            excerpts.push(quote(i, line));
            if excerpts.len() == 4 {
                break;
            }
        }
    }
    info.as_object_mut()
        .ok_or("evidence is not an object")?
        .insert("references".into(), json!(excerpts));
    Ok(info)
}

pub(super) fn original_header(
    source: &Source,
    bytes: &[u8],
    parent: &Value,
    period: &str,
) -> Result<Value> {
    let text = std::str::from_utf8(bytes)?;
    let mut sections = text.split("<FILER>");
    let top = sections.next().ok_or("missing header")?;
    let accepted = time::OffsetDateTime::parse(
        strval(parent, "accepted_utc")?,
        &time::format_description::well_known::Rfc3339,
    )?;
    let local = screener::calendar::eastern_time_for(accepted)?.format(
        &time::format_description::parse_borrowed::<2>("[year][month][day][hour][minute][second]")?,
    )?;
    let mut matches = 0usize;
    let field = super::supplement::field;
    for s in sections {
        let (body, _) = s.split_once("</FILER>").ok_or("unclosed parent filer")?;
        if field(body, "<CIK>") == Some(source.cik.as_str())
            && field(body, "<FORM-TYPE>") == Some("10-K")
        {
            matches = matches.saturating_add(1)
        }
    }
    if matches != 1
        || !text.starts_with("<SEC-HEADER>")
        || !text.trim_end().ends_with("</SEC-HEADER>")
        || field(top, "<ACCESSION-NUMBER>") != Some(source.accession.as_str())
        || field(top, "<TYPE>") != Some("10-K")
        || field(top, "<ACCEPTANCE-DATETIME>") != Some(local.as_str())
        || field(top, "<FILING-DATE>") != Some(source.filed.replace('-', "").as_str())
        || field(top, "<PERIOD>") != Some(period.replace('-', "").as_str())
    {
        return Err(format!("conflicting original header {}", source.accession).into());
    }
    Ok(
        json!({"url":source.url(),"sha256":screener::model::sha256(bytes),"accepted_eastern":local,"period":period,"cik":source.cik}),
    )
}
