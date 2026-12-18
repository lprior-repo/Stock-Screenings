//! Reprocess archived bytes without a network client. Keep prior hashes and
//! labels so changes to a parser do not silently erase earlier evidence.
use super::{Job, Objects, Result, process};
use rusqlite::{Connection, params};

pub(super) fn run(conn: &mut Connection, store: &Objects<'_>, forms: &[String]) -> Result<()> {
    let filter = serde_json::to_string(forms)?;
    conn.execute_batch("create table if not exists parse_revisions(
        id integer primary key, cik text, accession text, raw_hash text, previous_state text,
        previous_hash text, new_state text, new_hash text, updated_utc text default current_timestamp)")?;
    let mut last = (String::new(), String::new());
    let mut processed = 0_usize;
    let mut changed = 0_usize;
    let mut partial = 0_usize;
    loop {
        let batch = conn
            .prepare(
                "select cik,accession,form,primary_doc,items,raw_hash,state,parsed_hash
            from jobs where (cik,accession)>(?1,?2)
            and state in ('parsed','sections','review','text_only')
            and form in(select value from json_each(?3))
            order by cik,accession limit 128",
            )?
            .query_map(params![last.0, last.1, filter], |row| {
                Ok((
                    Job {
                        cik: row.get(0)?,
                        acc: row.get(1)?,
                        form: row.get(2)?,
                        doc: row.get(3)?,
                        items: row.get(4)?,
                        hash: row.get(5)?,
                    },
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if batch.is_empty() {
            break;
        }
        for (mut job, state, hash) in batch {
            last = (job.cik.clone(), job.acc.clone());
            #[cfg(target_os = "linux")]
            store.check_space(1024)?;
            let previous: serde_json::Value = serde_json::from_slice(&store.load(&hash)?)?;
            let raw = job.hash.as_deref().ok_or("missing archived source")?;
            if previous.get("sha256").and_then(serde_json::Value::as_str) != Some(raw)
                || previous.get("form").and_then(serde_json::Value::as_str)
                    != Some(job.form.as_str())
            {
                return Err("stored job association mismatch".into());
            }
            if previous.get("separate_exhibits").is_some() {
                partial = partial.saturating_add(1);
                continue;
            }
            drop(previous);
            let (new_state, new_hash) = process(None, store, &mut job)?;
            processed = processed.saturating_add(1);
            if state == new_state && hash == new_hash {
                continue;
            }
            let tx = conn.transaction()?;
            tx.execute("insert into parse_revisions(cik,accession,raw_hash,previous_state,previous_hash,new_state,new_hash)
                values(?,?,?,?,?,?,?)",params![job.cik,job.acc,job.hash,state,hash,new_state,new_hash])?;
            if tx.execute("update jobs set state=?,parsed_hash=? where cik=? and accession=? and state=? and parsed_hash=? and raw_hash=?",
                params![new_state,new_hash,job.cik,job.acc,state,hash,job.hash])?!=1{return Err("job changed during reparse".into())}
            tx.commit()?;
            changed = changed.saturating_add(1);
        }
    }
    println!("reparsed {processed}, changed {changed}, skipped partial submissions {partial}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn offline_reparse_records_changes_once_and_refuses_bad_sources() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Objects {
            dir: temp.path(),
            gzip: true,
        };
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("create table jobs(cik text,accession text,form text,primary_doc text,items text,raw_hash text,state text,parsed_hash text);")?;
        let body = store
            .put(b"<html><body><p>Quarterly report without an issuer cover</p></body></html>")?;
        let old = store.put(&serde_json::to_vec(&json!({"sha256":body,"form":"10-Q"}))?)?;
        db.execute("insert into jobs values('0000000001','0000000001-26-000001','10-Q','test.htm','',?,'sections',?)",params![body,old])?;
        let forms = vec!["10-Q".into()];
        run(&mut db, &store, &forms)?;
        let (state, hash): (String, String) =
            db.query_row("select state,parsed_hash from jobs", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        assert_eq!(state, "review");
        assert_ne!(hash, old);
        assert!(!store.load(&old)?.is_empty());
        run(&mut db, &store, &forms)?;
        assert_eq!(
            db.query_row(
                "select count(*) from parse_revisions where previous_hash=? and new_hash=?",
                params![old, hash],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        std::fs::write(temp.path().join(&body).with_extension("gz"), b"bad archive")?;
        assert!(run(&mut db, &store, &forms).is_err());
        assert_eq!(
            db.query_row("select parsed_hash from jobs", [], |r| r
                .get::<_, String>(0))?,
            hash
        );
        Ok(())
    }
}
