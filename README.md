# Seven-filter stock screener

Start with the [investment framework](docs/FRAMEWORK.txt). The Rust CLI archives inputs, calculates screening metrics and records missing evidence. A price discrepancy, a filing gap and a negative investment judgment mean different things.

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
4. For more primary documents, use `refresh-sec-history --snapshot "$SNAPSHOT" --ticker AAPL --periods 5` and `refresh-sec-quarters`. Use the new snapshot ID for subsequent checks. Add `--offline` to cross-check stored evidence alone. It verifies archived hashes and performs no public requests. Synthetic snapshots require offline mode.
5. Use `f4` for valuation gates and review items. Use `pack` and `ingest` for the light and deep research stages, `owner` for company-specific judgment and `context` for run-level questions. Use `audit`, `near-miss` and `diff` to examine rejected cases and changes. Business predictability, moat durability, management integrity, disconfirming evidence, the growth thesis and the final decision still require research. See `target/debug/screener <command> --help` for each input contract.

The free refresh also archives BLS and Treasury responses. Disputed macro observations are withheld. If the latest Treasury observation conflicts, the affected series is withheld to prevent silent backfill from an older date. Missing publisher evidence creates a gap and leaves FRED as a single source. Public checks are for current research. An as-of cutoff cannot reconstruct data vintages, historical index membership or which later revisions were knowable then. Nasdaq annual dates are period ends, not publication dates.

## Verify changes

```sh
cargo fmt --check
cargo clippy --locked --lib --bins --examples -- -D warnings
cargo test --locked
```

The [synthetic fixture](fixtures/synthetic/README.md) includes deliberate gaps. Keep live captures, credentials and generated reports out of version control.
