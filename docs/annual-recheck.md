# Annual filing recheck and 8-K holds

This is the previous review. The [follow-up on all 419 rows](annual-casework.md) contains the updated decisions and screening list.

**112 of the 517 previously open rows cleared.** Of those, 79 passed the annual checks for screening and 33 support only the verified facts for that registrant. The remaining 405 stayed open. The new non-reliance check also reopened 14 earlier passes, leaving **419 open rows for 389 issuers**. A row means a CIK and accession pair. Joint filings can have multiple rows.

| All 2,263 flagged rows | Count | Treatment |
|---|---:|---|
| Annual checks passed | 684 | Eligible for further screening, subject to symbol and issuer checks |
| Verified facts only | 170 | Use the recorded scope, exclude from automated screening |
| Open | 419 | Keep the issuer on hold |
| Asset-backed | 990 | Separate analysis for SIC 6189 |

The [watchlist](annual-recheck-watchlist.csv) contains 448 common or ordinary share symbols from 439 issuers in 18 batches. It adds 58 symbols to the previous 395 and removes BURU, CNTY, CORZ, ROLR and WMK pending 8-K review. Run fresh market, split and filing checks before relying on a symbol. This review covers the flagged subset of the [annual sweep](annual-sweep.md), excluding its five unavailable primaries. The archived filing window runs from December 17, 2025 through December 16, 2026. The exports do not establish present investment eligibility or complete US market coverage.

## Where to start

1. Review the [30 non-reliance notices](annual-notices.csv) first. Each links to the source and includes a brief, manually reviewed description of the periods or audit issue. The full notice controls. An issuer can have more than one notice, and some refer only to interim or prior-year statements.
2. Use the [open queue](annual-recheck-open.csv) for links to the primary, supporting evidence and any notices. Keep CIKs as ten-character text. The [amendment comparison](annual-amendments.csv) pairs conflicting amendments with original filings, includes visible text excerpts, and separates the literal inline text from the transformed value. Excerpts are search aids.
3. The [complete ledger](annual-recheck.jsonl) contains source and derived hashes, warnings, exact checks, candidate original reports and decisions. Compare against the [previous review](annual-followup.md) by CIK and accession.

| Primary action | Rows | Outstanding work |
|---|---:|---|
| Inspect primary | 166 | Check missing or competing headings and empty sections against the filing |
| Reconcile amendment | 127 | Resolve conflicting XBRL amendment evidence before using the amendment |
| Reconcile external evidence | 57 | Obtain missing or conflicting filing or financial evidence |
| Attribute facts | 48 | Prove which joint registrant owns each fact |
| Review non-reliance | 16 | Establish the affected periods, audit status and any corrective filings |
| Verify cover identity | 5 | Resolve issuer conflicts or malformed source documents |

### Why a clean annual filing can still be blocked

The replay read the archived 8-K and 8-K/A item lists for every reviewed issuer and fetched all 30 primaries indexed under Item 4.02. These span 28 issuers and 32 annual rows. Sixteen rows already had other holds. Of the other 16, two would have cleared this pass and 14 had cleared earlier. The check deliberately covers notices before and after the annual filing in this snapshot. A hold requires a period and remediation review. It does not assert that every annual report on the same CIK is misstated. The search cannot detect missing index entries or notices outside the archive window.

- [Blaize](https://www.sec.gov/Archives/edgar/data/1871638/000187163826000094/blz-20261123.htm) prints Item 5.02 over a non-reliance disclosure indexed as 4.02. The ledger preserves the discrepancy. The other 29 notices have a parsed 4.02 boundary.
- [Northann](https://www.sec.gov/Archives/edgar/data/1923780/000157587226000562/ncl121_8k.htm) reports that the auditor disclaimed the audit report attributed to it in the 2025 10-K. Its subsequent 8-K/A incorporates Item 4.01 and adds a letter. Both notices remain linked.
- [CS Diagnostics](https://www.sec.gov/Archives/edgar/data/1106861/000121465926007617/w6232618k.htm) identifies fiscal years 2022 through 2025 and affected interim information. The 2025 primary also reports total assets of $499,485,555 against $499,485,556 of total liabilities and equity. The one-dollar difference remains unreconciled.

## Evidence and limits

- Matched the 517 rows to 486 accession headers, the pinned SEC Submissions ZIP and seven quarterly EDGAR master indexes. Checked registrants, form, date, period, primary filename, file and film numbers, SIC and acceptance time across the applicable sources. Compared UTC acceptance instants with US Eastern header times. Every one of the 154 amendments has one earlier original in the recent submissions history for that issuer, form and period, also confirmed in the master indexes. The search does not infer a parent from a nearby filing date.
- All 127 amendment conflicts have a false amendment flag in the SEC XML. Two also use 10-K as the document type. One literal `TRUE` is transformed by `ixt:fixed-false`. Verifying the original does not cure the contradiction. The archive still has 52 open rows marked non-XBRL in the additional submissions check.
- Read 11 listed inline exhibits alongside the primary and rejected conflicting context or unit IDs. For joint reports the parser requires matching issuer mappings in both representations and excludes extraneous dimensions. It keeps separate registrant sections with source lines and body hashes. When printed annual item numbers conflict with the title, the correction requires the contents title, page and neighboring items to agree.
- Across the full replay, 202 attributed rows matched 102,588 US GAAP numeric observations in inline and extracted XML. The quarterly tables corroborated 1,552 period-end dollar values on 196 rows. Six lacked the required corroboration. The quarterly test requires identity, three or more matching balances, assets equal to liabilities plus equity, and no disputed comparison. These SEC products derive from issuer filings and share possible errors. They do not independently audit the issuer.
- Nineteen newly cleared rows retain Companyfacts gaps. Five newly cleared rows have substantiated filing-date industry codes that differ from snapshot codes. They remain restricted to scoped facts. A separate live Companyfacts check on 16 issuers found 14 without matching observations and two without a usable embedded CIK. No live response overrode the pinned snapshot.

## Replay the review

Start from the [archived national inventory](national-filings.md) and [annual sweep](annual-sweep.md) for the year ended December 16, 2026. The full snapshot, object store and local cache stay outside Git. Supply an identified `SEC_USER_AGENT` in the environment. The [previous evidence review](annual-followup.md) describes the XML and complete-submission downloads. The EDGAR bulk files and quarterly releases can change. Use the matching snapshot for an exact replay.

Run in Bash from the repository root with new output paths. The downloads reuse verified cached filings. Rerun fetches after an interruption. Resolution requires the selected evidence, verifies the ZIP digests and runs offline. Discard any partial replay if the command fails.

```bash
set -eu
cargo build --locked --release --bin annual-review
tool=target/release/annual-review
manifest=docs/annual-results.jsonl
cache=data/edgar/annual-review
db=data/edgar/year.db
"$tool" "$manifest" "$cache" fetch --workers 3
"$tool" "$manifest" "$cache" fetch --workers 3 --supplement docs/annual-review.jsonl
"$tool" "$manifest" "$cache" fetch --workers 3 --supplement docs/annual-followup.jsonl --corroborate
"$tool" "$manifest" "$cache" fetch-notices "$db" --report data/edgar/non-reliance.json
indexes=()
for q in 2024q4 2025q1 2025q2 2025q4 2026q1 2026q2 2026q3; do
  curl --fail --location --user-agent "$SEC_USER_AGENT" \
    "https://www.sec.gov/Archives/edgar/full-index/${q%q*}/QTR${q#*q}/master.idx" \
    --output "$cache/$q.idx"
  indexes+=(--master-index "$cache/$q.idx")
  sleep 1
done
for q in 2025q4 2026q1 2026q2 2026q3; do
  curl --fail --location --user-agent "$SEC_USER_AGENT" \
    "https://www.sec.gov/files/dera/data/financial-statement-data-sets/$q.zip" \
    --output "$cache/$q.zip"
  sleep 1
done
"$tool" "$manifest" "$cache" resolve "$db" data/edgar/objects \
  data/edgar/recheck.jsonl --watchlist data/edgar/recheck.csv \
  --require-supplement docs/annual-review.jsonl --corroborate docs/annual-followup.jsonl \
  --submissions data/edgar/2026-12-17/submissions.zip "${indexes[@]}" \
 --statements "$cache/2026q1.zip" --statements-sha256 d18c01c615da8f5cd46273b0dacaeee5b1163f4089171da0f84153a5f3c362f6 \
 --statements "$cache/2025q4.zip" --statements-sha256 2b36ac3850c022cf19edd882e31c3c453c7666677b9fdd2e1f7748fdb5768c6e \
 --statements "$cache/2026q2.zip" --statements-sha256 d7c815395cd420cfbe09b29dbae73a45406c5d0652d5ae1859ae11ea2e22df77 \
 --statements "$cache/2026q3.zip" --statements-sha256 b6ebdc56b78526a6423f5b99f6e355afcb0510e7264324300ee5f0d3bd1bad21
```

## Verification

`cargo test --locked` passed 714 tests. Run `cargo test --locked --test annual_followup` to check the published decisions, eligibility rules and open queue without downloading the archive. Formatting and strict Clippy passed for the library, binaries and examples. All-targets Clippy still reports 695 existing test-code errors, unchanged by file and diagnostic.

A separate audit checked the original and derived digests, verified 45,829 item bodies and 190 subsections, compared entity scopes and decimal amounts, and reconstructed the watchlist. After the full annual replay, we reparsed all 30 notices with the compact heading fix. Only the notice evidence for `0001376474-26-000649` and `0000911147-26-000055` changed. The annual decisions and watchlist stayed the same. The raw notice hashes and section boundaries are recorded in the ledger. The CSV summaries and amendment excerpts supplement the command-line outputs.

| Export | SHA-256 |
|---|---|
| annual-recheck.jsonl | `cf040f06db0b385771371d3f753ef1a52c7be9a02317468302e09a703d563a30` |
| annual-recheck-watchlist.csv | `df14d3ba37a715bef42e23a1498c3ed9aa17d914e29e2f45a97acfc5cd7bf96e` |
| annual-recheck-open.csv | `fe0b772efc28830f1ba64d528cd83821ffa58b04443c71f83b95f39ec9c01aa5` |
| annual-notices.csv | `f753c533d65e92d3c30403811a6d7e70332a035ecaf641f2028a30cffbf93029` |
| annual-amendments.csv | `2600c075128ba2cfddef68e3d23c33e0259f96f442c0ac2df8ab2a04a768e574` |
