use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use screener::{
    model::{Observation, SnapshotMode},
    store::Store,
};
use tempfile::TempDir;

fn project() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn command(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_screener"))
        .current_dir(project())
        .arg("--store")
        .arg(root)
        .args(args)
        .env_remove("FMP_API_KEY")
        .env_remove("FRED_API_KEY")
        .env_remove("SEC_USER_AGENT")
        .env("HTTP_PROXY", "http://127.0.0.1:9")
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("ALL_PROXY", "http://127.0.0.1:9")
        .output()
        .expect("execute screener")
}

fn seed(root: &Path) -> String {
    let output = command(
        root,
        &[
            "refresh",
            "--fixture",
            "fixtures/synthetic",
            "--as-of",
            "2026-12-03",
            "--captured-at",
            "2026-12-03T00:00:00Z",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 output");
    assert!(stdout.lines().count() <= 60, "summary exceeds contract");
    assert!(stdout.contains("SYNTHETIC FIXTURE"));
    stdout
        .lines()
        .next()
        .expect("snapshot receipt")
        .strip_prefix("Snapshot ")
        .expect("snapshot prefix")
        .to_owned()
}

#[test]
fn fixture_to_published_snapshot_to_byte_identical_offline_replay() {
    let temp = TempDir::new().expect("temp");
    let root = temp.path().join("store");
    let id = seed(&root);
    assert_eq!(
        seed(&root),
        id,
        "same exact refresh inputs must be idempotent"
    );
    let a = temp.path().join("a.json");
    let b = temp.path().join("b.json");
    for path in [&a, &b] {
        let output = command(
            &root,
            &[
                "replay",
                "--snapshot",
                &id,
                "--output",
                path.to_str().expect("path"),
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let bytes = fs::read(a).expect("replay A");
    assert_eq!(bytes, fs::read(b).expect("replay B"));
    assert_eq!(screener::model::sha256(&bytes), id);
    assert_eq!(
        Store::open_read_only(&root)
            .expect("store")
            .list(20)
            .expect("list"),
        vec![id]
    );
}

#[test]
fn frozen_run_replay_does_not_depend_on_project_working_directory() {
    let temp = TempDir::new().expect("temp");
    let root = temp.path().join("store");
    let snapshot = seed(&root);
    let run_output = command(&root, &["run", "--snapshot", &snapshot]);
    assert!(
        run_output.status.success(),
        "{}",
        String::from_utf8_lossy(&run_output.stderr)
    );
    let run_text = String::from_utf8(run_output.stdout).expect("run output UTF-8");
    let run_id = run_text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("Run "))
        .expect("run receipt");
    let replay_path = temp.path().join("run-replay.json");
    let replay = Command::new(env!("CARGO_BIN_EXE_screener"))
        .current_dir(temp.path())
        .arg("--store")
        .arg(&root)
        .arg("replay")
        .arg("--run")
        .arg(run_id)
        .arg("--output")
        .arg(&replay_path)
        .env_remove("FMP_API_KEY")
        .env_remove("FRED_API_KEY")
        .env_remove("SEC_USER_AGENT")
        .env("HTTP_PROXY", "http://127.0.0.1:9")
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("ALL_PROXY", "http://127.0.0.1:9")
        .output()
        .expect("execute replay outside project directory");
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    assert!(replay_path.exists());
    let replay_bytes = fs::read(&replay_path);
    assert!(replay_bytes.is_ok(), "replayed run file must be readable");
    if let Ok(replay_bytes) = replay_bytes {
        assert!(
            !replay_bytes.is_empty(),
            "replayed run output must be non-empty"
        );
        let parsed: Result<serde_json::Value, _> = serde_json::from_slice(&replay_bytes);
        assert!(parsed.is_ok(), "replayed run output must be valid JSON");
        if let Ok(parsed) = parsed {
            assert_eq!(
                parsed
                    .get("snapshot_id")
                    .and_then(serde_json::Value::as_str),
                Some(snapshot.as_str())
            );
            assert!(
                parsed
                    .get("companies")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|companies| !companies.is_empty())
            );
        }
        let replay_stdout = String::from_utf8(replay.stdout);
        assert!(replay_stdout.is_ok(), "replay stdout must be UTF-8");
        if let Ok(replay_stdout) = replay_stdout {
            assert!(replay_stdout.contains(&format!("Verified offline replay {run_id}")));
            assert!(replay_stdout.contains(&format!(
                "Result SHA-256: {}",
                screener::model::sha256(&replay_bytes)
            )));
        }
    }
}

#[test]
fn dual_class_zero_missing_and_full_explanation_remain_distinct() {
    let temp = TempDir::new().expect("temp");
    let root = temp.path().join("store");
    let id = seed(&root);
    let snapshot = Store::open_read_only(&root)
        .expect("store")
        .verify(&id)
        .expect("verified");
    assert_eq!(snapshot.mode, SnapshotMode::Fixture);
    assert_eq!(snapshot.securities.len(), 4);
    assert_eq!(snapshot.issuers.len(), 3);
    let class_a = snapshot
        .securities
        .iter()
        .find(|s| s.ticker == "SYN.A")
        .expect("class A");
    let class_b = snapshot
        .securities
        .iter()
        .find(|s| s.ticker == "SYN.B")
        .expect("class B");
    assert_eq!(class_a.issuer_id, class_b.issuer_id);
    assert_ne!(class_a.price.amount(), class_b.price.amount());
    assert!(snapshot.issuers.iter().flat_map(|issuer| &issuer.annuals).flat_map(|annual| annual.fields.values())
        .any(|observation| matches!(observation, Observation::Value { amount, .. } if amount.is_zero())));
    assert!(
        snapshot
            .issuers
            .iter()
            .flat_map(|issuer| &issuer.annuals)
            .flat_map(|annual| annual.fields.values())
            .any(|observation| matches!(observation, Observation::Missing { .. }))
    );
    let output = command(&root, &["explain", "--snapshot", &id, "--ticker", "SHORT"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(stdout.lines().count() <= 80);
    assert!(stdout.contains("No value, price trigger, investment status"));
}

#[test]
fn invalid_inputs_never_create_a_store_or_overwrite_an_export() {
    let temp = TempDir::new().expect("temp");
    let nonexistent = temp.path().join("missing");
    let output = command(&nonexistent, &["coverage", "--snapshot", "../escape"]);
    assert!(!output.status.success());
    assert!(!nonexistent.exists(), "read-only command created a store");
    let root = temp.path().join("valid");
    let id = seed(&root);
    let output_path = temp.path().join("protected.json");
    fs::write(&output_path, "keep existing bytes").expect("write existing");
    let output = command(
        &root,
        &[
            "export",
            "--snapshot",
            &id,
            "--output",
            output_path.to_str().expect("path"),
        ],
    );
    assert!(!output.status.success());
    assert_eq!(
        fs::read_to_string(output_path).expect("read"),
        "keep existing bytes"
    );
}

#[test]
fn tampered_payload_is_rejected_by_verify_and_replay() {
    let temp = TempDir::new().expect("temp");
    let root = temp.path().join("store");
    let id = seed(&root);
    let snapshot = Store::open_read_only(&root)
        .expect("store")
        .verify(&id)
        .expect("verified");
    let payload = snapshot.payloads.first().expect("raw reference");
    let object_path = root.join("payloads").join(&payload.hash);
    fs::remove_file(&object_path).expect("replace test payload");
    fs::write(object_path, b"tampered").expect("corrupt payload");

    let replay_out = temp.path().join("tampered-replay.json");
    let replay_arg = replay_out.to_str();
    assert!(replay_arg.is_some(), "temp replay path must be UTF-8");
    if let Some(replay_arg) = replay_arg {
        let replay_output = command(
            &root,
            &["replay", "--snapshot", &id, "--output", replay_arg],
        );
        assert!(!replay_output.status.success());
        assert!(String::from_utf8_lossy(&replay_output.stderr).contains("integrity"));
        assert!(
            !replay_out.exists(),
            "tampered replay must not write an output file"
        );
    }

    let verify_output = command(&root, &["verify", "--snapshot", &id]);
    assert!(!verify_output.status.success());
    assert!(String::from_utf8_lossy(&verify_output.stderr).contains("integrity"));
}

#[test]
fn coverage_and_explain_read_the_manifest_without_rehashing_payloads() {
    let temp = TempDir::new().expect("temp");
    let root = temp.path().join("store");
    let id = seed(&root);
    let snapshot = Store::open_read_only(&root)
        .expect("store")
        .verify(&id)
        .expect("verified");
    let payload = snapshot.payloads.first().expect("raw reference");
    let object_path = root.join("payloads").join(&payload.hash);
    fs::remove_file(&object_path).expect("replace test payload");
    fs::write(object_path, b"tampered").expect("corrupt payload");
    let ticker = snapshot
        .securities
        .first()
        .map(|security| security.ticker.as_str())
        .expect("seeded security");
    let coverage = command(&root, &["coverage", "--snapshot", &id]);
    assert!(coverage.status.success());
    let explain = command(&root, &["explain", "--snapshot", &id, "--ticker", ticker]);
    assert!(explain.status.success());
}

#[test]
fn unconfigured_live_refresh_archives_failure_without_empty_snapshot() {
    let temp = TempDir::new().expect("temp");
    let root = temp.path().join("store");
    let output = command(
        &root,
        &[
            "refresh",
            "--as-of",
            "2026-12-03",
            "--captured-at",
            "2026-12-03T00:00:00Z",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no snapshot published"), "{stderr}");
    assert!(
        Store::open_read_only(&root)
            .expect("store")
            .list(20)
            .expect("list")
            .is_empty()
    );
    assert!(
        fs::read_dir(root.join("failures"))
            .expect("failure archive")
            .next()
            .is_some()
    );
}

#[test]
fn cross_check_writes_offline_evidence_before_strict_failure()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = TempDir::new()?;
    let root = temp.path().join("store");
    let id = seed(&root);
    let out = temp.path().join("audit");
    let args = [
        "cross-check",
        "--ticker",
        "FULL",
        "--snapshot",
        &id,
        "--output-dir",
        out.to_str().ok_or("path")?,
    ];
    assert!(!command(&root, &args).status.success());
    assert!(!out.exists());
    let mut strict = args.to_vec();
    strict.extend(["--offline", "--strict"]);
    let result = command(&root, &strict);
    assert!(!result.status.success());
    let bytes = fs::read(out.join("report.json"))?;
    let report: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        report.get("snapshot").and_then(|v| v.as_str()),
        Some(id.as_str())
    );
    assert!(report.get("public").is_some_and(|v| v.is_null()));
    assert_eq!(
        report
            .pointer("/snapshot_checks/annuals/0/fields/revenue/status")
            .and_then(|v| v.as_str()),
        Some("matched")
    );
    assert_eq!(
        report
            .pointer("/snapshot_checks/annuals/1/fields/revenue/status")
            .and_then(|v| v.as_str()),
        Some("unavailable")
    );
    assert!(
        report
            .get("blockers")
            .and_then(|v| v.as_array())
            .is_some_and(|v| !v.is_empty())
    );
    assert!(!command(&root, &strict).status.success());
    assert_eq!(fs::read(out.join("report.json"))?, bytes);
    Ok(())
}

#[test]
fn roster_cross_check_covers_every_class_and_hashes_every_report()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = TempDir::new()?;
    let root = temp.path().join("store");
    let id = seed(&root);
    let out = temp.path().join("roster");
    let args = [
        "cross-check",
        "--all",
        "--snapshot",
        &id,
        "--output-dir",
        out.to_str().ok_or("path")?,
    ];
    assert!(!command(&root, &args).status.success());
    assert!(!out.exists());
    let mut offline = args.to_vec();
    offline.push("--offline");
    let result = command(&root, &offline);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(out.join("report.json"))?)?;
    let members = manifest
        .get("members")
        .and_then(|v| v.as_array())
        .ok_or("members")?;
    assert_eq!(members.len(), 4);
    let mut tickers = std::collections::BTreeSet::new();
    for m in members {
        let bytes = fs::read(out.join(m.get("file").and_then(|v| v.as_str()).ok_or("file")?))?;
        assert_eq!(
            m.get("sha256").and_then(|v| v.as_str()),
            Some(screener::model::sha256(&bytes).as_str())
        );
        let report: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(m.get("ticker"), report.get("ticker"));
        tickers.insert(m.get("ticker").and_then(|v| v.as_str()).ok_or("ticker")?);
    }
    assert_eq!(
        tickers,
        std::collections::BTreeSet::from(["FULL", "SHORT", "SYN.A", "SYN.B"])
    );
    Ok(())
}

#[test]
fn screen_gates_all_securities_and_replays_only_archived_evidence()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDir::new()?;
    let root = tmp.path().join("store");
    let snapshot = seed(&root);
    let out = tmp.path().join("screen");
    let args = [
        "screen",
        "--snapshot",
        &snapshot,
        "--output-dir",
        out.to_str().ok_or("path")?,
    ];
    assert!(!command(&root, &args).status.success());
    assert!(!out.exists());
    let mut strict = args.to_vec();
    strict.extend(["--strict", "--offline"]);
    let screened = command(&root, &strict);
    assert!(!screened.status.success());
    assert!(
        String::from_utf8_lossy(&screened.stderr).contains("screen incomplete"),
        "{}",
        String::from_utf8_lossy(&screened.stderr)
    );
    let read = |file: &str| -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&fs::read(out.join(file))?)?)
    };
    let summary = read("summary.json")?;
    let run = summary
        .get("run")
        .and_then(|s| s.as_str())
        .ok_or("run id")?;
    let result: screener::decision::RunResult =
        serde_json::from_slice(&fs::read(out.join("run.json"))?)?;
    assert_eq!(result.companies.len(), 4);
    assert_eq!(result.members_at_or_below_trigger, 0);
    assert_eq!(result.coverage.complete_data, 0);
    assert!(
        result
            .companies
            .iter()
            .all(|c| c.choices.iter().all(|item| !item.eligible)
                && c.reasons.iter().any(|r| r.starts_with("Evidence check:")))
    );
    let research = read("research.json")?;
    for n in 1..=7 {
        assert!(
            research
                .pointer(&format!("/securities/FULL/{n}/unanswered"))
                .and_then(|v| v.as_array())
                .is_some_and(|v| !v.is_empty())
        );
    }
    for name in [
        "report.md",
        "run.csv",
        "qualification.json",
        "filings/index.json",
        "valuation.json",
        "acquisition.json",
    ] {
        assert!(out.join(name).is_file());
    }
    let index = read("audit.json")?;
    let hash = index
        .pointer("/reports/FULL/hash")
        .and_then(|s| s.as_str())
        .ok_or("hash")?;
    fs::write(out.join(format!("checks/{hash}.json")), b"{}")?;
    let dest = tmp.path().join("recomputed.json");
    let replay = command(
        &root,
        &[
            "replay",
            "--run",
            run,
            "--output",
            dest.to_str().ok_or("path")?,
        ],
    );
    assert!(
        replay.status.success(),
        "{}",
        String::from_utf8_lossy(&replay.stderr)
    );
    assert_eq!(fs::read(dest)?, fs::read(out.join("run.json"))?);
    fs::rename(
        root.join("archive/objects").join(hash),
        tmp.path().join("missing"),
    )?;
    let blocked = tmp.path().join("blocked.json");
    assert!(
        !command(
            &root,
            &[
                "replay",
                "--run",
                run,
                "--output",
                blocked.to_str().ok_or("path")?
            ]
        )
        .status
        .success()
    );
    assert!(!blocked.exists());
    Ok(())
}

#[test]
fn screen_rejects_unbounded_duplicate_or_future_requests_before_fetch()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDir::new()?;
    let out = tmp.path().join("no-output");
    for extra in [
        vec!["--ticker", "BRK.B,BRK-B"],
        vec!["--ticker", "AAPL", "--as-of", "2035-12-31"],
        vec!["--ticker", "AAPL", "--offline"],
        vec!["--ticker", "AAPL", "--free-sec", "--provider", "fmp"],
    ] {
        let mut args = vec!["screen", "--output-dir", out.to_str().ok_or("path")?];
        args.extend(extra);
        assert!(!command(tmp.path(), &args).status.success(), "{args:?}");
        assert!(!out.exists());
    }
    Ok(())
}

#[test]
fn parse_filing_cli_preserves_entities_amendments_and_review_before_failure()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    let source = dir.path().join("annual.htm");
    fs::write(
        &source,
        "<html><pre>Item 1A. Risk factors\nHigher rates &amp; inflation &mdash; earnings pressure.\nItem 7. Discussion\nNo change.</pre><script>Item 9. Hidden</script></html>",
    )?;
    let output = dir.path().join("annual.json");
    let args = [
        "parse-filing",
        "--input",
        source.to_str().ok_or("path")?,
        "--form",
        "10-k/a",
        "--output",
        output.to_str().ok_or("path")?,
        "--strict",
    ];
    let run = command(dir.path(), &args);
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&fs::read(&output)?)?;
    assert_eq!(
        data.pointer("/items/1/item").and_then(|v| v.as_str()),
        Some("7")
    );
    assert_eq!(
        data.pointer("/lines/1").and_then(|v| v.as_str()),
        Some("Higher rates & inflation — earnings pressure.")
    );
    assert!(!command(dir.path(), &args).status.success());
    let other = dir.path().join("unverified.json");
    let incomplete = command(
        dir.path(),
        &[
            "parse-filing",
            "--input",
            source.to_str().ok_or("path")?,
            "--form",
            "8-K",
            "--items",
            "4.02",
            "--output",
            other.to_str().ok_or("path")?,
            "--strict",
        ],
    );
    assert!(!incomplete.status.success());
    assert!(fs::read_to_string(other)?.contains("disagree on item 4.02"));
    Ok(())
}

#[test]
fn archived_current_report_surfaces_non_reliance_from_the_body_even_when_index_omits_it()
-> Result<(), Box<dyn std::error::Error>> {
    use screener::model::{
        AttemptState, Dataset, FetchAttempt, FilingEvidence, RawPayload, SnapshotDraft,
    };
    let tmp = TempDir::new()?;
    let root = tmp.path().join("store");
    let seed_id = seed(&root);
    let mut store = Store::open(&root)?;
    let mut snapshot = store.verify(&seed_id)?;
    let mut payloads = Vec::new();
    for reference in &snapshot.payloads {
        payloads.push(RawPayload {
            bytes: store.payload_bytes(&reference.hash)?,
            reference: reference.clone(),
        });
    }
    let issuer = snapshot
        .issuers
        .iter_mut()
        .find(|i| i.id == "cik:0000000001")
        .ok_or("issuer")?;
    let accession = "0000000001-26-000099";
    issuer.filings.push(FilingEvidence {
        form: "8-K".into(),
        accession: accession.into(),
        filing_date: "2026-11-12".into(),
        report_date: None,
        primary_document: "current.htm".into(),
        items: Some("2.02".into()),
        non_reliance: false,
        amended_annual: false,
    });
    let source = format!(
        "synthetic:sec/Archives/edgar/data/1/{}/{accession}.txt",
        accession.replace('-', "")
    );
    let raw=RawPayload::new(&source,Dataset::CurrentReport,Some(issuer.id.clone()),&snapshot.captured_at,
        format!("ACCESSION NUMBER: {accession}\nCENTRAL INDEX KEY: 0000000001\n<DOCUMENT>\n<TYPE>8-K\n<FILENAME>current.htm\n<TEXT><p>Item 4.02 Non-Reliance</p><p>The statements must no longer be relied on.</p></TEXT></DOCUMENT>").into_bytes())?;
    snapshot.attempts.push(FetchAttempt {
        source,
        dataset: Dataset::CurrentReport,
        subject: Some(issuer.id.clone()),
        state: AttemptState::Success,
        payload_hash: Some(raw.reference.hash.clone()),
        detail: "synthetic report".into(),
    });
    snapshot.payloads.push(raw.reference.clone());
    payloads.push(raw);
    let id = store.publish(SnapshotDraft { snapshot, payloads })?;
    let out = tmp.path().join("review");
    let result = command(
        &root,
        &[
            "screen",
            "--snapshot",
            &id,
            "--offline",
            "--output-dir",
            out.to_str().ok_or("path")?,
        ],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let index = fs::read_to_string(out.join("filings/index.json"))?;
    assert!(index.contains("index and primary text disagree on item 4.02"));
    let index: serde_json::Value = serde_json::from_str(&index)?;
    let coverage = index
        .pointer("/cik:0000000001/coverage/current")
        .ok_or("current coverage missing")?;
    assert_eq!(coverage.get("parsed").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(coverage.get("flagged").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(coverage.get("failed").and_then(|v| v.as_u64()), Some(0));
    let report = fs::read_to_string(out.join("report.md"))?;
    assert!(report.contains("Filing coverage") && report.contains("Provider vs SEC"));
    let run = fs::read_to_string(out.join("run.json"))?;
    assert!(run.contains("non-reliance notice requires reconciliation"));
    Ok(())
}

#[test]
fn replay_requires_linked_market_evidence() -> Result<(), Box<dyn std::error::Error>> {
    use screener::{
        market_evidence_store::MarketEvidenceStore,
        sources::{MarketCapture, MarketProvider},
    };
    let tmp = TempDir::new()?;
    let root = tmp.path().join("store");
    let snapshot = seed(&root);
    let out = tmp.path().join("screen");
    let timestamp = "2026-12-04T00:00:00Z";
    let capture = MarketCapture::not_requested(
        "FULL",
        "2020-01-01",
        "2026-12-03",
        timestamp,
        &[MarketProvider::Eodhd],
        "synthetic data quality control",
    )?
    .into_stored_capture(timestamp)?;
    let receipt = MarketEvidenceStore::open(&root)?.archive_capture(&capture)?;
    let screen = command(
        &root,
        &[
            "screen",
            "--snapshot",
            &snapshot,
            "--offline",
            "--receipt",
            &receipt,
            "--output-dir",
            out.to_str().ok_or("path")?,
        ],
    );
    assert!(
        screen.status.success(),
        "{}",
        String::from_utf8_lossy(&screen.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&fs::read(out.join("summary.json"))?)?;
    let id = summary.get("run").and_then(|v| v.as_str()).ok_or("run")?;
    let replay = |path: &str| command(&root, &["replay", "--run", id, "--output", path]);
    let good = out.join("intact.json");
    assert!(replay(good.to_str().ok_or("path")?).status.success());
    assert_eq!(fs::read(good)?, fs::read(out.join("run.json"))?);
    fs::rename(root.join("market-evidence"), tmp.path().join("unavailable"))?;
    let bad = out.join("missing.json");
    let failed = replay(bad.to_str().ok_or("path")?);
    assert!(!failed.status.success() && !bad.exists());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("market receipt for FULL"));
    Ok(())
}
