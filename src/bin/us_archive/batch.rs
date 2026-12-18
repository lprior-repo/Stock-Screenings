//! One lease, a shared SEC clock and serialized filing checkpoints.
use super::{Connection, Job, Objects, Result, params, process};
use screener::{error::Error, sources::SecDocumentFetcher};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Batch {
    db: Mutex<Connection>,
    queue: Mutex<std::vec::IntoIter<Job>>,
    stopped: AtomicBool,
    failures: AtomicUsize,
    #[cfg(target_os = "linux")]
    reserve_mib: u64,
}

struct Checkpoint {
    state: &'static str,
    parsed: Option<String>,
    reason: Option<String>,
}

fn classify(result: Result<(&'static str, String)>) -> Result<Checkpoint> {
    match result {
        Ok((state, hash)) => Ok(Checkpoint {
            state,
            parsed: Some(hash),
            reason: None,
        }),
        Err(e)
            if e.is::<std::io::Error>()
                || matches!(
                    e.downcast_ref::<Error>(),
                    Some(Error::SecAccess(_) | Error::Io(_))
                ) =>
        {
            Err(e)
        }
        Err(e) => Ok(Checkpoint {
            state: "failed",
            parsed: None,
            reason: Some(e.to_string()),
        }),
    }
}

impl Batch {
    fn work(
        &self,
        #[cfg(target_os = "linux")] store: &Objects<'_>,
        mut attempt: impl FnMut(&mut Job) -> Result<(&'static str, String)>,
    ) -> Result<()> {
        while !self.stopped.load(Ordering::Acquire) {
            let Some(mut job) = self.queue.lock().map_err(|_| "queue lock poisoned")?.next() else {
                break;
            };
            #[cfg(target_os = "linux")]
            store.check_space(self.reserve_mib)?;
            let result = attempt(&mut job);
            let Checkpoint {
                state,
                parsed,
                reason,
            } = classify(result).map_err(|e| format!("{} {} unchanged: {e}", job.cik, job.acc))?;
            let changed = self.db.lock().map_err(|_| "database lock poisoned")?.execute(
                "update jobs set state=?,raw_hash=?,parsed_hash=?,reason=? where cik=? and accession=?",
                params![state, job.hash, parsed, reason, job.cik, job.acc],
            )?;
            if changed != 1 {
                return Err("missing filing checkpoint".into());
            }
            if let Some(error) = reason {
                self.failures.fetch_add(1, Ordering::Relaxed);
                eprintln!("{} {} {} {error}", job.cik, job.acc, job.form);
            }
            println!("{} {} {} {state}", job.cik, job.acc, job.form);
        }
        Ok(())
    }
}

pub(super) fn run(
    db: Connection,
    jobs: Vec<Job>,
    store: &Objects<'_>,
    client: SecDocumentFetcher,
    workers: u8,
    #[cfg(target_os = "linux")] reserve_mib: u64,
) -> Result<()> {
    let clients = (0..workers)
        .map(|_| client.worker())
        .collect::<screener::error::Result<Vec<_>>>()?;
    let batch = Batch {
        db: Mutex::new(db),
        queue: Mutex::new(jobs.into_iter()),
        stopped: AtomicBool::new(false),
        failures: AtomicUsize::new(0),
        #[cfg(target_os = "linux")]
        reserve_mib,
    };
    let batch = &batch;
    std::thread::scope(|scope| -> Result<()> {
        let handles = clients
            .into_iter()
            .map(|mut client| {
                scope.spawn(move || {
                    batch
                        .work(
                            #[cfg(target_os = "linux")]
                            store,
                            |job| process(Some(&mut client), store, job),
                        )
                        .map_err(|e| {
                            batch.stopped.store(true, Ordering::Release);
                            e.to_string()
                        })
                })
            })
            .collect::<Vec<_>>();
        for handle in handles {
            handle.join().map_err(|_| "archive worker panicked")??;
        }
        Ok(())
    })?;
    let failures = batch.failures.load(Ordering::Relaxed);
    if failures > 0 {
        return Err(format!("{failures} failed: see jobs.reason").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_commits_and_continues_but_denial_leaves_jobs_untouched() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "create table jobs(cik text, accession text, state text default 'pending',
            raw_hash text, parsed_hash text, reason text)",
        )?;
        let mut jobs = Vec::new();
        for acc in ["a", "b", "c", "d"] {
            db.execute("insert into jobs(cik,accession) values('1',?)", [acc])?;
            jobs.push(Job {
                cik: "1".into(),
                acc: acc.into(),
                form: "10-K".into(),
                doc: "primary.htm".into(),
                items: String::new(),
                hash: None,
            });
        }
        let batch = Batch {
            db: Mutex::new(db),
            queue: Mutex::new(jobs.into_iter()),
            stopped: AtomicBool::new(false),
            failures: AtomicUsize::new(0),
            #[cfg(target_os = "linux")]
            reserve_mib: 0,
        };
        #[cfg(target_os = "linux")]
        let temp = tempfile::tempdir()?;
        let result = batch.work(
            #[cfg(target_os = "linux")]
            &Objects {
                dir: temp.path(),
                gzip: true,
            },
            |job| match job.acc.as_str() {
                "a" => Err(Error::Source(
                    "SEC fetch primary.htm failed (sec_not_found): HTTP 404".into(),
                )
                .into()),
                "b" => {
                    job.hash = Some("raw".into());
                    Ok(("parsed", "digest".into()))
                }
                "c" => Err(Error::SecAccess("HTTP 403".into()).into()),
                _ => Err("unexpected dispatch".into()),
            },
        );
        if result.is_ok() || batch.failures.load(Ordering::Relaxed) != 1 {
            return Err("wrong failure count or batch accepted denial".into());
        }
        let db = batch.db.into_inner().map_err(|_| "database lock")?;
        let rows = db
            .prepare("select accession,state,reason,parsed_hash from jobs order by accession")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let expected = vec![
            (
                "a".to_owned(),
                "failed".to_owned(),
                Some(
                    "source unavailable: SEC fetch primary.htm failed (sec_not_found): HTTP 404"
                        .to_owned(),
                ),
                None::<String>,
            ),
            ("b".into(), "parsed".into(), None, Some("digest".into())),
            ("c".into(), "pending".into(), None, None),
            ("d".into(), "pending".into(), None, None),
        ];
        if rows != expected {
            return Err(format!("incorrect checkpoints: {rows:?}").into());
        }
        Ok(())
    }
}
