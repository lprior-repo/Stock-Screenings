# Seven-filter stock screener

Start with the [investment framework](docs/FRAMEWORK.txt). The Rust CLI archives inputs, calculates screening metrics and records missing evidence. A price discrepancy, a filing gap and a negative investment judgment mean different things.

## Find filings across EDGAR

Use the [national filing inventory](docs/national-filings.md) to download and index the SEC bulk archives, fetch documents in resumable batches, verify saved objects and export watchlists. The [filing review](docs/case-resolution.md) tracks the 23 previous warnings individually. The four-company sample still has two blocking filings. The [December 1–16 national audit](docs/december-sweep.md) covers 2,880 distinct filings and links the outstanding review queue.

The [annual filing audit](docs/annual-sweep.md) covers the remaining 6,714 issuer rows. It includes individual retrieval failures, cross-checks against SEC Submissions and Companyfacts, and the full review list. The [case review](docs/annual-casework.md) replays all 2,263 flagged rows, verifies joint filings by registrant and blocks issuers with indexed [8-K non-reliance notices](docs/annual-notices.csv). See the [419 outcomes](docs/annual-outcomes.csv), [327 original holds](docs/annual-holds.csv), [127 amendment topics](docs/annual-amendment-scope.csv) and [334 tagged changes](docs/annual-differences.csv). The [496 screening candidates](docs/annual-candidates.csv) come from the same archive. Its December 2026 cutoff is later than August 4, 2026. Do not use this list for a point-in-time screen on that date.

The [327-row reconciliation](docs/annual-reconciliation.md) identifies 261 rows with narrowly supported total assets, 22 excluded filings and 44 cases requiring follow-up. The [follow-up report](docs/annual-reassessment.csv) compares 44 cases across 40 registrants against 109 SEC documents. It identifies 29 exact repeats of annual assets, traces three differences and keeps the remaining 12 cases separate. The [decision export](docs/annual-dispositions.csv) records original sources and restrictions. No row is approved for unrestricted screening.

## Screen a watchlist in one command

From the repository root, use the [pinned Rust toolchain](rust-toolchain.toml) and a new output directory.

```sh
cargo build --locked --bin screener
target/debug/screener screen --ticker AAPL,MSFT,JPM,O --output-dir out/review
```

Open **out/review/report.md**. Each ticker links to the exact checks that affected its status. The command uses the last completed US session before today. Supply `--as-of YYYY-MM-DD` to choose another prior session. A watchlist has 1–25 securities and cannot establish S&P 500 membership or the market-wide valuation regime.

- Set `SEC_USER_AGENT` to your real name or organization and contact email for EDGAR. Missing credentials are reported. The parser also works on local documents without credentials.
- With `FMP_API_KEY`, the watchlist requests profiles, statements, raw-basis closes and split events. A declined long statement request (HTTP 402) gets one attempt at a five-period series. Both requests are recorded. The seven-year minimum stays in effect. With Company Facts available, the live screen derives SEC financials while retaining the separate provider history.
- Without FMP, or with `--free-sec`, the workflow uses the SEC route and optional Alpaca credentials. Both routes request macro data. Public checks use Nasdaq, FRED, Treasury and BLS. Extra market providers are opt-in and may have account or plan restrictions. Try `--provider twelve-data,eodhd --demo` on AAPL alone, or supply existing `--receipt` IDs for the matching ticker and date.
- Alpaca uses the market-data API for raw SIP closes, historical bars and corporate actions. Set `APCA_API_KEY_ID` and `APCA_API_SECRET_KEY` in the environment or a private, Git-ignored `keys.env` in the working directory. Use one assignment per line without trailing backslashes. On Linux, restrict the file to its owner with `chmod 600 keys.env`. The screener makes no trading requests.
- For a historical session, the requested date is inclusive. A weekend or exchange holiday rolls back to the last trading session. The screener excludes the capture day in New York to avoid partial prices. It keeps a stale quote’s actual date and withholds exact-date agreement. The free watchlist route [checks split evidence](docs/national-filings.md#split-evidence) using split events, raw and adjusted SIP bars, Yahoo Finance daily observations and available SEC conversion ratios. An event list alone cannot establish complete split history.
- For each issuer, the live watchlist requests indexed annual and proxy material, the latest applicable quarterly report and up to 12 recent 8-K or 8-K/A submissions in the trailing 365-day window. Additional indexed reports left uncaptured are visible gaps. Latest annual amendments stay separate. Source coverage varies by issuer.
- To capture only, use `refresh --ticker AAPL,MSFT --as-of "$DATE"`. To evaluate an existing snapshot, use `screen --snapshot "$SNAPSHOT" --offline --output-dir out/archive-review`. Offline mode skips new public comparisons and leaves live watchlist decisions blocked. It is required for fixtures and snapshots over 25 securities. For the original live checks use `replay --run "$RUN" --output reproduced.json`.

See the [42 filing reviews and 19 financial reconciliations](docs/case-resolution.md) and the [live specification checklist](docs/edgar-validation.md). Add `--full-filings` to `screen` for every indexed 10-K and trailing-year 8-K, including amendments. This requires a live SEC-based snapshot. It can add hundreds of megabytes. Reuse an existing snapshot with `--snapshot` to avoid repeating the feed refresh. The command keeps the earlier snapshot and fills missing filing receipts in a supplement. A missing requested document remains a blocker. The full review also retrieves SEC accession details, current-report directories, ZIP evidence for document-count differences and older standalone XBRL exhibits. Reported conflicts stay open even if an alternative accounting definition reproduces the difference.

See the [accuracy review](docs/accuracy-review.md) for the four-stock example, filing regression cases and replay checks. Replay needs the original store, including linked market receipts. Accepting a decision replays the run first. Live watchlist acceptance requires a screen with public comparisons.

The screen verifies its frozen run offline before exporting. A disputed source, missing comparison, failed required extraction or unresolved filing alert disables eligible prices and prevents a ready decision. Existing exclusions and rejections remain in place. A successful exit means the report was produced. **`screen --strict` additionally requires full operational qualification**, including index and attested reference coverage. Expect a nonzero exit on a watchlist. Use `summary.json` to check the ticker-level findings separately.

| File | How to use it |
| --- | --- |
| `report.md`, `summary.json` | Compare matched, conflicting and unavailable checks. See filing alerts, exact price differences and next steps under each security’s `review` in the summary. |
| `filings/index.json` | Find each issuer’s accessions, parse findings, event alerts, source hashes and parsed files. |
| `acquisition.json`, `audit.json`, `checks/` | Trace provider failures, raw public bodies, arithmetic and comparison results. Eight internal provider identities cover gross profit, two balance checks, income, operating cash, free cash, the cash roll-forward and cash-flow components including FX. |
| `run.json`, `run.csv`, `valuation.json` | Inspect decision reasons, numeric inputs, revised Filter 4, valuation assumptions and questions requiring review. |
| `research.json`, `qualification.json` | Locate every unanswered question by filter and source, existing answers and extraction gaps. Filter 6 depends on a growth thesis. Owner judgments require actual answers. |

Banks receive a net-interest bridge, insurers an equity reconciliation and equity REITs an FFO bridge where the required components exist. Sector reviews include issuer-specific follow-up work. Differences between gross and net revenue presentations can change bank ratios. Treat an accounting difference as a reconciliation task.

## Parse 10-K and 8-K filings

```sh
target/debug/screener parse-filing --input annual.htm --form 10-K --output out/annual.json
target/debug/screener parse-filing --input event.htm --form 8-K --items 2.02,9.01 --output out/event.json
target/debug/screener parse-filing --input submission.txt --output out/submission.json
# Live example with SEC_USER_AGENT configured
target/debug/screener parse-filing --cik 0001173313 --accession 0001213900-25-032135 --output out/edgar.json
```

Standalone files require a form. Supported forms include 10-K, 10-KT, 8-K and their /A amendments. A complete EDGAR submission supplies the form and can include exhibits. Live accession retrieval saves the original bytes beside the JSON as `.source.txt`. Supply an optional CIK to check issuer identity on local files. `--strict` returns failure after writing a report with parsing issues.

The output retains the visible lines, item headings, event descriptions, one-based inclusive line ranges, repeated candidate positions, hashes, links, submission metadata, cover facts, inline XBRL contexts, dimensions, units and facts. Each item body starts after its heading. Its hash covers the rendered body joined with LF. The full input hash always covers the original bytes. Inner document hashes cover the decoded UTF-8 representation. Every included attachment gets a type and hash. The parser renders supported HTML and text exhibits, including earnings releases. It never follows links or assumes an external exhibit was present.

HTML5 tokenization uses `html5ever`, encoding fallback uses `encoding_rs`, item recognition uses `regex`, and XML/iXBRL parsing uses `quick-xml`. Calculations use `rust_decimal`. The limits are 64 MiB per input and 512 document blocks. Scanned images, PDFs, binary spreadsheets, legacy non-inline XBRL attachments and externally incorporated material require separate review. Tables are rendered as text. Item boundaries are heuristic. Check `issues`, `alerts` and `unlocated_annual_items` before relying on a section. See the [filing validation sample](docs/filing-validation.md).

## Check one ticker without API keys

Run from the repository root with rustup and the [pinned toolchain](rust-toolchain.toml).

```sh
cargo build --locked --bin screener
target/debug/screener cross-check --ticker AAPL --output-dir out/aapl
```

This uses the previous US trading session. Pass `--as-of YYYY-MM-DD` for an earlier session. Use a new output directory each time. Open `report.json` and start with `blockers`. The directory also holds the original public response bodies named by SHA-256. Each entry in `public.payloads` identifies the source, subject, time and hash. Retrieval attempts and parse gaps are separate because a successful HTTP response can contain unusable data.

Add `--strict` to exit nonzero **after** writing the report when blockers remain. Without that flag the exit code indicates whether the command produced a report. Neither outcome changes a snapshot, a run, an owner answer or a trading decision.

| Evidence | What the command checks | Important limits |
| --- | --- | --- |
| [Nasdaq annual financials](https://api.nasdaq.com/api/company/AAPL/financials?frequency=1) | Same ticker and fiscal endpoints across income, cash flow and balance sheets. Five accounting identities and eight ratios for each period. | Amounts are in the table's display units. Its JSON does not establish scale. Compare ratios, never these amounts directly to SEC dollars. |
| [Nasdaq Close/Last](https://api.nasdaq.com/api/quote/AAPL/historical?assetclass=stocks&fromdate=2026-12-14&todate=2026-12-15&limit=10) | One positive quote on the requested date, with the requested symbol. | Adjustment basis is unverified. The quote cannot replace a valuation input. |
| [FRED CPIAUCSL](https://fred.stlouisfed.org/series/CPIAUCSL) and [BLS CUSR0000SA0](https://api.bls.gov/publicAPI/v1/timeseries/data/CUSR0000SA0) | Exact overlap by month for seasonally adjusted US CPI-U. | The public BLS response covers recent years. A missing release stays missing. |
| [FRED DGS10](https://fred.stlouisfed.org/series/DGS10), [DGS3MO](https://fred.stlouisfed.org/series/DGS3MO) and [Treasury](https://home.treasury.gov/resource-center/data-chart-center/interest-rates) | Same-date 10-year and 3-month constant maturity rates against the requested calendar year's daily par curve. | Rates are percentage points. A newer publisher release is flagged separately from a conflicting value. |
| [FRED DTB3](https://fred.stlouisfed.org/series/DTB3) and [BAMLC0A0CMEY](https://fred.stlouisfed.org/series/BAMLC0A0CMEY) | Presence, date, units and freshness. | Single-source observations. A discount-basis bill is different from a constant-maturity yield. |
| Verified snapshot and optional market receipt | Financial fields, inline filing context, split events and same-session closes. | A filing and its SEC Company Facts extract share an origin. No split events returned cannot prove complete coverage. |

**Read the comparisons literally.** Matched means the compared numbers agree at the precision used. No vote, cent rounding or averaging resolves a disagreement. A conflict may reflect scope, restatement, timing or feed precision. For each annual period, the report compares gross profit plus cost with revenue, net income across statements, assets with reported claims, assets with liabilities plus equity, and the cash-flow bridge including FX. An omitted FX line makes that bridge unavailable. Free cash flow is operating cash flow plus signed nonpositive capex. Ratios are fractions and require positive denominators. Sector-specific interpretation still matters, especially for banks, insurers and REITs.

Strict mode covers the checks requested. It flags missing quotes or statements, unresolved arithmetic, failed comparisons, stale macro inputs, publication lag and missing archive evidence. CPI freshness uses 90 calendar days from the observation month start. Rate freshness uses the session limit in `policy.toml`. Single-source series, a lone public price and unrequested optional comparisons cannot establish independent confirmation. Review `public.gaps` even if blockers are empty. For an automated review, require the expected annual history and sources as well.

## Compare more price sources

The existing receipt store preserves provider-specific currencies, adjustment requests, raw bodies and split evidence. For the documented AAPL demo paths, choose the same completed date for both commands. Real configured keys take precedence over demos.

```sh
target/debug/screener market-evidence --symbol AAPL --from 2020-01-01 \
  --as-of "$DATE" --provider twelve-data --provider eodhd --demo
target/debug/screener cross-check --ticker AAPL --as-of "$DATE" \
  --receipt "$RECEIPT" --output-dir out/aapl-prices --strict
```

Use the printed receipt ID. Outside the demo, providers can require a free account or paid entitlement. A quote must have a supported raw basis, established USD currency and an exact date before comparison. A provider reporting prices without currency may therefore be unavailable. A conflict remains visible even when multiple sources agree against one.

## Run the full workflow

1. For live SEC retrieval set `SEC_USER_AGENT` to a truthful name or organization and contact email per [SEC access guidance](https://www.sec.gov/search-filings/edgar-search-assistance/accessing-edgar-data). Set `APCA_API_KEY_ID` and `APCA_API_SECRET_KEY` for Alpaca market data. Account entitlements affect coverage. FRED uses its public graph CSV when `FRED_API_KEY` is absent. The free SEC route never calls FMP.
2. Set `DATE` to the holdings date. Use a dated local CSV with `ticker,name,as_of` or omit `--etf-holdings holdings.csv` to fetch the current SPY workbook. A local roster is provisional. Preserve the printed snapshot and run IDs in `SNAPSHOT` and `RUN`.

```sh
target/debug/screener refresh --free-sec --as-of "$DATE" --etf-holdings holdings.csv
target/debug/screener verify --snapshot "$SNAPSHOT"
target/debug/screener cross-check --snapshot "$SNAPSHOT" --offline --all --output-dir out/roster
target/debug/screener cross-check --ticker AAPL --snapshot "$SNAPSHOT" --output-dir out/aapl-filing
target/debug/screener qualify --snapshot "$SNAPSHOT" --output out/qualification.json
target/debug/screener run --snapshot "$SNAPSHOT" --framework docs/FRAMEWORK.txt
target/debug/screener coverage --run "$RUN"
target/debug/screener queue --run "$RUN"
target/debug/screener explain --run "$RUN" --ticker AAPL
```

3. For the full roster, review `out/roster/report.json`. It indexes each listing by ticker, blocker count, report filename and hash. The command verifies the snapshot once and writes one result per security. The summary appears last. A missing summary means the export did not finish.
4. For more primary documents, use `refresh-sec-history --snapshot "$SNAPSHOT" --ticker AAPL --periods 10` (up to 12 fiscal periods) and `refresh-sec-quarters`. Use the new snapshot ID for subsequent checks. Add `--offline` to cross-check stored evidence alone. It verifies archived hashes and performs no public requests. Synthetic snapshots require offline mode.
5. Use `f4` for valuation gates and review items. Use `pack` and `ingest` for the light and deep research stages, `owner` for company-specific judgment and `context` for run-level questions. Use `audit`, `near-miss` and `diff` to examine rejected cases and changes. Business predictability, moat durability, management integrity, disconfirming evidence, the growth thesis and the final decision still require research. See `target/debug/screener <command> --help` for each input contract.

The free refresh also archives BLS and Treasury responses. Disputed macro observations are withheld. If the latest Treasury observation conflicts, the affected series is withheld to prevent silent backfill from an older date. Missing publisher evidence creates a gap and leaves FRED as a single source. Public checks are for current research. An as-of cutoff cannot reconstruct data vintages, historical index membership or which later revisions were knowable then. Nasdaq annual dates are period ends, not publication dates.

## Verify changes

```sh
cargo fmt --check
cargo clippy --locked --lib --bins --examples -- -D warnings
cargo test --locked
```

The [synthetic fixture](fixtures/synthetic/README.md) includes deliberate gaps. Keep live captures, credentials and generated reports out of version control.
