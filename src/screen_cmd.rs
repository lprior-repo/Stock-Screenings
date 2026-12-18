//! Bounded watchlist acquisition, source audit and reproducible screening.
mod filings;
mod review;
mod sector;
use super::{MarketProviderArg, workflow};
use clap::Args;
use screener::{
    archive::{Archive, ArtifactKind, ArtifactRef},
    decision::{self, RunResult},
    error::{Error, Result},
    market_evidence_store::MarketEvidenceStore,
    model::{self, Snapshot, SnapshotMode},
    policy::Policy,
    qualification::{self, QualificationReport},
    research::QuestionRegistry,
    sources::{self, RefreshOptions, SecTextMode, cross_check},
    store::Store,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Args)]
pub(super) struct Options {
    /// Up to 25 tickers. Uses configured FMP when available.
    #[arg(
        long,
        value_delimiter = ',',
        required_unless_present = "snapshot",
        conflicts_with = "snapshot"
    )]
    ticker: Vec<String>,
    /// Screen every security from an existing verified snapshot.
    #[arg(long,conflicts_with_all=["as_of","free_sec","policy"])]
    snapshot: Option<String>,
    /// Skip public network checks. Fixtures always require this option.
    #[arg(long, requires = "snapshot", conflicts_with = "provider")]
    offline: bool,
    /// Supplement all indexed annual filings and trailing-year 8-K submissions (including amendments).
    #[arg(long, conflicts_with = "offline")]
    full_filings: bool,
    /// Do not use FMP for acquisition.
    #[arg(long)]
    free_sec: bool,
    /// Prior US trading session. Defaults to the last session before today.
    #[arg(long)]
    as_of: Option<String>,
    #[arg(long, default_value = "policy.toml")]
    policy: PathBuf,
    #[arg(long, default_value = "questions.toml")]
    pub registry: PathBuf,
    #[arg(long, default_value = "docs/FRAMEWORK.txt")]
    pub framework: PathBuf,
    #[arg(long)]
    pub f4_context: Option<PathBuf>,
    #[arg(long)]
    pub cycle_answers: Option<PathBuf>,
    /// Optional attested reference file for operational qualification.
    #[arg(long)]
    references: Option<PathBuf>,
    /// Capture additional market evidence for each ticker.
    #[arg(long, value_enum, value_delimiter = ',', conflicts_with = "receipt")]
    provider: Vec<MarketProviderArg>,
    /// Use documented demo controls for a single ticker.
    #[arg(long, requires = "provider")]
    demo: bool,
    /// Existing market receipt IDs, one per covered security.
    #[arg(long)]
    receipt: Vec<String>,
    /// A new directory for the complete run, worksheets and audit evidence.
    #[arg(long)]
    output_dir: PathBuf,
    /// Fail after export on incomplete inputs, unresolved checks or unqualified live coverage.
    #[arg(long)]
    strict: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Audit {
    qualification: ArtifactRef,
    reports: BTreeMap<String, ArtifactRef>,
    bodies: BTreeMap<String, ArtifactRef>,
}

#[derive(Deserialize)]
struct Scope {
    ticker: String,
    snapshot: String,
    as_of: String,
    policy_sha256: String,
    blockers: BTreeSet<String>,
    public: Option<PublicScope>,
    receipt: Option<String>,
    market_receipt_checks: Option<Vec<serde_json::Value>>,
}

#[derive(Deserialize)]
struct PublicScope {
    ticker: String,
    as_of: String,
    nasdaq_close_last: Option<rust_decimal::Decimal>,
    payloads: Vec<model::PayloadRef>,
    attempts: Vec<model::FetchAttempt>,
    nasdaq_annuals: Vec<serde_json::Value>,
}

impl PublicScope {
    fn verify_figures(
        &self,
        archive: &Archive,
        bodies: &BTreeMap<String, ArtifactRef>,
    ) -> Result<()> {
        for (dataset, needed) in [
            (model::Dataset::Prices, self.nasdaq_close_last.is_some()),
            (model::Dataset::Income, !self.nasdaq_annuals.is_empty()),
        ] {
            if !needed {
                continue;
            }
            // Failed attempts can retain a partial body for audit. Only a
            // successful attempt can identify the body used for a figure.
            let mut successful = self.attempts.iter().filter(|a| {
                a.state == model::AttemptState::Success
                    && a.dataset == dataset
                    && a.subject.as_deref() == Some(self.ticker.as_str())
            });
            let mismatch = || {
                Error::Integrity(format!(
                    "missing or ambiguous Nasdaq evidence for {}",
                    self.ticker
                ))
            };
            let attempt = successful.next().ok_or_else(mismatch)?;
            if successful.next().is_some() {
                return Err(mismatch());
            }
            let mut candidates = self.payloads.iter().filter(|p| {
                p.dataset == attempt.dataset
                    && p.source == attempt.source
                    && p.subject == attempt.subject
                    && attempt.payload_hash.as_ref() == Some(&p.hash)
            });
            let reference = candidates.next().ok_or_else(mismatch)?;
            if candidates.next().is_some() {
                return Err(mismatch());
            }
            let bytes = archive.read(bodies.get(&reference.hash).ok_or_else(mismatch)?)?;
            cross_check::verify_nasdaq(
                &model::RawPayload {
                    reference: reference.clone(),
                    bytes,
                },
                &self.ticker,
                &self.as_of,
                self.nasdaq_close_last,
                &self.nasdaq_annuals,
            )?;
        }
        Ok(())
    }
}

impl Scope {
    fn verify_receipt(&self, store: &Store, snapshot: &Snapshot) -> Result<()> {
        let mismatch = || Error::Integrity(format!("market evidence mismatch for {}", self.ticker));
        let (id, rows) = match (&self.receipt, &self.market_receipt_checks) {
            (None, None) => return Ok(()),
            (Some(id), Some(rows)) => (id, rows),
            _ => return Err(mismatch()),
        };
        let receipt = store
            .market_evidence()
            .and_then(|s| s.replay(id))
            .map_err(|e| {
                Error::Integrity(format!(
                    "market receipt for {} unavailable: {e}",
                    self.ticker
                ))
            })?;
        if receipt.capture.symbol != self.ticker || receipt.capture.as_of != self.as_of {
            return Err(mismatch());
        }
        let mut blockers = BTreeSet::new();
        let quote = self
            .public
            .as_ref()
            .map(|p| (p.ticker.as_str(), p.as_of.as_str(), p.nasdaq_close_last));
        let computed =
            cross_check::receipt_checks_with_quote(&receipt, Some(snapshot), quote, &mut blockers)?;
        if &computed != rows || !blockers.is_subset(&self.blockers) {
            return Err(mismatch());
        }
        Ok(())
    }
}

type Ledger = BTreeMap<String, BTreeSet<String>>;
impl Audit {
    pub(super) fn require_public(&self, archive: &Archive, ticker: &str) -> Result<()> {
        let missing = || {
            Error::Invalid(
                "live watchlist acceptance requires a screen with public comparisons".into(),
            )
        };
        let reference = self.reports.get(ticker).ok_or_else(missing)?;
        let scope: Scope = serde_json::from_slice(&archive.read(reference)?)?;
        if scope
            .public
            .is_none_or(|p| p.nasdaq_close_last.is_none() || p.nasdaq_annuals.is_empty())
        {
            return Err(missing());
        }
        Ok(())
    }

    /// Reopen every pinned artifact on replay. The operator's exported copies
    /// are never consulted when deciding whether a security can proceed.
    pub(super) fn verify(
        &self,
        archive: &Archive,
        store: &Store,
        snapshot: &Snapshot,
        run: &RunResult,
        registry_hash: &str,
    ) -> Result<Ledger> {
        let q: QualificationReport = serde_json::from_slice(&archive.read(&self.qualification)?)?;
        if q.snapshot_id != run.snapshot_id
            || q.policy_hash != run.policy_hash
            || q.registry_hash != registry_hash
        {
            return Err(Error::Integrity("qualification input mismatch".into()));
        }
        for (hash, body) in &self.bodies {
            if hash != &body.hash {
                return Err(Error::Integrity("public payload hash mismatch".into()));
            }
            archive.read(body)?;
        }
        let mut referenced = BTreeSet::new();
        let mut ledger = Ledger::new();
        for (ticker, reference) in &self.reports {
            let check: Scope = serde_json::from_slice(&archive.read(reference)?)?;
            if &check.ticker != ticker
                || check.snapshot != run.snapshot_id
                || check.as_of != run.as_of
                || check.policy_sha256 != run.policy_hash
            {
                return Err(Error::Integrity("audit input mismatch".into()));
            }
            if let Some(public) = &check.public {
                if &public.ticker != ticker || public.as_of != run.as_of {
                    return Err(Error::Integrity("public evidence scope mismatch".into()));
                }
                public.verify_figures(archive, &self.bodies)?;
                for payload in &public.payloads {
                    if self.bodies.get(&payload.hash).map(|b| b.bytes) != Some(payload.bytes) {
                        return Err(Error::Integrity(format!(
                            "public evidence missing for {ticker}"
                        )));
                    }
                    referenced.insert(payload.hash.clone());
                }
            }
            check.verify_receipt(store, snapshot)?;
            ledger.insert(ticker.clone(), check.blockers);
        }
        if referenced.len() != self.bodies.len() {
            return Err(Error::Integrity("unreferenced public payload".into()));
        }
        Ok(ledger)
    }
}

fn save(dir: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    super::write_atomic(&dir.join(name), &serde_json::to_vec_pretty(value)?)
}

fn store_bodies(
    archive: &mut Archive,
    audit: &mut Audit,
    dir: &Path,
    bodies: Vec<model::RawPayload>,
) -> Result<()> {
    for body in bodies {
        let hash = body.reference.hash;
        if let std::collections::btree_map::Entry::Vacant(entry) = audit.bodies.entry(hash.clone())
        {
            let receipt = archive.put(
                ArtifactKind::Note,
                &format!("public/{hash}"),
                None,
                &body.bytes,
            )?;
            if receipt.hash != hash {
                return Err(Error::Integrity("mismatched public source hash".into()));
            }
            super::write_atomic(&dir.join(&hash), &body.bytes)?;
            entry.insert(receipt);
        }
    }
    Ok(())
}

fn market(
    root: &Path,
    snapshot: &Snapshot,
    options: &Options,
    policy: &Policy,
) -> Result<BTreeMap<String, String>> {
    let mut ids = BTreeMap::new();
    if !options.provider.is_empty() {
        let providers = super::selected_market_providers(&options.provider)?;
        let mut store = MarketEvidenceStore::open(root)?;
        let from = snapshot
            .issuers
            .iter()
            .flat_map(|i| {
                i.annuals
                    .iter()
                    .map(|a| &a.period_end)
                    .chain(i.sec_annuals.iter().map(|a| &a.period_end))
            })
            .min()
            .unwrap_or(&snapshot.as_of);
        for security in &snapshot.securities {
            let captured_at = super::acquisition_time(None)?;
            let capture = sources::acquire_market_evidence(
                policy,
                &providers,
                &security.ticker,
                from,
                &snapshot.as_of,
                &captured_at,
                options.demo,
                &mut store,
            )?;
            let id = store.archive_capture(&capture.into_stored_capture(&captured_at)?)?;
            ids.insert(security.ticker.clone(), id);
        }
    }
    if !options.receipt.is_empty() {
        let store = MarketEvidenceStore::open_read_only(root)?;
        for id in &options.receipt {
            let receipt = store.replay(id)?;
            let ticker = receipt.capture.symbol;
            if receipt.capture.as_of != snapshot.as_of
                || !snapshot.securities.iter().any(|s| s.ticker == ticker)
                || ids.insert(ticker, id.clone()).is_some()
            {
                return Err(Error::Invalid(
                    "duplicate or out-of-scope market receipt".into(),
                ));
            }
        }
    }
    Ok(ids)
}

fn check_sources(
    root: &Path,
    store: &Store,
    snapshot: &Snapshot,
    q: &QualificationReport,
    options: &Options,
    policy: &Policy,
) -> Result<(Audit, Ledger, review::Reviews)> {
    let dir = options.output_dir.join("checks");
    fs::create_dir(&dir)?;
    let mut archive = Archive::open(root)?;
    let id = &q.snapshot_id;
    let q_bytes = serde_json::to_vec_pretty(q)?;
    super::write_atomic(&options.output_dir.join("qualification.json"), &q_bytes)?;
    let qualification = archive.put(
        ArtifactKind::Note,
        &format!("qualification/{id}"),
        Some(id),
        &q_bytes,
    )?;
    let mut audit = Audit {
        qualification,
        reports: BTreeMap::new(),
        bodies: BTreeMap::new(),
    };
    let filings = filings::review(
        store,
        snapshot,
        &options.output_dir.join("filings"),
        options.full_filings,
    )?;
    let receipts = market(root, snapshot, options, policy)?;
    let mut batch = if options.offline {
        None
    } else {
        let (batch, raw) = cross_check::PublicBatch::start(policy, &snapshot.as_of)?;
        store_bodies(&mut archive, &mut audit, &dir, raw)?;
        Some(batch)
    };
    let index = cross_check::ArchiveIndex::new(snapshot);
    let issuers: BTreeMap<_, _> = snapshot.issuers.iter().map(|i| (&i.id, i)).collect();
    let mut ledger = Ledger::new();
    let mut reviews = review::Reviews::new();
    for security in &snapshot.securities {
        let ticker = &security.ticker;
        let filing_review = filings
            .get(&security.issuer_id)
            .ok_or_else(|| Error::Integrity("issuer review missing".into()))?;
        let mut blockers = filing_review.blockers.clone();
        let issuer = issuers
            .get(&security.issuer_id)
            .ok_or_else(|| Error::Integrity("issuer missing".into()))?;
        let sector = sector::review(issuer, policy, &mut blockers);
        let public = if let Some(batch) = &mut batch {
            let (report, raw) = batch.check(ticker)?;
            store_bodies(&mut archive, &mut audit, &dir, raw)?;
            super::cross_check_cmd::public_blockers(
                &report,
                policy,
                &snapshot.as_of,
                &mut blockers,
            )?;
            Some(report)
        } else {
            if snapshot.mode == SnapshotMode::Live && snapshot.universe.source == "local:watchlist"
            {
                blockers.insert("public watchlist comparisons skipped".into());
            }
            None
        };
        let comparison =
            cross_check::archived_checks(store, &index, ticker, public.as_ref(), &mut blockers)?;
        let market = if let Some(receipt) = receipts.get(ticker) {
            let verified = MarketEvidenceStore::open_read_only(root)?.replay(receipt)?;
            Some(cross_check::receipt_checks(
                &verified,
                Some(snapshot),
                public.as_ref(),
                &mut blockers,
            )?)
        } else {
            None
        };
        if !q.registry_authoritative {
            blockers.insert("framework differs from shipped registry".into());
        }
        for outcome in q
            .outcomes
            .iter()
            .filter(|o| o.ticker == *ticker && !o.passed)
        {
            blockers.insert(format!(
                "{} filters {:?} filing extraction incomplete",
                outcome.stage, outcome.filters
            ));
        }
        if q.reference_entries
            .iter()
            .any(|r| r.ticker == *ticker && !r.passed)
        {
            blockers.insert("hand reference reconciliation failed".into());
        }
        let report = json!({"ticker":ticker,"snapshot":id,"as_of":snapshot.as_of,"policy_sha256":snapshot.policy_hash,
            "sector":sector,"filings":filing_review,"public":public,"snapshot_checks":comparison,"receipt":receipts.get(ticker),"market_receipt_checks":market,"blockers":blockers});
        let bytes = serde_json::to_vec_pretty(&report)?;
        let reference = archive.put(
            ArtifactKind::Note,
            &format!("checks/{id}/{ticker}"),
            Some(id),
            &bytes,
        )?;
        super::write_atomic(&dir.join(format!("{}.json", reference.hash)), &bytes)?;
        let years = if snapshot.financial_basis.is_some() {
            issuer.sec_annuals.len()
        } else {
            issuer.annuals.len()
        };
        reviews.insert(
            ticker.clone(),
            review::summarize(
                &bytes,
                &reference.hash,
                years,
                policy.data.minimum_annual_years,
            )?,
        );
        audit.reports.insert(ticker.clone(), reference);
        ledger.insert(ticker.clone(), blockers);
    }
    save(&options.output_dir, "audit.json", &audit)?;
    Ok((audit, ledger, reviews))
}

pub(super) fn run(root: &Path, options: Options) -> Result<()> {
    if options.offline && options.snapshot.is_none() {
        return Err(Error::Invalid(
            "--offline requires an existing snapshot".into(),
        ));
    }
    if options.output_dir.try_exists()? {
        return Err(Error::Invalid("choose a new output directory".into()));
    }
    let registry = QuestionRegistry::from_toml_with_framework(
        &workflow::text_file(&options.registry, 1024 * 1024)?,
        &workflow::text_file(&options.framework, 1024 * 1024)?,
    )?;
    if options.free_sec
        && options
            .provider
            .iter()
            .any(|p| matches!(p, MarketProviderArg::Fmp))
    {
        return Err(Error::Invalid("FMP conflicts with --free-sec".into()));
    }
    if !options.provider.is_empty() {
        super::selected_market_providers(&options.provider)?;
    }
    let id = if let Some(id) = &options.snapshot {
        id.clone()
    } else {
        if options.ticker.is_empty() || (options.demo && options.ticker.len() != 1) {
            return Err(Error::Invalid("invalid watchlist size".into()));
        }
        let today = super::current_eastern_date()?;
        let as_of = match &options.as_of {
            Some(date) => date.clone(),
            None => screener::calendar::last_session_before(&today)?,
        };
        screener::calendar::price_age(&as_of, &as_of)?;
        if as_of >= today {
            return Err(Error::Invalid("screen a prior completed session".into()));
        }
        let acquired = super::refresh(
            root,
            &options.policy,
            &RefreshOptions {
                as_of,
                captured_at: super::acquisition_time(None)?,
                fixture: None,
                etf_holdings: None,
                sec_text: SecTextMode::Fetch,
            },
            &[],
            None,
            options.free_sec,
            &options.ticker,
        )?;
        let parent = Store::open_read_only(root)?.verify_manifest(&acquired)?;
        if parent.financial_basis.is_none()
            && parent.attempts.iter().any(|a| {
                a.dataset == model::Dataset::SecCompanyFacts
                    && a.state == model::AttemptState::Success
            })
        {
            super::derive_sec_snapshot(root, &acquired, &super::acquisition_time(None)?)?
        } else {
            acquired
        }
    };
    let id = if options.full_filings {
        super::supplement_filings(root, &id, sources::capture_watchlist_filings)?
    } else {
        id
    };
    let store = Store::open_read_only(root)?;
    let snapshot = store.verify(&id)?;
    if !options.offline {
        if snapshot.mode == SnapshotMode::Fixture
            || snapshot.securities.len() > sources::MAX_SCREEN_TICKERS
        {
            return Err(Error::Invalid(
                "fixtures and snapshots over 25 securities require --offline".into(),
            ));
        }
        screener::calendar::price_age(&snapshot.as_of, &snapshot.as_of)?;
        if snapshot.as_of >= super::current_eastern_date()?
            || (options.demo && snapshot.securities.len() != 1)
        {
            return Err(Error::Invalid(
                "use a prior session and restrict demo to a single ticker".into(),
            ));
        }
    }
    if snapshot.securities.is_empty() {
        return Err(Error::Invalid("empty snapshot".into()));
    }
    let policy: Policy = toml::from_str(
        &String::from_utf8(store.payload_bytes(&snapshot.policy_hash)?)
            .map_err(|_| Error::Integrity("invalid policy encoding".into()))?,
    )?;
    let q = qualification::qualify(&store, &snapshot, &registry, options.references.as_deref())?;
    if q.snapshot_id != id {
        return Err(Error::Integrity("qualification snapshot mismatch".into()));
    }
    if let Some(parent) = options.output_dir.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(&options.output_dir)?;
    let (audit, ledger, reviews) = check_sources(root, &store, &snapshot, &q, &options, &policy)?;
    let run = workflow::screen(root, &store, &snapshot, &id, &options, audit)?;
    export(&options, &snapshot, &run, &ledger, &registry, &q, &reviews)
}

fn export(
    options: &Options,
    snapshot: &Snapshot,
    run: &workflow::ScreenRun,
    ledger: &Ledger,
    registry: &QuestionRegistry,
    q: &QualificationReport,
    reviews: &review::Reviews,
) -> Result<()> {
    let dir = &options.output_dir;
    super::write_atomic(&dir.join("run.json"), &decision::export_json(&run.result)?)?;
    super::write_atomic(&dir.join("run.csv"), &decision::export_csv(&run.result)?)?;
    save(dir, "valuation.json", &run.valuation)?;
    let blocked = ledger.values().filter(|r| !r.is_empty()).count();
    let strict_ok = q.live_filing_qualification_passed
        && blocked == 0
        && run.result.coverage.complete_data == snapshot.securities.len();
    save(
        dir,
        "acquisition.json",
        &json!({"attempts":snapshot.attempts,"gaps":snapshot.gaps,"macro_series":snapshot.macro_series,"universe":snapshot.universe}),
    )?;
    let worksheets = research(dir, run, registry, q)?;
    let mut md = format!(
        "# Seven-filter review · {} · {:?}\n\nSnapshot `{}`  \nReplay-verified run `{}`\n\n",
        snapshot.as_of, snapshot.mode, q.snapshot_id, run.id
    );
    md.push_str(&format!("{} of {} securities have unresolved source checks. {} of {} extraction groups passed. Live filing qualification {}.\n\n",blocked,snapshot.securities.len(),q.extraction_passed,q.extraction_attempts,if q.live_filing_qualification_passed {"passed"}else{"incomplete"}));
    md.push_str("| Security | Decision | Exact USD close | Feed years | SEC years | Filter 4 | Open checks |\n|---|---|---:|---:|---:|---|---:|\n");
    let mut summaries = Vec::new();
    for c in &run.result.companies {
        let ticker = &c.ticker;
        let issuer = snapshot
            .issuers
            .iter()
            .find(|i| i.id == c.issuer_id)
            .ok_or_else(|| Error::Integrity("issuer missing".into()))?;
        let findings = reviews
            .get(ticker)
            .ok_or_else(|| Error::Integrity("review missing".into()))?;
        let hash = &findings.hash;
        let count = ledger.get(ticker).map_or(0, BTreeSet::len);
        let f4 = run
            .valuation
            .securities
            .iter()
            .find(|r| r.ticker == *ticker)
            .ok_or_else(|| Error::Integrity("valuation missing".into()))?;
        let price = snapshot
            .securities
            .iter()
            .find(|s| {
                s.ticker == *ticker
                    && s.price_date.as_ref() == Some(&snapshot.as_of)
                    && s.price_unit() == Some("USD_per_share")
            })
            .and_then(|s| s.price.amount());
        md.push_str(&format!(
            "| [{ticker}](checks/{hash}.json) | {} | {} | {} | {} | {} | {} |\n",
            decision::status_name(&c.status),
            price.map_or_else(|| "—".to_owned(), |v| v.to_string()),
            issuer.annuals.len(),
            issuer.sec_annuals.len(),
            f4.status.label(),
            count
        ));
        summaries.push(json!({"ticker":ticker,"status":c.status,"feed_years":issuer.annuals.len(),"sec_years":issuer.sec_annuals.len(),
            "sector":f4.sector_group,"valuation":f4.status,"exact_usd_close":price,"audit_sha256":hash,"review":findings}));
    }
    review::render(&mut md, reviews);
    if !q.limitations.is_empty() {
        md.push_str("\n### Qualification limits\n\n");
        for reason in &q.limitations {
            md.push_str(&format!("- {reason}\n"));
        }
    }
    md.push_str("\nReview the [source attempts](acquisition.json), [filing index](filings/index.json), [valuation and review questions](valuation.json) and [seven-filter worksheet](research.json). The worksheet separates submitted answers from unanswered questions. Estimates use the latest captured revisions.\n");
    if snapshot
        .gaps
        .iter()
        .any(|g| g.code == "missing_credential" && g.detail.contains("SEC_USER_AGENT"))
    {
        md.push_str("\nEDGAR requests were skipped. Configure `SEC_USER_AGENT` with a real name or organization and contact email, then capture a new watchlist.\n");
    }
    if snapshot
        .gaps
        .iter()
        .any(|g| g.code == "entitlement_or_auth")
    {
        md.push_str("\nA provider declined at least one request. A shorter series may be available. Check the year counts and individual attempts.\n");
    }
    if !snapshot.universe.membership_complete {
        md.push_str("\nIndex membership is unverified. Avoid interpreting watchlist statistics as market-wide rankings.\n");
    }
    super::write_atomic(&dir.join("report.md"), md.as_bytes())?;
    save(
        dir,
        "summary.json",
        &json!({"run":run.id,"snapshot":q.snapshot_id,"as_of":snapshot.as_of,"mode":snapshot.mode,
        "parent":snapshot.derived_from_snapshot,"offline":options.offline,"full_filings":options.full_filings,"qualification_limits":q.limitations,"blocked":blocked,"strict_ok":strict_ok,
        "live_filing_qualification_passed":q.live_filing_qualification_passed,"checks":ledger,"securities":summaries,"required_questions":worksheets}),
    )?;
    super::emit(&format!(
        "Verified offline replay {}\n{} securities with unresolved checks. Report in {}\n",
        run.id,
        blocked,
        dir.join("report.md").display()
    ))?;
    if options.strict && !strict_ok {
        return Err(Error::Invalid("screen incomplete, see summary.json".into()));
    }
    Ok(())
}

fn research(
    dir: &Path,
    run: &workflow::ScreenRun,
    registry: &QuestionRegistry,
    q: &QualificationReport,
) -> Result<usize> {
    let required = registry
        .questions
        .iter()
        .filter(|q| q.answer_required)
        .collect::<Vec<_>>();
    let mut worksheets = BTreeMap::new();
    for c in &run.result.companies {
        let mut rows = BTreeMap::new();
        for filter in 1..=7_u8 {
            let mut open = Vec::new();
            let mut answered = BTreeMap::new();
            for question in required.iter().filter(|q| q.filter == filter) {
                let id = &question.id;
                let text = if question.run_level {
                    run.cycle.get(id)
                } else if question.owner {
                    run.owners.get(&(c.issuer_id.clone(), id.clone()))
                } else {
                    None
                };
                let answers: Vec<_> = c
                    .evidence
                    .iter()
                    .flat_map(|e| &e.answers)
                    .filter(|a| a.question_id == *id)
                    .collect();
                if let Some(value) = text {
                    answered.insert(id, json!(value));
                } else if !question.owner && !answers.is_empty() {
                    answered.insert(id, json!(answers));
                } else {
                    open.push(id);
                }
            }
            let groups=q.outcomes.iter().filter(|o|o.ticker==c.ticker && o.filters.contains(&filter)).map(|o|
                json!({"stage":o.stage,"passed":o.passed,"gaps":o.gaps,"sources":o.extracted_sources})).collect::<Vec<_>>();
            rows.insert(
                filter,
                json!({"unanswered":open,"recorded":answered,"extraction":groups,
                "growth_conditional":filter==6}),
            );
        }
        worksheets.insert(&c.ticker, rows);
    }
    save(
        dir,
        "research.json",
        &json!({"questions":registry.questions,"securities":worksheets,"registry":q.registry_hash}),
    )?;
    Ok(required.len())
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    use model::{AttemptState, Dataset, FetchAttempt, RawPayload};

    #[test]
    fn replay_accepts_only_the_body_bound_to_the_successful_nasdaq_attempt() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut archive = Archive::open(temp.path())?;
        let source = "api.nasdaq.com/api/quote/ABC/historical";
        let body = |bytes| {
            RawPayload::new(
                source,
                Dataset::Prices,
                Some("ABC".into()),
                "2026-01-06T00:00:00Z",
                bytes,
            )
        };
        let prefix = body(b"{".to_vec())?;
        let response = body(serde_json::to_vec(&json!({"status":{"rCode":200},"data":{
            "symbol":"ABC","totalRecords":1,"tradesTable":{"headers":{"close":"Close/Last"},
            "rows":[{"date":"01/05/2026","close":"$12.303"}]}
        }}))?)?;
        let mut bodies = BTreeMap::new();
        for payload in [&prefix, &response] {
            let hash = &payload.reference.hash;
            bodies.insert(
                hash.clone(),
                archive.put(ArtifactKind::Note, hash, None, &payload.bytes)?,
            );
        }
        let attempt = |payload: &RawPayload, state| FetchAttempt {
            source: source.into(),
            dataset: Dataset::Prices,
            subject: Some("ABC".into()),
            state,
            payload_hash: Some(payload.reference.hash.clone()),
            detail: String::new(),
        };
        let failed = attempt(&prefix, AttemptState::Failed);
        let succeeded = attempt(&response, AttemptState::Success);
        let mut public: PublicScope = serde_json::from_value(json!({
            "ticker":"ABC","as_of":"2026-01-05","nasdaq_close_last":"12.303",
            "nasdaq_annuals":[],"payloads":[prefix.reference,response.reference],
            "attempts":[failed,succeeded]
        }))?;
        public.verify_figures(&archive, &bodies)?;
        let mut wrong_source = succeeded.clone();
        wrong_source.source.push('x');
        let mut wrong_issuer = succeeded.clone();
        wrong_issuer.subject = Some("OTHER".into());
        for attempts in [
            vec![failed],
            vec![wrong_source],
            vec![wrong_issuer],
            vec![attempt(&prefix, AttemptState::Success), succeeded],
        ] {
            public.attempts = attempts;
            if public.verify_figures(&archive, &bodies).is_ok() {
                return Err(Error::Invalid(
                    "unbound or ambiguous Nasdaq receipt accepted".into(),
                ));
            }
        }
        Ok(())
    }
}
