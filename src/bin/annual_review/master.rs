//! Read EDGAR quarterly master indexes without relying on company names.
//! Older releases can contain non-UTF8 names. Compare only ASCII fields.
use super::{File, PathBuf, Result, Row, registration::Registration};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Read};

type Key = (String, String);
struct Entry {
    form: String,
    filed: String,
    digest: String,
}
fn lookup(entries: &BTreeMap<Key, Entry>, key: &Key, form: &str, filed: &str) -> Result<String> {
    let entry = entries
        .get(key)
        .ok_or_else(|| format!("no master index entry for {key:?}"))?;
    if entry.form != form || entry.filed != filed {
        return Err(format!("master index mismatch for {key:?}").into());
    }
    Ok(entry.digest.clone())
}
fn ingest(
    data: &[u8],
    wanted: &BTreeMap<Key, Registration>,
    entries: &mut BTreeMap<Key, Entry>,
) -> Result<()> {
    let mut lines = data.split(|v| *v == b'\n');
    if !lines.any(|line| line.trim_ascii() == b"CIK|Company Name|Form Type|Date Filed|Filename") {
        return Err("missing master index columns".into());
    }
    let hash = screener::model::sha256(data);
    for line in lines {
        let mut parts = line.trim_ascii_end().rsplitn(4, |b| *b == b'|');
        let (Some(path), Some(date), Some(form), Some(rest)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if !matches!(form, b"10-K" | b"10-K/A" | b"10-KT" | b"10-KT/A") {
            continue;
        }
        let Some(id) = rest.split(|b| *b == b'|').next() else {
            continue;
        };
        let cik = std::str::from_utf8(id)?;
        let Some(acc) = std::str::from_utf8(path)?
            .rsplit('/')
            .next()
            .and_then(|s| s.strip_suffix(".txt"))
        else {
            continue;
        };
        let key = (format!("{cik:0>10}"), acc.to_owned());
        if !wanted.contains_key(&key) && form.ends_with(b"/A") {
            continue;
        }
        if id.is_empty()
            || !id.iter().all(u8::is_ascii_digit)
            || path != format!("edgar/data/{cik}/{acc}.txt").as_bytes()
        {
            return Err("inconsistent master index path".into());
        }
        let item = Entry {
            form: std::str::from_utf8(form)?.into(),
            filed: std::str::from_utf8(date)?.into(),
            digest: hash.clone(),
        };
        if entries.insert(key, item).is_some() {
            return Err("duplicate master index entry".into());
        }
    }
    Ok(())
}

pub(super) fn confirm(
    paths: &[PathBuf],
    rows: &[Row],
    registrations: &mut BTreeMap<Key, Registration>,
) -> Result<()> {
    let mut entries = BTreeMap::new();
    for path in paths {
        let mut data = Vec::new();
        const LIMIT: u64 = 128 * 1024 * 1024;
        File::open(path)?
            .take(LIMIT.saturating_add(1))
            .read_to_end(&mut data)?;
        if u64::try_from(data.len())? > LIMIT {
            return Err("oversized quarterly master index".into());
        }
        ingest(&data, registrations, &mut entries)?;
    }
    for row in rows {
        let key = (row.cik.clone(), row.accession.clone());
        let Some(reg) = registrations.get_mut(&key) else {
            continue;
        };
        let hash = lookup(&entries, &key, &row.form, &row.filed)?;
        let map = reg.history.as_object_mut().ok_or("missing history")?;
        map.insert("master_sha256".into(), json!(hash));
        if let Some(form) = row.form.strip_suffix("/A") {
            let list = map
                .get_mut("original_candidates")
                .and_then(Value::as_array_mut)
                .ok_or("missing amendment search")?;
            for parent in list {
                let acc = parent
                    .get("accession")
                    .and_then(Value::as_str)
                    .ok_or("missing original accession")?;
                let date = parent
                    .get("filed")
                    .and_then(Value::as_str)
                    .ok_or("missing original date")?;
                let digest = lookup(&entries, &(row.cik.clone(), acc.into()), form, date)?;
                parent
                    .as_object_mut()
                    .ok_or("missing parent")?
                    .insert("master_sha256".into(), json!(digest));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_mismatched_dates_paths_and_duplicates() -> Result<()> {
        let mut entries = BTreeMap::new();
        let wanted = BTreeMap::new();
        let data = "CIK|Company Name|Form Type|Date Filed|Filename\r\n1|A|10-K|2026-01-01|edgar/data/1/0000000001-26-000001.txt\r\n";
        ingest(data.as_bytes(), &wanted, &mut entries)?;
        let key = ("0000000001".into(), "0000000001-26-000001".into());
        lookup(&entries, &key, "10-K", "2026-01-01")?;
        if lookup(&entries, &key, "10-K", "2026-01-02").is_ok()
            || lookup(&entries, &key, "10-K/A", "2026-01-01").is_ok()
            || ingest(data.as_bytes(), &wanted, &mut entries).is_ok()
            || ingest(
                data.replace("data/1/", "data/2/").as_bytes(),
                &wanted,
                &mut BTreeMap::new(),
            )
            .is_ok()
        {
            return Err("accepted conflicting index".into());
        }
        Ok(())
    }
}
