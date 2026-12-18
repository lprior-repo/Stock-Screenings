//! Reconcile annual review rows against the SEC filing detail and archived primary.
#[path = "us_archive/objects.rs"]
mod objects;
#[path = "annual_review/resolve.rs"]
mod resolve;
#[path = "annual_review/watchlist.rs"]
mod watchlist;
use clap::{Parser, Subcommand};
use objects::Objects;
use rusqlite::{Connection, OptionalExtension, params};
use screener::{
    error::Error,
    model::{validate_date, validate_hash},
    sources::SecDocumentFetcher,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
struct Args {
    /// JSON Lines from the annual filing audit.
    manifest: PathBuf,
    /// Separate directory for filing details and derived evidence.
    cache: PathBuf,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Reparse archived bytes, verify identities, and write one decision per input review row.
    Resolve {
        db: PathBuf,
        objects: PathBuf,
        output: PathBuf,
        /// Optional screener input with up to 25 candidate symbols per line.
        #[arg(long)]
        watchlist: Option<PathBuf>,
    },
    /// Fetch one EDGAR filing detail per accession. Successful downloads are reused.
    Fetch {
        #[arg(long, default_value = "policy.toml")]
        policy: PathBuf,
        #[arg(long,default_value_t=3,value_parser=clap::value_parser!(u8).range(1..=6))]
        workers: u8,
    },
}
#[derive(Deserialize)]
struct Row {
    cik: String,
    accession: String,
    form: String,
    filed: String,
    primary: String,
    raw_hash: String,
    parsed_hash: String,
    indexed_period: Option<String>,
    cross_checks: Vec<String>,
    companyfacts_count: u64,
    companyfacts_at_period_end: u64,
    issues: Vec<String>,
}
fn rows(path: &Path) -> Result<Vec<Row>> {
    let mut out = Vec::new();
    let mut keys = BTreeSet::new();
    for line in BufReader::new(File::open(path)?).lines() {
        let value: serde_json::Value = serde_json::from_str(&line?)?;
        match value.get("disposition").and_then(serde_json::Value::as_str) {
            Some("review") => {}
            Some("parsed" | "failed") => continue,
            _ => return Err("unknown annual disposition".into()),
        }
        let row: Row = serde_json::from_value(value)?;
        validate_date(&row.filed)?;
        validate_hash(&row.raw_hash)?;
        validate_hash(&row.parsed_hash)?;
        if !matches!(row.form.as_str(), "10-K" | "10-KT" | "10-K/A" | "10-KT/A")
            || row.cik.len() != 10
            || !row.cik.bytes().all(|b| b.is_ascii_digit())
            || row.cik == "0000000000"
            || row.accession.len() != 20
            || !row.accession.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 10 | 13) {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
            || row.primary.is_empty()
            || !row
                .primary
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            || !keys.insert((row.cik.clone(), row.accession.clone()))
        {
            return Err("invalid or duplicate review record".into());
        }
        out.push(row);
    }
    if out.is_empty() {
        return Err("no review records selected".into());
    }
    Ok(out)
}
fn fetch(
    db: Connection,
    store: &Objects<'_>,
    rows: &[Row],
    provider: SecDocumentFetcher,
    workers: u8,
) -> Result<()> {
    let mut selected = BTreeMap::new();
    for row in rows {
        selected.entry(&row.accession).or_insert(&row.cik);
    }
    let mut queue = Vec::new();
    for (acc, cik) in selected {
        let existing: Option<String> = db
            .query_row("select hash from details where accession=?", [acc], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(hash) = existing {
            store.load(&hash)?;
        } else {
            queue.push((acc, cik));
        }
    }
    eprintln!("{} rows, {} uncached accessions", rows.len(), queue.len());
    let queue = &Mutex::new(queue.into_iter());
    let db = &Mutex::new(db);
    let stop = &AtomicBool::new(false);
    let clients = (0..workers)
        .map(|_| provider.worker())
        .collect::<screener::error::Result<Vec<_>>>()?;
    std::thread::scope(|scope| -> Result<()> {
        let handles = clients
            .into_iter()
            .map(|mut client| {
                scope.spawn(move || {
                    let mut run = || -> Result<usize> {
                        let mut failures = 0_usize;
                        while !stop.load(Ordering::Acquire) {
                            let Some((acc, cik)) = queue.lock().map_err(|_| "queue lock")?.next()
                            else {
                                break;
                            };
                            #[cfg(target_os = "linux")]
                            store.check_space(1024)?;
                            let data = match client.document(
                                cik,
                                acc,
                                &format!("{acc}-index.json"),
                                false,
                            ) {
                                Ok(data) => data,
                                Err(Error::Source(reason)) => {
                                    eprintln!("{cik} {acc} {reason}");
                                    failures = failures.saturating_add(1);
                                    continue;
                                }
                                Err(e) => return Err(e.into()),
                            };
                            let valid = serde_json::from_slice::<serde_json::Value>(&data)
                                .is_ok_and(|v| {
                                    v.pointer("/filingInfo/accno")
                                        .and_then(serde_json::Value::as_str)
                                        == Some(acc.as_str())
                                });
                            if !valid {
                                eprintln!("{cik} {acc} invalid filing detail");
                                failures = failures.saturating_add(1);
                                continue;
                            }
                            let hash = store.put(&data)?;
                            db.lock().map_err(|_| "detail lock")?.execute(
                                "insert into details(accession,cik,hash) values(?,?,?)",
                                params![acc, cik, hash],
                            )?;
                            println!("{cik} {acc} {hash}");
                        }
                        Ok(failures)
                    };

                    run().map_err(|e| {
                        stop.store(true, Ordering::Release);
                        e.to_string()
                    })
                })
            })
            .collect::<Vec<_>>();
        let mut failures = 0usize;
        for h in handles {
            failures = failures.saturating_add(h.join().map_err(|_| "detail worker stopped")??);
        }
        if failures > 0 {
            return Err(format!("{failures} uncached filing details").into());
        }
        Ok(())
    })
}
fn main() -> Result<()> {
    let args = Args::parse();
    let rows = rows(&args.manifest)?;
    std::fs::create_dir_all(&args.cache)?;
    let path = args.cache.join("details.db");
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    lock.try_lock()?;
    let db = Connection::open(path)?;
    db.execute_batch("create table if not exists details(accession text primary key,cik text not null,hash text not null)")?;
    let store = Objects {
        dir: &args.cache,
        gzip: true,
    };
    match args.command {
        Command::Resolve {
            db: archive,
            objects,
            output,
            watchlist,
        } => resolve::run(
            &db,
            &store,
            &rows,
            &archive,
            &objects,
            &output,
            watchlist.as_deref(),
        ),
        Command::Fetch { policy, workers } => fetch(
            db,
            &store,
            &rows,
            SecDocumentFetcher::archive(&screener::policy::load(&policy)?.0),
            workers,
        ),
    }
}
