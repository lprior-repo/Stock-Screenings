//! An Item 4.02 is an issuer-level veto pending period and remediation checks.
//! Index metadata triggers it even when a document has no usable heading.
use super::{
    BTreeMap, BTreeSet, Connection, Objects, OptionalExtension, Result, Row, SecDocumentFetcher,
    params,
};
use screener::{dossier::filing, error::Error, model::MAX_PAYLOAD_BYTES};
use serde_json::{Value, json};

struct Notice {
    cik: String,
    accession: String,
    form: String,
    filed: String,
    doc: String,
    items: String,
}

fn select(archive: &Connection, rows: &[Row]) -> Result<Vec<Notice>> {
    let issuers: BTreeSet<_> = rows.iter().map(|r| &r.cik).collect();
    let mut stmt=archive.prepare("SELECT cik,accession,form,filed,primary_doc,items FROM jobs WHERE form IN ('8-K','8-K/A') AND items LIKE '%4.02%' ORDER BY cik,filed,accession")?;
    let mut selected = Vec::new();
    for v in stmt.query_map([], |r| {
        Ok(Notice {
            cik: r.get(0)?,
            accession: r.get(1)?,
            form: r.get(2)?,
            filed: r.get(3)?,
            doc: r.get(4)?,
            items: r.get(5)?,
        })
    })? {
        let notice = v?;
        if issuers.contains(&notice.cik)
            && notice.items.split(',').any(|item| item.trim() == "4.02")
        {
            selected.push(notice);
        }
    }
    Ok(selected)
}

fn cached(db: &Connection, n: &Notice) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT hash FROM supplements WHERE accession=? AND cik=? AND doc=?",
            params![n.accession, n.cik, n.doc],
            |r| r.get(0),
        )
        .optional()?)
}

// Filers occasionally put the correct non-reliance title under a
// different item number. Preserve the contradiction and the issuer veto.
fn plausible(data: &[u8]) -> bool {
    let title = b"Non-Reliance on Previously Issued Financial Statements";
    data.windows(7).any(|v| v.eq_ignore_ascii_case(b"</html>"))
        && (data.windows(4).any(|v| v == b"4.02")
            || data
                .windows(title.len())
                .any(|v| v.eq_ignore_ascii_case(title)))
}

pub(super) fn fetch(
    archive: &Connection,
    db: &Connection,
    store: &Objects<'_>,
    rows: &[Row],
    mut client: SecDocumentFetcher,
) -> Result<()> {
    let mut failed = false;
    for n in select(archive, rows)? {
        if let Some(hash) = cached(db, &n)? {
            store.read(&hash, MAX_PAYLOAD_BYTES)?;
            continue;
        }
        let data = match client.document(&n.cik, &n.accession, &n.doc, false) {
            Ok(data) => data,
            Err(Error::Source(reason)) => {
                eprintln!("{} {} {reason}", n.cik, n.accession);
                failed = true;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if !plausible(&data) {
            eprintln!("{} invalid notice", n.accession);
            failed = true;
            continue;
        }
        let hash = store.put(&data)?;
        db.execute(
            "INSERT INTO supplements(accession,cik,doc,hash) VALUES(?,?,?,?)",
            params![n.accession, n.cik, n.doc, hash],
        )?;
        println!("{} {} {hash}", n.cik, n.accession);
    }
    if failed {
        return Err("incomplete Item 4.02 cache".into());
    }
    Ok(())
}

pub(super) fn load(
    archive: &Connection,
    db: &Connection,
    store: &Objects<'_>,
    rows: &[Row],
) -> Result<BTreeMap<String, Vec<Value>>> {
    let mut notices = BTreeMap::<String, Vec<Value>>::new();
    for n in select(archive, rows)? {
        let url = format!(
            "https://www.sec.gov/Archives/edgar/data/{}/{}/{}",
            n.cik.trim_start_matches('0'),
            n.accession.replace('-', ""),
            n.doc
        );
        let hash = cached(db, &n)?;
        let (parsed_hash, issues, section) = if let Some(digest) = &hash {
            // A corrupt pinned object is still an integrity failure.
            let raw = store.read(digest, MAX_PAYLOAD_BYTES)?;
            match filing::parse(&raw, Some(&n.form), Some(&n.cik), Some(&n.items)) {
                Ok(parsed) => (
                    Some(store.put(&serde_json::to_vec(&parsed)?)?),
                    json!(parsed.issues),
                    json!(parsed.items.iter().find(|item| item.item == "4.02")),
                ),
                Err(err) => (
                    None,
                    json!([format!("Item 4.02 parse failed: {err}")]),
                    Value::Null,
                ),
            }
        } else {
            (
                None,
                json!(["Indexed Item 4.02 body not captured (run fetch-notices)"]),
                Value::Null,
            )
        };
        let record = json!({"accession":n.accession,"form":n.form,"filed":n.filed,
            "primary_url":url,"raw_hash":hash,"parsed_hash":parsed_hash,"issues":issues,"section":section});
        notices.entry(n.cik).or_default().push(record);
    }
    Ok(notices)
}

pub(super) fn apply(row: &mut Value, notices: &[Value]) {
    row["non_reliance_notices"] = json!(notices);
    if notices.is_empty() {
        return;
    }
    row["equity_symbols"] = json!([]);
    row["screen_holds"] = json!(["8-K Item 4.02 requires period and remediation review"]);
    if row.get("status").and_then(Value::as_str) == Some("resolved") {
        row["annual_action"] = row["action"].clone();
        row["action"] = json!("review_non_reliance");
        row["status"] = json!("review");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retain_misnumbered_notice_but_reject_error_page() {
        assert!(plausible(
            b"<html>Item 5.02 Non-Reliance on Previously Issued Financial Statements</html>"
        ));
        assert!(!plausible(b"<html>Document not found</html>"));
    }
    #[test]
    fn index_alone_holds_issuer_without_notice_cache_or_history() -> Result<()> {
        let (r, _) = super::super::resolve::tests::sample();
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE jobs(cik, accession, form, filed, primary_doc, items);
           CREATE TABLE supplements(accession, cik, doc, hash);
           INSERT INTO jobs VALUES ('0000000002','first','8-K','2026-01-20','first.htm','4.02');",
        )?;
        let temp = tempfile::tempdir()?;
        let store = Objects {
            dir: temp.path(),
            gzip: true,
        };
        let notices = load(&db, &db, &store, std::slice::from_ref(&r))?;
        let entries = notices.get(&r.cik).ok_or("missing issuer veto")?;
        let mut row =
            json!({"status":"resolved","action":"ready_for_screen","equity_symbols":["ABC"]});
        apply(&mut row, entries);
        if row.get("status") != Some(&json!("review"))
            || row.get("equity_symbols") != Some(&json!([]))
            || row.pointer("/non_reliance_notices/0/accession") != Some(&json!("first"))
            || row.pointer("/non_reliance_notices/0/raw_hash") != Some(&Value::Null)
        {
            return Err("uncached notice did not block candidate".into());
        }
        Ok(())
    }

    #[test]
    fn issuer_veto_includes_prior_and_amended_notices() -> Result<()> {
        let (r, _) = super::super::resolve::tests::sample();
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE jobs(cik, accession, form, filed, primary_doc, items);
        INSERT INTO jobs VALUES ('0000000002','first','8-K/A','2025-12-20','first.htm','1.01, 4.02,9.01'),
        ('0000000002','other','8-K','2026-01-20','other.htm','14.02'),
        ('0000000001','unrelated','8-K','2026-01-20','other.htm','4.02');")?;
        let notices = select(&db, &[r])?;
        if notices.len() != 1 {
            return Err("wrong notice count".into());
        }
        let mut row =
            json!({"status":"resolved","action":"ready_for_screen","equity_symbols":["ABC"]});
        apply(&mut row, &[json!({"section":null})]);
        if row.get("status") != Some(&json!("review"))
            || row.get("equity_symbols") != Some(&json!([]))
        {
            return Err("notice did not veto issuer".into());
        }
        Ok(())
    }
}
