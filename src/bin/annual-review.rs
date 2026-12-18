//! Reconcile annual review rows against the SEC filing detail and archived primary.
#[cfg(test)]
#[macro_use]
#[path = "../../tests/support/checks.rs"]
mod test_checks;

#[path = "annual_review/attribution.rs"]
mod attribution;
#[path = "annual_review/dispositions.rs"]
mod dispositions;
#[path = "annual_review/examine.rs"]
mod examine;
#[path = "annual_review/followup.rs"]
mod followup;
#[path = "annual_review/master.rs"]
mod master;
#[path = "annual_review/notices.rs"]
mod notices;
#[path = "us_archive/objects.rs"]
mod objects;
#[path = "annual_review/printed.rs"]
mod printed;
#[path = "annual_review/registration.rs"]
mod registration;
#[path = "annual_review/related.rs"]
mod related;
#[path = "annual_review/resolve.rs"]
mod resolve;
#[path = "annual_review/statements.rs"]
mod statements;
#[path = "annual_review/supplement.rs"]
mod supplement;
#[path = "annual_review/trace.rs"]
mod trace;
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
    /// Reconcile the frozen August 4 evidence without overriding screening restrictions.
    Dispositions { docs: PathBuf, output: PathBuf },
    /// Replay the outstanding cases. Optionally verify each excerpt against raw SEC bytes.
    Followup {
        docs: PathBuf,
        output: PathBuf,
        /// Raw primary documents named by dashed accession.
        #[arg(long)]
        responses: Option<PathBuf>,
    },
    /// Check original annual balances and reviewed section evidence for every hold.
    Trace {
        objects: PathBuf,
        ledger: PathBuf,
        cases: PathBuf,
        facts: PathBuf,
        expected: String,
        output: PathBuf,
    },
    /// Render a comparative filing (including 10-Q) without assigning a 10-K form.
    Render { input: PathBuf, output: PathBuf },
    /// Reparse archived bytes, verify identities, and write one decision per input review row.
    Resolve {
        db: PathBuf,
        objects: PathBuf,
        output: PathBuf,
        /// Optional screener input with up to 25 candidate symbols per line.
        #[arg(long)]
        watchlist: Option<PathBuf>,
        /// Require a cached supplement for every unresolved accession in this prior review.
        #[arg(long)]
        require_supplement: Option<PathBuf>,
        /// Prior decisions selecting headers, submission histories and inline exhibit sets.
        /// Indexed 4.02 notices always block candidates. Run fetch-notices to include their text.
        #[arg(long,requires_all=["submissions","require_supplement","master_index"])]
        corroborate: Option<PathBuf>,
        /// SEC submissions ZIP whose digest matches the archived snapshot.
        #[arg(long, requires = "corroborate")]
        submissions: Option<PathBuf>,
        /// Quarterly master.idx files covering filings and their original reports.
        #[arg(long, requires = "corroborate")]
        master_index: Vec<PathBuf>,
        /// SEC Financial Statement Data Sets quarterly ZIP. Repeat for multiple quarters.
        #[arg(long, requires = "statements_sha256")]
        statements: Vec<PathBuf>,
        /// Expected SHA-256 of the original quarterly ZIP.
        #[arg(long, requires = "statements")]
        statements_sha256: Vec<String>,
    },
    /// Trace the prior open queue through a replay and verify supporting reports.
    Examine {
        db: PathBuf,
        objects: PathBuf,
        prior: PathBuf,
        replay: PathBuf,
        locations: PathBuf,
        output: PathBuf,
    },
    /// Download missing original reports, follow-up filings and full submissions.
    FetchRelated {
        db: PathBuf,
        prior: PathBuf,
        #[arg(long, default_value = "policy.toml")]
        policy: PathBuf,
    },
    /// Cache 8-K and 8-K/A non-reliance notices for all reviewed issuers.
    FetchNotices {
        db: PathBuf,
        /// Optional JSON evidence grouped by issuer, including parser warnings.
        #[arg(long)]
        report: Option<PathBuf>,
        #[arg(long, default_value = "policy.toml")]
        policy: PathBuf,
    },
    /// Fetch one EDGAR filing detail per accession. Successful downloads are reused.
    Fetch {
        #[arg(long, default_value = "policy.toml")]
        policy: PathBuf,
        #[arg(long,default_value_t=3,value_parser=clap::value_parser!(u8).range(1..=6))]
        workers: u8,
        /// Fetch supporting filings for unresolved rows in a prior decision file.
        #[arg(long)]
        supplement: Option<PathBuf>,
        /// Fetch accession headers and listed inline exhibits for this prior review.
        #[arg(long, requires = "supplement")]
        corroborate: bool,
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
    prior: Option<&Path>,
    corroborate: bool,
) -> Result<()> {
    let mut selected = BTreeMap::new();
    for row in rows {
        selected.entry(&row.accession).or_insert(&row.cik);
    }
    let mut queue = Vec::new();
    let filter = prior
        .map(|path| supplement::selected(rows, path))
        .transpose()?;
    for (acc, cik) in selected {
        let (source, names) = if let Some(set) = &filter {
            if !set.contains(acc) {
                continue;
            }
            let (source, doc) = supplement::source(&db, store, acc)?;
            let names = if corroborate {
                let hash: String =
                    db.query_row("select hash from details where accession=?", [acc], |r| {
                        r.get(0)
                    })?;
                let mut names =
                    supplement::exhibits(&serde_json::from_slice(&store.load(&hash)?)?)?;
                names.push(format!("{acc}.hdr.sgml"));
                names
            } else {
                vec![doc]
            };
            (source, names)
        } else {
            (cik.clone(), vec![format!("{acc}-index.json")])
        };
        for name in names {
            let existing: Option<String> = if prior.is_some() {
                db.query_row(
                    "select hash from supplements where accession=? and doc=? and cik=?",
                    params![acc, name, source],
                    |r| r.get(0),
                )
                .optional()?
            } else {
                db.query_row("select hash from details where accession=?", [acc], |r| {
                    r.get(0)
                })
                .optional()?
            };
            if let Some(hash) = existing {
                store.load(&hash)?;
            } else {
                queue.push((acc, source.clone(), name));
            }
        }
    }
    eprintln!("{} rows, {} uncached documents", rows.len(), queue.len());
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
                            let Some((acc, cik, name)) = queue.lock().map_err(|_| "queue lock")?.next()
                            else {
                                break;
                            };
                            #[cfg(target_os = "linux")]
                            store.check_space(1024)?;
                            let data = match client.document(
                                &cik,
                                acc,
                                &name,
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
                            let valid = if prior.is_some() {
                                supplement::valid_response(&name, acc, &data)
                            } else {
                                serde_json::from_slice::<serde_json::Value>(&data)
                                    .is_ok_and(|v| v.pointer("/filingInfo/accno")
                                        .and_then(serde_json::Value::as_str) == Some(acc.as_str()))
                            };
                            if !valid {
                                eprintln!("{cik} {acc} invalid response for {name}");
                                failures = failures.saturating_add(1);
                                continue;
                            }
                            let hash = store.put(&data)?;
                            let db = db.lock().map_err(|_| "detail lock")?;
                            if prior.is_some() {
                                db.execute("insert into supplements(accession,cik,doc,hash) values(?,?,?,?)",params![acc,cik, name,hash])?;
                            } else {
                                db.execute("insert into details(accession,cik,hash) values(?,?,?)",params![acc,cik,hash])?;
                            }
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
    db.execute_batch("create table if not exists supplements(accession text,cik text,doc text,hash text not null,primary key(accession,cik,doc))")?;
    let store = Objects {
        dir: &args.cache,
        gzip: true,
    };
    match args.command {
        Command::Dispositions { docs, output } => dispositions::run(&docs, &output),
        Command::Followup {
            docs,
            output,
            responses,
        } => followup::run(&docs, &output, responses.as_deref()),
        Command::Trace {
            objects,
            ledger,
            cases,
            facts,
            expected,
            output,
        } => trace::run(trace::Trace {
            rows: &rows,
            store: &store,
            raw: Objects {
                dir: &objects,
                gzip: false,
            },
            ledger: &ledger,
            cases: &cases,
            facts: &facts,
            expected: &expected,
            output: &output,
        }),
        Command::Render { input, output } => trace::render(&input, &output),
        Command::Examine {
            db: archive,
            objects,
            prior,
            replay,
            locations,
            output,
        } => {
            let lock = File::open(&archive)?;
            lock.try_lock_shared()?;
            let archive =
                Connection::open_with_flags(archive, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            examine::run(examine::Run {
                db: &db,
                store: &store,
                rows: &rows,
                archive: &archive,
                raw: &Objects {
                    dir: &objects,
                    gzip: false,
                },
                prior: &prior,
                replay: &replay,
                locations: &locations,
                output: &output,
            })
        }
        Command::FetchRelated {
            db: archive,
            prior,
            policy,
        } => {
            let lock = File::open(&archive)?;
            lock.try_lock_shared()?;
            let archive =
                Connection::open_with_flags(archive, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let list = related::list(&archive, &related::ledger(&rows, &prior)?)?;
            related::fetch(
                list,
                &db,
                &store,
                SecDocumentFetcher::archive(&screener::policy::load(&policy)?.0),
            )
        }
        Command::FetchNotices {
            db: archive,
            policy,
            report,
        } => {
            let lock = File::open(&archive)?;
            lock.try_lock_shared()?;
            let archive =
                Connection::open_with_flags(archive, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            notices::fetch(
                &archive,
                &db,
                &store,
                &rows,
                SecDocumentFetcher::archive(&screener::policy::load(&policy)?.0),
            )?;
            if let Some(path) = report {
                let data = notices::load(&archive, &db, &store, &rows)?;
                serde_json::to_writer(File::create_new(path)?, &data)?;
            }
            Ok(())
        }
        Command::Resolve {
            db: archive,
            objects,
            output,
            watchlist,
            require_supplement,
            statements,
            statements_sha256,
            corroborate,
            submissions,
            master_index,
        } => resolve::run(
            &db,
            &store,
            &rows,
            &archive,
            &objects,
            resolve::Output {
                path: &output,
                watchlist: watchlist.as_deref(),
                prior: require_supplement.as_deref(),
                indexes: &master_index,
                history: corroborate.as_deref().zip(submissions.as_deref()),
                statements: if statements.len() == statements_sha256.len() {
                    statements
                        .iter()
                        .zip(&statements_sha256)
                        .map(|(p, h)| (p.as_path(), h.as_str()))
                        .collect()
                } else {
                    return Err("one digest required for each quarterly ZIP".into());
                },
            },
        ),
        Command::Fetch {
            policy,
            workers,
            supplement,
            corroborate,
        } => fetch(
            db,
            &store,
            &rows,
            SecDocumentFetcher::archive(&screener::policy::load(&policy)?.0),
            workers,
            supplement.as_deref(),
            corroborate,
        ),
    }
}
