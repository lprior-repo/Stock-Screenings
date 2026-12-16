use clap::Args;
use screener::{
    error::{Error, Result},
    model, policy,
    sources::cross_check,
    store::Store,
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Args)]
pub(super) struct Options {
    #[arg(long, required_unless_present = "all", conflicts_with = "all")]
    ticker: Option<String>,
    /// Check every security in the verified snapshot without network access.
    #[arg(long, requires = "offline", conflicts_with = "receipt")]
    all: bool,
    /// Completed US session. Defaults to the snapshot date or the previous session.
    #[arg(long)]
    as_of: Option<String>,
    #[arg(long)]
    snapshot: Option<String>,
    /// Compare a verified market-evidence receipt for this ticker and session.
    #[arg(long)]
    receipt: Option<String>,
    /// Read only archived evidence. Required for synthetic snapshots.
    #[arg(long, requires = "snapshot")]
    offline: bool,
    #[arg(long, default_value = "policy.toml")]
    policy: PathBuf,
    /// New directory for report.json and the public source bodies named by SHA-256.
    #[arg(long)]
    output_dir: PathBuf,
    /// Return a failure after writing the report if a requested check was inconclusive or conflicted.
    #[arg(long)]
    strict: bool,
}

pub(super) fn run(root: &Path, options: Options) -> Result<()> {
    let (policy, bytes) = policy::load(&options.policy)?;
    let ticker = options
        .ticker
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let archived = options
        .snapshot
        .as_deref()
        .map(|id| -> Result<_> {
            let store = Store::open_read_only(root)?;
            let snapshot = store.verify(id)?;
            if !options.offline && snapshot.mode == model::SnapshotMode::Fixture {
                return Err(Error::Invalid(
                    "synthetic snapshots require --offline".into(),
                ));
            }
            if !options.all && !snapshot.securities.iter().any(|s| s.ticker == ticker) {
                return Err(Error::NotFound(format!("ticker {ticker} in snapshot")));
            }
            Ok((store, snapshot))
        })
        .transpose()?;
    let as_of = match (options.as_of.as_deref(), archived.as_ref()) {
        (Some(date), Some((_, s))) if date != s.as_of => {
            return Err(Error::Invalid("snapshot date mismatch".into()));
        }
        (_, Some((_, s))) => s.as_of.clone(),
        (Some(date), None) => date.to_owned(),
        _ => screener::calendar::last_session_before(&super::current_eastern_date()?)?,
    };
    model::validate_date(&as_of)?;
    if !options.offline && as_of >= super::current_eastern_date()? {
        return Err(Error::Invalid(
            "use a prior completed session for public checks".into(),
        ));
    }
    if options.output_dir.try_exists()? {
        return Err(Error::Invalid("choose a new output directory".into()));
    }
    if options.all {
        let (store, snapshot) = archived
            .as_ref()
            .ok_or_else(|| Error::Invalid("bulk check needs a snapshot".into()))?;
        return roster(store, snapshot, &options);
    }
    let receipt = options
        .receipt
        .as_deref()
        .map(|id| -> Result<_> {
            let receipt =
                screener::market_evidence_store::MarketEvidenceStore::open_read_only(root)?
                    .replay(id)?;
            if receipt.capture.symbol != ticker || receipt.capture.as_of != as_of {
                return Err(Error::Invalid("market receipt scope mismatch".into()));
            }
            Ok(receipt)
        })
        .transpose()?;
    let mut blockers = BTreeSet::new();
    let public = if options.offline {
        None
    } else {
        let (report, bodies) = cross_check::public_report(&policy, &as_of, &ticker)?;
        public_blockers(&report, &policy, &as_of, &mut blockers)?;
        Some((report, bodies))
    };
    let snapshot_checks = archived
        .as_ref()
        .map(|(store, s)| {
            cross_check::archived_checks(
                store,
                &cross_check::ArchiveIndex::new(s),
                &ticker,
                public.as_ref().map(|pair| &pair.0),
                &mut blockers,
            )
        })
        .transpose()?;
    let market = receipt
        .as_ref()
        .map(|r| {
            cross_check::receipt_checks(
                r,
                archived.as_ref().map(|pair| &pair.1),
                public.as_ref().map(|pair| &pair.0),
                &mut blockers,
            )
        })
        .transpose()?;
    let report = serde_json::json!({
        "market_receipt_checks":market,
        "schema_version":1, "as_of":as_of, "ticker":ticker,"policy_sha256":model::sha256(&bytes),
        "snapshot":options.snapshot,"snapshot_checks":snapshot_checks,"receipt":options.receipt,
        "public":public.as_ref().map(|pair|&pair.0),
        "limitations":["Latest published data can include revisions. This is not a historical vintage.",
            "Matching releases can share an upstream source. Nasdaq Close/Last has unverified adjustment basis.",
            "Nasdaq amounts are displayed units with unconfirmed scale. Ratios are fractions. Annual releases may postdate their fiscal end.",
            "These checks do not grant investment approval."],
        "blockers":blockers,
    });
    let encoded = serde_json::to_vec_pretty(&report)?;
    let dir = options.output_dir;
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(&dir)?;
    if let Some((_, bodies)) = public {
        let mut written = BTreeSet::new();
        for body in bodies {
            if written.insert(body.reference.hash.clone()) {
                fs::write(dir.join(body.reference.hash), body.bytes)?;
            }
        }
    }
    super::write_atomic(&dir.join("report.json"), &encoded)?;
    super::emit(&format!(
        "{}\n",
        serde_json::to_string_pretty(
            &serde_json::json!({"report":dir.join("report.json"),"blockers":blockers})
        )?
    ))?;
    if options.strict && !blockers.is_empty() {
        return Err(Error::Invalid("cross-check blockers recorded".into()));
    }
    Ok(())
}

fn roster(store: &Store, snapshot: &model::Snapshot, options: &Options) -> Result<()> {
    if snapshot.securities.is_empty() {
        return Err(Error::Invalid("empty snapshot".into()));
    }
    let dir = &options.output_dir;
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(dir)?;
    let index = cross_check::ArchiveIndex::new(snapshot);
    let mut blocked = 0usize;
    let mut members = Vec::new();
    members
        .try_reserve(snapshot.securities.len())
        .map_err(|_| Error::Limit("roster reports".into()))?;
    for (ordinal, security) in snapshot.securities.iter().enumerate() {
        let mut blockers = BTreeSet::new();
        let checks =
            cross_check::archived_checks(store, &index, &security.ticker, None, &mut blockers)?;
        if !blockers.is_empty() {
            blocked = blocked.saturating_add(1);
        }
        let file = format!("security-{ordinal:05}.json");
        let bytes = serde_json::to_vec_pretty(&serde_json::json!({
            "schema_version":1,"ticker":security.ticker,"as_of":snapshot.as_of,"snapshot":options.snapshot,
            "snapshot_checks":checks,"blockers":blockers
        }))?;
        super::write_atomic(&dir.join(&file), &bytes)?;
        members.push(serde_json::json!({"ticker":security.ticker,"file":file,
            "sha256":model::sha256(&bytes),"blocker_count":blockers.len()}));
    }
    let summary = serde_json::json!({"schema_version":1,"snapshot":options.snapshot,"mode":snapshot.mode,
        "as_of":snapshot.as_of,"securities":members.len(),"blocked":blocked,"members":members});
    super::write_atomic(
        &dir.join("report.json"),
        &serde_json::to_vec_pretty(&summary)?,
    )?;
    super::emit(&format!(
        "{} securities, {blocked} with blockers. See {}\n",
        snapshot.securities.len(),
        dir.join("report.json").display()
    ))?;
    if options.strict && blocked > 0 {
        return Err(Error::Invalid("roster blockers recorded".into()));
    }
    Ok(())
}

pub(super) fn public_blockers(
    report: &cross_check::PublicReport,
    policy: &policy::Policy,
    as_of: &str,
    blockers: &mut BTreeSet<String>,
) -> Result<()> {
    for check in &report.macro_checks {
        if !matches!(check.status, "matched" | "single_source") {
            blockers.insert(format!("{} {}", check.series, check.status));
        }
        if let Some(date) = &check.latest_date {
            let stale = if check.series == "CPIAUCSL" {
                let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
                    .map_err(|_| Error::Invalid("date format".into()))?;
                let parse = |s: &str| {
                    time::Date::parse(s, &format)
                        .map_err(|_| Error::Invalid("invalid CPI date".into()))
                };
                parse(as_of)?
                    .to_julian_day()
                    .saturating_sub(parse(date)?.to_julian_day())
                    > 90
            } else {
                !screener::calendar::price_age(date, as_of)
                    .is_ok_and(|n| n <= policy.data.oldest_price_trading_days)
            };
            if stale {
                blockers.insert(format!("{} stale", check.series));
            }
        }
    }
    if report.nasdaq_close_last.is_none() {
        blockers.insert("Nasdaq exact close unavailable".into());
    }
    if report.nasdaq_annuals.is_empty() {
        blockers.insert("Nasdaq financials unavailable".into());
    }
    for annual in &report.nasdaq_annuals {
        for (name, status) in &annual.arithmetic {
            if *status != "matched" {
                blockers.insert(format!("{} {name} {status}", annual.period_end));
            }
        }
    }
    Ok(())
}
