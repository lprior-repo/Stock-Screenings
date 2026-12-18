# National EDGAR inventory and split checks

The Rust binary `us-archive` separates filing discovery from investment eligibility. An issuer can have several securities, no current ticker or no Companyfacts record. Funds, REITs, OTC issuers, individuals, inactive registrants and foreign filers stay in the inventory. Private companies without public SEC filings are outside this source. The SEC archives reflect the state published at download time. Filtering filing dates cannot recreate the archive as it looked on a historical date.

## Build and index

Run these commands from the repository root with a real contact in the environment variable `SEC_USER_AGENT`. The archive download reads the environment directly. The screen and the individual document client also support the repository's private key file.

```sh
cargo build --locked --release --bins
target/release/us-archive download data/edgar/2026-12-17
target/release/us-archive index \
  --submissions data/edgar/2026-12-17/submissions.zip \
  --facts data/edgar/2026-12-17/companyfacts.zip \
  --since 2025-12-17 --through 2026-12-16 --all-forms \
  --db data/edgar/year.db
target/release/us-archive stats data/edgar/year.db
```

Use a new directory and database per snapshot. The date window is inclusive. Select an earlier start for historical coverage. Omitting `--all-forms` queues 10-K, 10-KT, 10-Q, 10-QT, 8-K, 20-F, 40-F, 6-K, DEF 14A, DEFA14A, NT 10-K, NT 10-Q, S-1, S-3, 424B5, N-CSR and their amendments. Both modes read the primary and historical submission members.

The database binds the selection and both ZIP digests in `snapshot.config`. Look up registrants in `issuers`, securities in `symbols`, Companyfacts archive members in `facts`, and document work in `jobs`. Use ten-digit CIKs. The job key includes CIK and accession because a submission may involve several registrants. A rejected submission rolls back its member, records a reason in `rejected` and makes the index command return a failure. A corrupt archive or SQL error stops the build. Check the rejection and orphan counts before using a queue. The facts index records filenames only. Individual extraction checks the archive digest, CRC, JSON structure and embedded CIK.

## Retrieve and verify

```sh
target/release/us-archive facts data/edgar/year.db \
  data/edgar/2026-12-17/companyfacts.zip 0000320193 data/edgar/objects
target/release/us-archive fetch data/edgar/year.db data/edgar/objects \
  --ticker AAPL --form 10-K --limit 2
target/release/us-archive fetch data/edgar/year.db data/edgar/objects \
  --cik 0000019617 --form 8-K --limit 25
target/release/us-archive fetch data/edgar/year.db data/edgar/objects --limit 100
target/release/us-archive fetch data/edgar/year.db data/edgar/objects --retry --limit 25
target/release/us-archive verify data/edgar/year.db data/edgar/objects
```

Use one fetch process and one object directory per database. Fetch and reparse hold an exclusive file lock. Verification takes a shared lock. Each call selects the newest pending rows and saves progress after each job. Repeat the command to resume. The default limit is 25 and the maximum is 10,000. An empty selection does no work.

### Resume an annual filing sweep

```sh
db=data/edgar/year.db
objects=data/edgar/objects
target/release/us-archive fetch "$db" "$objects" \
  --form 10-K,10-K/A,10-KT,10-KT/A --limit 10000 --workers 4 --gzip \
  > annual-results.log 2> annual-errors.log
```

The worker count defaults to one and ranges from one to six. All threads share the same SEC pacing clock. Request starts are at least 205 ms apart, or slower when policy requires it. The clock is local to one process. Avoid overlapping SEC fetches on the same network. With concurrent workers the output order follows completion. Use CIK and accession together to identify each result.

- A 404 logs the CIK, accession, form, request path and HTTP status. That job becomes `failed` with a stored reason. The remaining queue continues. The command exits nonzero at the end if any selected jobs failed.
- HTTP 429 and the SEC request rate threshold page pause new requests. A 503 with `Retry-After` also triggers a shared pause. The archive retries the same request once the hold expires, even after repeated limits. It supports seconds and HTTP dates, and waits ten minutes for a rate limit without a header. The latest deadline wins. A cooldown beyond the 24-hour safety bound stops the process for operator review.
- A missing contact, ordinary authorization denial, disk reserve breach or storage I/O error stops dispatch. The interrupted row retains its original state. Other requests already in flight can finish. Ordinary transport errors and eligible server errors get up to three attempts, subject to policy.
- `--retry` selects only failed jobs and reuses any stored source. To revisit a single issuer, combine it with `--cik`, `--form` and a date window. Check the date and filename in the SEC inventory before substituting any document.

| Job state | Evidence |
|---|---|
| pending | Indexed metadata only |
| parsed | 10-K family primary or complete 8-K family submission parsed without parser issues |
| sections | Quarterly primary with extracted item sections |
| text_only | Other primary with rendered lines, links and available inline facts. Form-specific semantics remain unverified |
| review | Output saved with a warning or partial coverage |
| failed | Fetch or parse failure. Inspect `jobs.reason` and any retained raw object |

Read `objects/<raw_hash>` and `objects/<parsed_hash>` for uncompressed runs. Verification rehashes saved objects and checks the derived document's raw digest and form. It also checks the accession on parsed current reports, hashes of separately fetched exhibits and item headings, line bounds and body hashes for the 10-K and 8-K families. For annual reports it checks the stored warning status and requires issuer evidence matching the queue CIK for every row labeled `parsed`. Verification reports failures separately from review cases. It does not establish the accuracy of every reported figure. A full 8-K above the 64 MiB body limit falls back to the primary and up to 32 indexed HTML or text exhibits within a separate 64 MiB budget. The fallback records partial coverage and stays in review. PDF, image-only and unsupported documents may need other tools.

### Run a filing window and keep an audit trail

The following example selects the six principal domestic form labels in the December run. It works on either index mode. Dates must fall inside the indexed window. An empty result means that there were no matching jobs in the requested state.

```sh
db=data/edgar/year.db
objects=data/edgar/objects
forms=10-K,10-K/A,10-Q,10-Q/A,8-K,8-K/A
target/release/us-archive fetch "$db" "$objects" --form "$forms" \
  --since 2026-12-01 --through 2026-12-16 --limit 10000 --gzip --reserve-mib 4096
target/release/us-archive verify "$db" "$objects" --manifest data/edgar/attempts.jsonl
```

On Linux, `--reserve-mib` checks the object filesystem before each new filing. The default is 1,024 MiB. A large filing can still use part of this reserve. For other operating systems omit that option. Gzip is optional. A directory can contain both plain and compressed objects. Hashes always refer to the original uncompressed bytes. Reads reject duplicate encodings, digest mismatches, invalid compressed streams and oversized expansion. For either encoding, use `us-archive read OBJECTS SHA256 NEW_FILE` to export verified bytes.

The manifest is a new JSON Lines file with one row per attempted issuer and accession. It covers the whole database and excludes pending jobs. It includes hashes, source identity, parser status, failure reasons, flags and available document counts. If verification prints final totals followed by `unresolved failed jobs`, the manifest includes those failures. An earlier error can leave an incomplete manifest. `verified` means the saved objects passed integrity checks. A review row still requires investigation. Count distinct accessions separately from issuer jobs. Joint registrations create multiple rows for a single filing.

After a parser update, rerun selected forms without further downloads. This example reprocesses every saved 10-Q and amendment across the indexed date range. The database records the previous and new hashes and labels in `parse_revisions`. Old objects remain available. Partial reports that used separately retrieved exhibits stay unchanged.

```sh
target/release/us-archive reparse "$db" "$objects" --form 10-Q,10-Q/A --gzip
target/release/us-archive verify "$db" "$objects" --manifest data/edgar/rechecked.jsonl
```

Quarterly reports enter review if their cover CIK, SEC context, document type or amendment status cannot be reconciled. Multiple registrants require attribution by entity. A cover flag may use a fixed Boolean transformation on an unrelated visible word. The parser checks the in-scope transformation namespace, preserves the displayed text and records the transformed value separately. An unknown rule remains unresolved.

### Review PDF exhibits

For a current report with an embedded PDF, the manifest's `pdfs` list links the filename and decoded PDF digest. A second document labeled like the primary can be retained as a PDF only after a sequence-one HTML primary, a matching form code, the expected later sequence, a named uuencoded PDF wrapper and a valid PDF header and end marker. The filing stays in review. Two competing HTML primaries still fail.

```sh
tools/review-pdf.sh "$objects" "$PDF_SHA256" out/pdf-review
```

The helper reads a verified object, renders each page through Poppler and applies English Tesseract OCR. It requires Bash, GNU coreutils, Poppler and Tesseract. It accepts up to 250 pages. Keep the source, page renders and OCR manifest together. Check the original page before relying on any extracted figure.

## Screen the symbols

```sh
target/release/us-archive batches data/edgar/year.db --size 25 > data/edgar/batches.csv
target/release/screener screen --ticker AAPL,MSFT,JPM,O --free-sec \
  --as-of 2026-12-16 --full-filings --strict --output-dir out/filing-review
tools/review-graphics.sh out/filing-review out/ocr-review
```

Each line of `batches.csv` is a candidate list for `--ticker`. Symbols mapping to multiple CIKs are excluded from this export and retained in SQLite. This export makes no operating-company or valuation claim. The watchlist screen performs its own acquisition, identity resolution and comparisons. It does not import the queue's parsing verdict. The existing `full-us` operating-stock selection remains separate. Use independent output directories for each batch. A strict screen writes its reports before returning nonzero on unresolved checks.

For unreadable current-report exhibits the screen exports recoverable JPEGs by hash. The optional local OCR helper requires Bash, GNU coreutils and Tesseract with English data. It verifies each input and records the engine version and output hashes. OCR text stays outside the decision engine. Graphics can include logos or unrelated pages. Compare them against the exhibit and the original submission.

## Split evidence

The live free watchlist route requests [Alpaca corporate actions](https://docs.alpaca.markets/reference/corporateactions-1), separate raw and split-adjusted [SIP bars](https://docs.alpaca.markets/reference/stockbars), and the public Yahoo Finance chart with split events. The supplementary daily pass runs for at most 25 unique tickers with a quote and a supported symbol. Yahoo is an unofficial, availability-dependent check. The two SIP series share a provider. Their agreement tests the adjustment calculation. Yahoo provides a second event list and close series. Feeds may share upstream data. No provider guarantees exhaustive history.

- Verification begins at the later of the configured action lookback and January 1, 2016. Missing XNYS sessions, a stale endpoint, unexpected page tokens, malformed prices, unsupported instruments and invalid action data withhold coverage. Newly listed stocks can lack the required history.
- Both action sets must match by effective session and exact ratio in both directions. Decimal cross-products preserve reverse-split direction. The factor changes after checking the effective session while walking backward. An offsetting action cannot hide a bad intervening day.
- For each session and completed month, the raw close divided by the cumulative factor must agree with the split-adjusted SIP close within half a cent. An unchanged basis requires equality. The cross-provider daily close difference may not exceed 0.5% of the adjusted SIP close. This is a conservative anomaly threshold for split verification. The exact quote comparisons retain their original precision.
- SEC Companyfacts conversion ratios, when available, must match one event on the context date or the next trading session after that context. A missing concept supplies no positive evidence. A mismatch blocks coverage. The screener also compares optional Twelve Data and EODHD receipts in both directions within their date windows.
- See `snapshot_checks.split_audit` in each hashed check file for the interval, failure reason, receipts, SEC contexts and replay result. A failed interval cannot be rescued by a weaker endpoint comparison. Older snapshots need fresh acquisition to capture these sources.

## Measured coverage

The December 17, 2026 run used the SEC [submissions ZIP](https://www.sec.gov/Archives/edgar/daily-index/bulkdata/submissions.zip) and [Companyfacts ZIP](https://www.sec.gov/Archives/edgar/daily-index/xbrl/companyfacts.zip). Both URLs are updated in place.

| Measure | Result |
|---|---:|
| Submission ZIP entries including the SEC placeholder and history files | 1,002,974 |
| Registrants | 997,392 |
| Registrants with tickers | 8,029 |
| Unambiguous ticker candidates | 10,411 |
| Companyfacts files linked to a submissions CIK | 21,040 of 21,041 |
| Selected-form queue, December 17, 2025 through December 16, 2026 | 157,874 filings across 12,018 filers |
| All-form queue for the same window | 1,387,114 filings across 160,387 filers and 426 form labels |
| Rejected submission members and orphan filing jobs | 0 |

The unlinked facts CIK was 0001695562. WQEY mapped to both 0001738699 and 0002107968. Neither was silently assigned the symbol in the batch list.

A separate [118-job sample with accessions, hashes and warnings](edgar-sample.json) covered 28 each of 10-K, 10-Q and 8-K, 25 amended current reports and three each of DEF 14A, 20-F and 6-K. There were 63 parsed reports, 28 quarterly extractions, nine text-only outputs and 18 review cases. All 118 passed object verification after retry. [One oversized submission](https://www.sec.gov/Archives/edgar/data/107140/000162828026079649/0001628280-26-079649-index.json) required the primary and EX-10.1 fallback. These 118 sample results do not imply every queued body was fetched.

### Four-company cross-check

For the same one-year window, the all-form index and the watchlist filing export agreed on all 76 annual and current report accessions, including amendments. There were 10 for Apple, 28 for JPMorgan, 12 for Microsoft and 26 for Realty Income. Earlier annual filings account for the rest of the 121-document watchlist review. The one-year comparison does not establish complete historical coverage.

A second queue run fetched and rehashed all 12 quarterly reports and four definitive proxies for these issuers. The quarterly parser extracted 110 sections and 33,428 inline facts. Those counts include repeated contexts and do not imply that each value is suitable for screening. The proxies have text, links and available inline facts only. Neither queue sample changes the four incomplete screening decisions.

| Archive | SHA-256 |
|---|---|
| Submissions | `f75e8e000822498a5104b9c366e174cd5c4bedc2c688af8c677c369e54e8c5a3` |
| Companyfacts | `c24039826dcc538f3966436e0ae57c031b8073c03076ad8c43d0b72ee230c6ec` |
