//! Bulk discovery independent of the investment universe. A CIK identifies a
//! registrant, not necessarily an operating company or a tradable security.
#[cfg(test)]
#[macro_use]
#[path = "../../tests/support/checks.rs"]
mod test_checks;

#[path = "us_archive/batch.rs"]
mod batch;
#[path = "us_archive/integrity.rs"]
mod integrity;
#[path = "us_archive/objects.rs"]
mod objects;
#[path = "us_archive/quarter.rs"]
mod quarter;
#[path = "us_archive/reparse.rs"]
mod reparse;
use clap::{Parser, Subcommand};
use objects::Objects;
use rusqlite::{Connection, params};
use screener::{model::validate_date, sources::sec_bulk::download_sec_archive_to_file};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
};
use zip::ZipArchive;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Emit current unambiguous SEC symbols as watchlist-sized CSV lines.
    Batches {
        db: PathBuf,
        #[arg(long,default_value_t=25,value_parser=clap::value_parser!(u8).range(1..=25))]
        size: u8,
    },
    /// Check every saved raw object, derived object, and queue association.
    Verify {
        db: PathBuf,
        output: PathBuf,
        /// Export one JSON line per attempted filing, including review findings.
        #[arg(long)]
        manifest: Option<PathBuf>,
    },
    /// Parse saved sources offline and retain every previous result in parse_revisions.
    Reparse {
        db: PathBuf,
        output: PathBuf,
        #[arg(long, value_delimiter = ',', required = true)]
        form: Vec<String>,
        #[arg(long)]
        gzip: bool,
    },
    /// Retrieve a raw or parsed object, validating its digest before writing.
    Read {
        output: PathBuf,
        hash: String,
        dest: PathBuf,
    },
    /// Download the two official archives. Requires SEC_USER_AGENT.
    Download { dir: PathBuf },
    /// Index every registrant and queue filings by inclusive filing dates.
    Index {
        #[arg(long)]
        submissions: PathBuf,
        #[arg(long)]
        facts: PathBuf,
        #[arg(long)]
        db: PathBuf,
        #[arg(long)]
        since: String,
        #[arg(long)]
        through: String,
        #[arg(long)]
        all_forms: bool,
    },
    /// Count registrants, queued work and outcomes.
    Stats { db: PathBuf },
    /// Extract a validated Companyfacts member from the indexed archive.
    Facts {
        db: PathBuf,
        archive: PathBuf,
        cik: String,
        output: PathBuf,
    },
    /// Resume a bounded batch. Use one fetch process per archive.
    Fetch {
        db: PathBuf,
        output: PathBuf,
        #[arg(long, default_value = "policy.toml")]
        policy: PathBuf,
        #[arg(long)]
        cik: Option<String>,
        #[arg(long)]
        ticker: Option<String>,
        /// Restrict retrieval to one or more comma-separated SEC forms.
        #[arg(long, value_delimiter = ',')]
        form: Vec<String>,
        /// Inclusive filing dates within the indexed window.
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        through: Option<String>,
        /// Compress newly saved objects. Existing objects retain their encoding.
        #[arg(long)]
        gzip: bool,
        /// Stop before the next filing if available storage falls below this many MiB.
        #[cfg(target_os = "linux")]
        #[arg(long, default_value_t = 1024)]
        reserve_mib: u64,
        #[arg(long,default_value_t=25,value_parser=clap::value_parser!(u32).range(1..=10000))]
        limit: u32,
        #[arg(long)]
        retry: bool,
        /// Concurrent downloads and parsing, sharing a single SEC request clock.
        #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u8).range(1..=6))]
        workers: u8,
    },
}

fn main() -> Result<()> {
    match Args::parse().command {
        Command::Read { output, hash, dest } => {
            use std::io::Write;
            let bytes = Objects {
                dir: &output,
                gzip: false,
            }
            .load(&hash)?;
            let mut f = File::create_new(dest)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            Ok(())
        }
        Command::Batches { db, size } => {
            let db = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let mut stmt=db.prepare("select ticker from symbols group by ticker having count(distinct cik)=1 order by ticker")?;
            let tickers = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let (valid, excluded): (Vec<_>, Vec<_>) = tickers.into_iter().partition(|t| {
                !t.is_empty()
                    && t.len() <= 12
                    && t.starts_with(|c: char| c.is_ascii_uppercase())
                    && t.bytes().all(|b| {
                        b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'.'
                    })
            });
            let total: i64 =
                db.query_row("select count(distinct ticker) from symbols", [], |r| {
                    r.get(0)
                })?;
            eprintln!(
                "{} symbols, {} malformed, {} ambiguous",
                valid.len(),
                excluded.len(),
                usize::try_from(total)?
                    .saturating_sub(valid.len())
                    .saturating_sub(excluded.len())
            );
            for batch in valid.chunks(usize::from(size)) {
                println!("{}", batch.join(","));
            }
            Ok(())
        }
        Command::Reparse {
            db,
            output,
            form,
            gzip,
        } => {
            let _lease = worker_lease(&db)?;
            let mut conn =
                Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            reparse::run(&mut conn, &Objects { dir: &output, gzip }, &form)
        }
        Command::Verify {
            db,
            output,
            manifest,
        } => {
            let reader = File::open(&db)?;
            reader
                .try_lock_shared()
                .map_err(|_| "worker active, use a SQLite backup or wait for completion")?;
            let db = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            verify(&db, &output, manifest.as_deref())
        }

        Command::Download { dir } => {
            let contact = std::env::var("SEC_USER_AGENT")?;
            fs::create_dir_all(&dir)?;
            for (prefix, name) in [
                ("bulkdata", "submissions.zip"),
                ("xbrl", "companyfacts.zip"),
            ] {
                let dest = dir.join(name);
                if dest.exists() {
                    return Err("choose a fresh download directory".into());
                }
                let result = download_sec_archive_to_file(
                    &format!("https://www.sec.gov/Archives/edgar/daily-index/{prefix}/{name}"),
                    &dest,
                    &contact,
                )?;
                println!("{name} {}", result.sha256);
            }
            Ok(())
        }
        Command::Index {
            submissions,
            facts,
            db,
            since,
            through,
            all_forms,
        } => index(&db, &submissions, &facts, &since, &through, all_forms),
        Command::Stats { db } => stats(&Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?),
        Command::Facts {
            db,
            archive,
            cik,
            output,
        } => {
            let db = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let (member,hash):(String,String)=db.query_row("select member,json_extract(config,'$.facts_sha256') from facts,snapshot where cik=?",[&cik],|r|Ok((r.get(0)?,r.get(1)?)))?;
            if digest(&archive)? != hash {
                return Err("wrong facts archive".into());
            }
            let mut zip = ZipArchive::new(BufReader::new(File::open(archive)?))?;
            let bytes = read_member(zip.by_name(&member)?)?;
            let doc: serde_json::Value = serde_json::from_slice(&bytes)?;
            if screener::sources::normalized_cik(doc.get("cik")).as_deref() != Some(cik.as_str())
                || !doc.get("facts").is_some_and(serde_json::Value::is_object)
            {
                return Err("wrong facts identity".into());
            }
            println!(
                "{}",
                Objects {
                    dir: &output,
                    gzip: false
                }
                .put(&bytes)?
            );
            Ok(())
        }
        Command::Fetch {
            db,
            output,
            policy,
            cik,
            ticker,
            form,
            since,
            through,
            gzip,
            #[cfg(target_os = "linux")]
            reserve_mib,
            limit,
            retry,
            workers,
        } => {
            let _lease = worker_lease(&db)?;
            let conn =
                Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            conn.busy_timeout(std::time::Duration::from_secs(30))?;
            let client =
                screener::sources::SecDocumentFetcher::archive(&screener::policy::load(&policy)?.0);
            let jobs = select_jobs(
                &conn,
                Selection {
                    form,
                    cik,
                    ticker,
                    since,
                    through,
                    limit,
                    retry,
                },
            )?;
            let store = Objects { dir: &output, gzip };
            batch::run(
                conn,
                jobs,
                &store,
                client,
                workers,
                #[cfg(target_os = "linux")]
                reserve_mib,
            )
        }
    }
}

fn digest(path: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn stats(db: &Connection) -> Result<()> {
    for (label, sql) in [
        ("registrants", "select count(*) from issuers"),
        ("with_ticker", "select count(distinct cik) from symbols"),
        ("fact_files", "select count(*) from facts"),
        (
            "linked_facts",
            "select count(*) from facts join issuers using(cik)",
        ),
        ("queued_filings", "select count(*) from jobs"),
        ("filers_in_queue", "select count(distinct cik) from jobs"),
        ("distinct_forms", "select count(distinct form) from jobs"),
        (
            "orphan_jobs",
            "select count(*) from jobs left join issuers using(cik) where issuers.cik is null",
        ),
        ("rejected", "select count(*) from rejected"),
    ] {
        let count: i64 = db.query_row(sql, [], |r| r.get(0))?;
        println!("{label} {count}");
    }
    for row in db
        .prepare("select state,count(*) from jobs group by state")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
    {
        let (s, n) = row?;
        println!("{s} {n}");
    }
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Rows {
    accession_number: Vec<String>,
    form: Vec<String>,
    filing_date: Vec<String>,
    primary_document: Vec<String>,
    items: Vec<String>,
}
#[derive(Deserialize)]
struct Filings {
    recent: Rows,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header {
    cik: String,
    name: String,
    sic: Option<String>,
    entity_type: Option<String>,
    state_of_incorporation: Option<String>,
    tickers: Vec<String>,
    exchanges: Vec<Option<String>>,
    filings: Filings,
}
fn wanted(form: &str) -> bool {
    matches!(
        form.strip_suffix("/A").unwrap_or(form),
        "10-K"
            | "10-KT"
            | "8-K"
            | "10-Q"
            | "10-QT"
            | "20-F"
            | "40-F"
            | "6-K"
            | "DEF 14A"
            | "DEFA14A"
            | "NT 10-K"
            | "NT 10-Q"
            | "S-1"
            | "S-3"
            | "424B5"
            | "N-CSR"
    )
}
fn identity(name: &str) -> Result<(&str, bool)> {
    let body = name
        .strip_prefix("CIK")
        .and_then(|n| n.strip_suffix(".json"))
        .ok_or("bad SEC filename")?;
    let (cik, part) = body
        .split_once("-submissions-")
        .map_or((body, None), |(a, b)| (a, Some(b)));
    if cik.len() != 10
        || !cik.bytes().all(|b| b.is_ascii_digit())
        || part.is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("invalid member".into());
    }
    Ok((cik, part.is_some()))
}
fn valid_accession(acc: &str) -> bool {
    acc.len() == 20
        && acc.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 10 | 13) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}
fn add_member(
    db: &Connection,
    name: &str,
    bytes: &[u8],
    since: &str,
    through: &str,
    all: bool,
) -> Result<()> {
    let (cik, history) = identity(name)?;
    let rows = if history {
        serde_json::from_slice::<Rows>(bytes)?
    } else {
        let h: Header = serde_json::from_slice(bytes)?;
        if h.cik != cik {
            return Err("issuer CIK mismatch".into());
        }
        db.prepare_cached("insert into issuers values (?,?,?,?,?)")?
            .execute(params![
                cik,
                h.name,
                h.sic,
                h.entity_type,
                h.state_of_incorporation
            ])?;
        for (i, ticker) in h.tickers.iter().enumerate() {
            db.prepare_cached("insert into symbols values (?,?,?)")?
                .execute(params![
                    cik,
                    ticker,
                    h.exchanges.get(i).and_then(Option::as_deref)
                ])?;
        }
        h.filings.recent
    };
    let n = rows.form.len();
    if [
        rows.accession_number.len(),
        rows.filing_date.len(),
        rows.primary_document.len(),
        rows.items.len(),
    ]
    .iter()
    .any(|l| *l != n)
    {
        return Err("unaligned SEC columns".into());
    }
    let mut insert = db.prepare_cached(
        "insert into jobs(cik,accession,form,filed,primary_doc,items) values(?,?,?,?,?,?)",
    )?;
    for ((((form, acc), date), doc), items) in rows
        .form
        .iter()
        .zip(rows.accession_number)
        .zip(rows.filing_date)
        .zip(rows.primary_document)
        .zip(rows.items)
    {
        if !all && !wanted(form) {
            continue;
        }
        validate_date(&date)?;
        if date.as_str() < since || date.as_str() > through {
            continue;
        }
        if !valid_accession(&acc) || form.is_empty() {
            return Err("invalid filing identity".into());
        }
        insert.execute(params![cik, acc, form, date, doc, items])?;
    }
    Ok(())
}
fn read_member(reader: impl Read) -> Result<Vec<u8>> {
    const LIMIT: u64 = 64 * 1024 * 1024;
    let mut data = Vec::new();
    reader
        .take(LIMIT.saturating_add(1))
        .read_to_end(&mut data)?;
    if u64::try_from(data.len())? > LIMIT {
        return Err("member too large".into());
    }
    Ok(data)
}
fn index(
    path: &Path,
    sub: &Path,
    facts: &Path,
    since: &str,
    through: &str,
    all: bool,
) -> Result<()> {
    validate_date(since)?;
    validate_date(through)?;
    if since > through {
        return Err("reversed range".into());
    }
    let config = json!({"since":since,"through":through,"all_forms":all,"submissions_sha256":digest(sub)?,"facts_sha256":digest(facts)?});
    println!("{config}");
    File::create_new(path)?;
    let mut db = Connection::open(path)?;
    let mut tx = db.transaction()?;
    tx.execute_batch("create table snapshot(config text);
 create table issuers(cik text primary key,name text,sic text,entity_type text,incorporated text) without rowid;
 create table symbols(cik text,ticker text,exchange text);
 create table facts(cik text primary key,member text) without rowid;
 create table rejected(member text,reason text);
 create table jobs(cik text,accession text,form text,filed text,primary_doc text,items text,state text default 'pending',raw_hash text,parsed_hash text,reason text,primary key(cik,accession)) without rowid;")?;
    tx.execute("insert into snapshot values(?)", [config.to_string()])?;
    let mut zip = ZipArchive::new(BufReader::new(File::open(facts)?))?;
    if zip.is_empty() || zip.len() > 2_000_000 {
        return Err("unexpected facts inventory size".into());
    }
    for i in 0..zip.len() {
        let file = zip.by_index(i)?;
        let (cik, part) = identity(file.name())?;
        if part {
            return Err("unexpected facts member".into());
        }
        tx.prepare_cached("insert into facts values(?,?)")?
            .execute(params![cik, file.name()])?;
    }
    let mut subs = ZipArchive::new(BufReader::new(File::open(sub)?))?;
    if subs.is_empty() || subs.len() > 2_000_000 {
        return Err("unexpected submission inventory size".into());
    }
    for i in 0..subs.len() {
        let file = subs.by_index(i)?;
        let name = file.name().to_string();
        let bytes = read_member(file)?;
        if name == "placeholder.txt" && bytes == b"Placeholder file" {
            continue;
        }
        let save = tx.savepoint()?;
        if let Err(e) = add_member(&save, &name, &bytes, since, through, all) {
            drop(save);
            if e.is::<rusqlite::Error>() {
                return Err(e);
            }
            tx.execute(
                "insert into rejected values(?,?)",
                params![name, e.to_string()],
            )?;
        } else {
            save.commit()?;
        }
        if i.checked_rem(100000) == Some(0) {
            eprintln!("{i}/{}", subs.len());
        }
    }
    tx.execute_batch("create index queue on jobs(state,filed desc,cik,accession);create index tickers on symbols(ticker,cik);")?;
    if !tx.query_row("select exists(select 1 from issuers)", [], |r| {
        r.get::<_, bool>(0)
    })? {
        return Err("no issuer records".into());
    }
    tx.commit()?;
    stats(&db)?;
    if db.query_row("select exists(select 1 from rejected)", [], |r| {
        r.get::<_, bool>(0)
    })? {
        return Err("incomplete index: inspect rejected table".into());
    }
    Ok(())
}

struct Job {
    cik: String,
    acc: String,
    form: String,
    doc: String,
    items: String,
    hash: Option<String>,
}
fn worker_lease(db: &Path) -> Result<File> {
    let file = File::options().read(true).write(true).open(db)?;
    file.try_lock()
        .map_err(|_| "archive already locked or worker lock unavailable")?;
    Ok(file)
}

struct Selection {
    form: Vec<String>,
    cik: Option<String>,
    ticker: Option<String>,
    since: Option<String>,
    through: Option<String>,
    limit: u32,
    retry: bool,
}
fn select_jobs(conn: &Connection, query: Selection) -> Result<Vec<Job>> {
    let (first, last): (String, String) = conn.query_row(
        "select json_extract(config,'$.since'),json_extract(config,'$.through') from snapshot",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let since = query.since.as_deref().unwrap_or(&first);
    let through = query.through.as_deref().unwrap_or(&last);
    validate_date(since)?;
    validate_date(through)?;
    if since > through || since < first.as_str() || through > last.as_str() {
        return Err("invalid or out-of-snapshot filing window".into());
    }
    let state = if query.retry { "failed" } else { "pending" };
    let forms = if query.form.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&query.form)?)
    };
    let mut stmt = conn.prepare(
        "select cik,accession,form,primary_doc,items,raw_hash from jobs
        where state=?1 and (?2 is null or cik=?2)
          and (?3 is null or cik in (select cik from symbols where ticker=?3))
          and (?4 is null or form in (select value from json_each(?4)))
          and filed between ?5 and ?6
        order by filed desc,cik,accession limit ?7",
    )?;
    let jobs = stmt
        .query_map(
            params![
                state,
                query.cik,
                query.ticker,
                forms,
                since,
                through,
                query.limit
            ],
            |r| {
                Ok(Job {
                    cik: r.get(0)?,
                    acc: r.get(1)?,
                    form: r.get(2)?,
                    doc: r.get(3)?,
                    items: r.get(4)?,
                    hash: r.get(5)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(jobs)
}

fn process(
    mut client: Option<&mut screener::sources::SecDocumentFetcher>,
    store: &Objects<'_>,
    job: &mut Job,
) -> Result<(&'static str, String)> {
    use screener::dossier::{filing, ixbrl, sections};
    let current = job.form.starts_with("8-K") && filing::supported(&job.form);
    let quarterly = matches!(job.form.trim_end_matches("/A"), "10-Q" | "10-QT");
    let bytes = if let Some(h) = &job.hash {
        store.read(h, screener::model::MAX_PAYLOAD_BYTES)?
    } else {
        let client = client
            .as_deref_mut()
            .ok_or("no archived source for offline reparse")?;
        let raw = if current {
            match client.complete_submission(&job.cik, &job.acc) {
                Ok(raw) => raw,
                Err(screener::error::Error::Source(message))
                    if message.contains("(response_too_large)") =>
                {
                    client.document(&job.cik, &job.acc, &job.doc, false)?
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            client.document(&job.cik, &job.acc, &job.doc, quarterly)?
        };
        job.hash = Some(store.put(&raw)?);
        raw
    };
    let (state, data) = if filing::supported(&job.form) {
        let mut f = filing::parse(
            &bytes,
            Some(&job.form),
            Some(&job.cik),
            current.then_some(job.items.as_str()),
        )?;
        if current && f.accession.is_none() && !bytes.windows(10).any(|w| w == b"<DOCUMENT>") {
            f.issues.insert("Complete submission unavailable. Only the primary and separately indexed text exhibits were processed. Review all remaining attachments.".into());
            let separate = separate_exhibits(
                client.ok_or("partial submission requires original supplemental evidence")?,
                store,
                job,
            )?;
            let mut report = serde_json::to_value(f)?;
            report
                .as_object_mut()
                .ok_or("invalid filing")?
                .insert("separate_exhibits".into(), separate);
            return Ok(("review", store.put(&serde_json::to_vec(&report)?)?));
        }
        if current
            && (f.accession.as_ref() != Some(&job.acc)
                || f.filename.as_ref() != Some(&job.doc)
                || job.items.is_empty())
        {
            f.issues
                .insert("missing items or inconsistent SEC primary identity".into());
        }
        if current
            && f.attachments.iter().any(|a| {
                a.filename
                    .as_deref()
                    .is_some_and(|n| n.to_ascii_lowercase().ends_with(".pdf"))
            })
        {
            let mut pdfs = Vec::new();
            if let Ok(s) = std::str::from_utf8(&bytes) {
                for chunk in s.split("<DOCUMENT>").skip(1) {
                    let Some((header, body)) = chunk.split_once("<TEXT>") else {
                        continue;
                    };
                    let Some(name) = header
                        .lines()
                        .find_map(|l| l.strip_prefix("<FILENAME>"))
                        .map(str::trim)
                    else {
                        continue;
                    };
                    let Some((body, _)) = body.split_once("</TEXT>") else {
                        continue;
                    };
                    if let Some(data) = filing::pdf_body(name, body) {
                        pdfs.push(json!({"filename":name,"sha256":store.put(&data)?}));
                    }
                }
            }
            f.issues
                .insert("PDF attachment content requires separate review".into());
            let mut report = serde_json::to_value(f)?;
            report
                .as_object_mut()
                .ok_or("invalid filing")?
                .insert("pdfs".into(), json!(pdfs));
            return Ok(("review", store.put(&serde_json::to_vec(&report)?)?));
        }
        (
            if f.issues.is_empty() {
                "parsed"
            } else {
                "review"
            },
            serde_json::to_vec(&f)?,
        )
    } else {
        if bytes.starts_with(b"%PDF") || bytes.contains(&0) {
            return Err("unsupported binary primary".into());
        }
        let text = std::str::from_utf8(&bytes)?;
        let (lines, links) = sections::render_document(text)?;
        if lines.is_empty() {
            return Err("empty document".into());
        }
        let parts = if quarterly {
            sections::extract_sections(&bytes, sections::SectionForm::TenQ)?
        } else {
            Vec::new()
        };
        let (inline, warning) = match ixbrl::parse_ixbrl(&bytes) {
            Ok(i) if !i.truncated => (Some(i), None),
            Ok(i) => (Some(i), Some("truncated inline facts".to_string())),
            Err(e) => (None, Some(e.to_string())),
        };
        let mut issues = std::collections::BTreeSet::new();
        if quarterly {
            issues = quarter::issues(inline.as_ref(), &job.cik, &job.form);
            if parts.is_empty() {
                issues.insert("quarterly sections unavailable".to_string());
            }
        }
        if let Some(reason) = &warning {
            issues.insert(reason.clone());
        }
        let label = if !issues.is_empty() {
            "review"
        } else if quarterly {
            "sections"
        } else {
            "text_only"
        };
        (
            label,
            serde_json::to_vec(
                &json!({"form":job.form,"sha256":job.hash,"lines":lines,"links":links,"sections":parts,"inline_xbrl":inline,"warning":warning,"issues":issues}),
            )?,
        )
    };
    Ok((state, store.put(&data)?))
}

fn separate_exhibits(
    client: &mut screener::sources::SecDocumentFetcher,
    store: &Objects<'_>,
    job: &Job,
) -> Result<serde_json::Value> {
    use serde_json::Value;
    let detail = client.document(
        &job.cik,
        &job.acc,
        &format!("{}-index.json", job.acc),
        false,
    )?;
    let index: Value = serde_json::from_slice(&detail)?;
    for (path, want) in [
        ("/filersInfo/filers/0/cik", job.cik.as_str()),
        ("/filingInfo/accno", &job.acc),
        ("/filingInfo/type", &job.form),
        ("/filingInfo/withdrawn-flag", "N"),
        ("/filingDocs/format-files/files/0/doc", &job.doc),
    ] {
        if index.pointer(path).and_then(Value::as_str) != Some(want) {
            return Err("unmatched SEC document inventory".into());
        }
    }
    let mut exhibits = Vec::new();
    let mut budget = screener::model::MAX_PAYLOAD_BYTES;
    let rows = index
        .pointer("/filingDocs/format-files/files")
        .and_then(Value::as_array)
        .ok_or("no document index")?;
    for row in rows {
        let Some(kind) = row
            .get("type")
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("EX-"))
        else {
            continue;
        };
        let name = row
            .get("doc")
            .and_then(Value::as_str)
            .ok_or("no document name")?;
        if !matches!(name.rsplit('.').next(), Some("htm" | "html" | "txt")) || exhibits.len() >= 32
        {
            continue;
        }
        let data = client.document(&job.cik, &job.acc, name, false)?;
        budget = budget
            .checked_sub(u64::try_from(data.len())?)
            .ok_or("supplemental exhibits size limit")?;
        let (lines, links) =
            screener::dossier::sections::render_document(std::str::from_utf8(&data)?)?;
        exhibits.push(json!({"kind":kind,"filename":name,"sha256":store.put(&data)?,"lines":lines,"links":links}));
    }
    Ok(
        json!({"index_sha256":store.put(&detail)?,"format_rows":rows.len(),"text_exhibits":exhibits}),
    )
}

fn verify(db: &Connection, dir: &Path, manifest: Option<&Path>) -> Result<()> {
    use std::io::{BufWriter, Write};
    let mut output = manifest
        .map(File::create_new)
        .transpose()?
        .map(BufWriter::new);
    let mut summary = std::collections::BTreeMap::<String, usize>::new();
    let store = Objects { dir, gzip: false };
    let mut stmt = db.prepare(
        "select accession,form,state,raw_hash,parsed_hash,cik,filed,items,primary_doc,reason from jobs where state<>'pending' order by cik,accession",
    )?;
    let mut rows = stmt.query([])?;
    let mut checked = 0usize;
    let mut failed = 0usize;
    while let Some(row) = rows.next()? {
        let acc: String = row.get(0)?;
        let form: String = row.get(1)?;
        let state: String = row.get(2)?;
        let raw: Option<String> = row.get(3)?;
        let parsed: Option<String> = row.get(4)?;
        let cik: String = row.get(5)?;
        let count = summary.entry(state.clone()).or_default();
        *count = count.saturating_add(1);
        let mut entry = json!({"accession":acc,"cik":cik,"form":form,"state":state,"raw_hash":raw,"parsed_hash":parsed,
            "filed":row.get::<_,String>(6)?,"indexed_items":row.get::<_,String>(7)?,"primary":row.get::<_,String>(8)?});
        if let Some(h) = &raw {
            store.read(h, screener::model::MAX_PAYLOAD_BYTES)?;
        }
        if state == "failed" {
            entry
                .as_object_mut()
                .ok_or("manifest object")?
                .insert("reason".into(), json!(row.get::<_, Option<String>>(9)?));
            if let Some(writer) = output.as_mut() {
                writeln!(writer, "{entry}")?;
            }
            failed = failed.saturating_add(1);
            continue;
        }
        let h = parsed.ok_or("missing parsed object")?;
        let obj: serde_json::Value = serde_json::from_slice(&store.load(&h)?)?;
        if screener::dossier::filing::supported(&form) {
            if form.starts_with("10-K") {
                integrity::check_annual(&obj, &cik, &state)
                    .map_err(|e| format!("{cik} {acc} {e}"))?;
            }
            integrity::check_items(&obj)
                .map_err(|e| format!("{cik} {acc} item verification failed: {e}"))?;
        }
        if let Some(pdfs) = obj.get("pdfs") {
            for pdf in pdfs.as_array().ok_or("bad PDF list")? {
                let hash = pdf
                    .get("sha256")
                    .and_then(serde_json::Value::as_str)
                    .ok_or("missing PDF hash")?;
                store.read(hash, screener::model::MAX_PAYLOAD_BYTES)?;
            }
        }
        if let Some(extra) = obj.get("separate_exhibits") {
            let hashes = extra
                .pointer("/text_exhibits")
                .and_then(serde_json::Value::as_array)
                .ok_or("invalid exhibit list")?
                .iter()
                .map(|x| x.get("sha256"))
                .chain(std::iter::once(extra.get("index_sha256")));
            for h in hashes {
                let hash = h
                    .and_then(serde_json::Value::as_str)
                    .ok_or("missing exhibit hash")?;
                store.read(hash, screener::model::MAX_PAYLOAD_BYTES)?;
            }
        }
        let field = |name: &str| obj.get(name).and_then(serde_json::Value::as_str);
        if raw.is_none()
            || field("sha256") != raw.as_deref()
            || field("form") != Some(form.as_str())
            || (form.starts_with("8-K")
                && state == "parsed"
                && field("accession") != Some(acc.as_str()))
        {
            return Err(format!("association mismatch for {acc}").into());
        }
        if let Some(writer) = output.as_mut() {
            let fields = entry.as_object_mut().ok_or("manifest object")?;
            for name in ["alerts", "issues", "warning", "report_period_end", "pdfs"] {
                if let Some(v) = obj.get(name) {
                    fields.insert(name.to_string(), v.clone());
                }
            }
            for (name, path) in [
                ("item_count", "/items"),
                ("section_count", "/sections"),
                ("attachment_count", "/attachments"),
                ("inline_fact_count", "/inline_xbrl/facts"),
            ] {
                if let Some(values) = obj.pointer(path).and_then(serde_json::Value::as_array) {
                    fields.insert(name.to_string(), json!(values.len()));
                }
            }
            writeln!(writer, "{entry}")?;
        }
        checked = checked.saturating_add(1);
    }
    if let Some(mut writer) = output {
        writer.flush()?;
        writer.get_ref().sync_all()?;
    }
    println!("verified {checked}, failed jobs {failed}");
    println!("{}", serde_json::to_string(&summary)?);
    if failed > 0 {
        return Err("unresolved failed jobs".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn archive(path: &Path, files: &[(&str, serde_json::Value)]) -> Result<()> {
        let mut z = zip::ZipWriter::new(File::create_new(path)?);
        for (name, body) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default())?;
            z.write_all(&serde_json::to_vec(body)?)?;
        }
        z.finish()?;
        Ok(())
    }
    #[test]
    fn historical_members_and_cik_only_issuers_survive() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let sub = dir.join("sub");
        let facts = dir.join("facts");
        let path = dir.join("db");
        let history = json!({"accessionNumber":["0000000001-25-000001"],"filingDate":["2025-01-02"],"form":["8-K/A"],"primaryDocument":["a.htm"],"items":["5.02"]});
        let empty =
            json!({"accessionNumber":[],"filingDate":[],"form":[],"primaryDocument":[],"items":[]});
        archive(
            &sub,
            &[
                ("CIK0000000001-submissions-001.json", history),
                (
                    "CIK0000000001.json",
                    json!({"cik":"0000000001","name":"issuer","tickers":[],"exchanges":[],"filings":{"recent":empty}}),
                ),
                (
                    "CIK0000000002.json",
                    json!({"cik":"0000000002","name":"unknown exchange","tickers":["ABC"],"exchanges":[null],"filings":{"recent":empty}}),
                ),
            ],
        )?;
        archive(
            &facts,
            &[("CIK0000000001.json", json!({"cik":1,"facts":{}}))],
        )?;
        index(&path, &sub, &facts, "2025-01-02", "2025-01-02", false)?;
        let db = Connection::open(path)?;
        check_eq!(
            db.query_row("select count(*) from issuers", [], |r| r.get::<_, i64>(0))?,
            2
        );
        check_eq!(
            db.query_row(
                "select count(*) from jobs join issuers using(cik)",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        check!(add_member(&db,"CIK0000000001-submissions-002.json",br#"{"form":["8-K"],"accessionNumber":[],"filingDate":[],"primaryDocument":[],"items":[]}"#,"2025-01-01","2026-01-01",false).is_err());
        let lock = worker_lease(&dir.join("db"))?;
        check!(worker_lease(&dir.join("db")).is_err());
        drop(lock);
        let window = || Selection {
            form: vec!["10-K".into(), "8-K/A".into()],
            cik: None,
            ticker: None,
            since: Some("2025-01-02".into()),
            through: None,
            limit: 10,
            retry: false,
        };
        check_eq!(select_jobs(&db, window())?.len(), 1);
        check!(
            select_jobs(
                &db,
                Selection {
                    since: Some("2024-12-31".into()),
                    ..window()
                }
            )
            .is_err()
        );
        check!(
            select_jobs(
                &db,
                Selection {
                    form: vec!["8-K".into()],
                    ..window()
                }
            )?
            .is_empty()
        );
        check!(
            select_jobs(
                &db,
                Selection {
                    retry: true,
                    ..window()
                }
            )?
            .is_empty()
        );
        let store = Objects { dir, gzip: false };
        let raw = store.put(b"example")?;
        let parsed = Objects { dir, gzip: true }.put(&serde_json::to_vec(
            &json!({"form":"8-K/A","accession":"0000000001-25-000001","sha256":raw,"items":[],"lines":["example"]}),
        )?)?;
        db.execute(
            "update jobs set state='parsed',raw_hash=?,parsed_hash=?",
            params![raw, parsed],
        )?;
        let manifest = dir.join("manifest.jsonl");
        verify(&db, dir, Some(&manifest))?;
        let row: serde_json::Value = serde_json::from_slice(&fs::read(&manifest)?)?;
        check_eq!(row.get("cik"), Some(&json!("0000000001")));
        check!(verify(&db, dir, Some(&manifest)).is_err());
        db.execute(
            "update jobs set state='failed',parsed_hash=null,reason='HTTP 404'",
            [],
        )?;
        let failed = dir.join("failed.jsonl");
        check!(verify(&db, dir, Some(&failed)).is_err());
        let row: serde_json::Value = serde_json::from_slice(&fs::read(&failed)?)?;
        check_eq!(row.get("reason"), Some(&json!("HTTP 404")));
        db.execute(
            "update jobs set state='parsed',parsed_hash=?,reason=null",
            [parsed],
        )?;
        fs::write(dir.join(raw), b"changed")?;
        check!(verify(&db, dir, None).is_err());
        Ok(())
    }
    #[test]
    fn invalid_file_and_accession_names_fail() {
        assert!(identity("../CIK0000000001.json").is_err());
        assert!(identity("CIK0000000001-submissions-X.json").is_err());
        assert!(!valid_accession("0000000001-250-00001"));
        assert!(!valid_accession("0000000001-25-00/001"));
        assert!(wanted("20-F/A"));
        assert!(!wanted("4"));
    }
}
