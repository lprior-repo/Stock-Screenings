# Annual filing evidence review

**Superseded by the [annual recheck and 8-K holds](annual-recheck.md).** The historical watchlist below predates mandatory Item 4.02 checks. Regenerate candidates with the current resolver before screening. This record preserves the input to that review.

We rechecked **2,263 issuer and accession pairs**, including the entire [prior open queue](annual-review.md) of 829 rows. **312 more rows passed**. All 444 previous passes held.

| Outcome | Rows | Treatment |
|---|---:|---|
| Single-filer checks passed | 618 | 174 new passes. Only qualifying 10-K share classes can enter the watchlist |
| Joint checks passed for this registrant | 138 | Use only the verified subset of facts. Excluded from the watchlist |
| Still open | 517 | 486 registrants across 486 distinct accessions |
| Asset-backed | 990 | Separate analysis for SIC 6189. Excluded from the operating-company screen |

**756 rows passed in total.** The [screening batches](annual-followup-watchlist.csv) contain 395 common or ordinary share symbols from 387 registrants, up 125 symbols. All 270 earlier candidates remain. A symbol and qualifying share title must appear in the same issuer and period context. The archive must map the ticker to exactly one issuer and contain no unresolved annual job for that issuer.

## Open cases

The [open queue](annual-open.csv) links each primary and supporting document. Treat CIKs as ten-character text. The [complete decision file](annual-followup.jsonl) preserves hashes, checks, unresolved evidence and the next action for every row. The primary actions below are mutually exclusive. Individual warnings can overlap.

| Next check | Rows |
|---|---:|
| Inspect competing headings, missing items or empty sections | 261 |
| Reconcile the amendment flag and reported form | 127 |
| Resolve missing or inconsistent financial or filing evidence | 61 |
| Identify which registrant owns the reported facts | 55 |
| Verify the cover and issuer identity | 13 |

All 127 amendment cases have a false amendment flag in the SEC XML. Two also report a plain 10-K as the document type. The extracted instances for `0001477932-26-001755` and `0001193125-26-132193` contain malformed closing tags. Two XML parsers rejected them. Both rows remain blocked. Compared with the previous parse, 663 individual warnings disappeared and 9 new warnings surfaced. Corroboration addressed 555 more warnings, which remain visible in the parser output. A row can have several warnings, so these counts do not measure cleared rows.

## What changed

* The parser cleared 172 primary-document cases and 2 reporting dates. We verified 45,853 item headings, ranges and hashes plus 22 separately located Item 15 subsections.
* Of 224 open joint rows, 169 passed issuer attribution. We compared 87,906 numeric fact occurrences, including 36,320 ending on the report date. These counts include repeated disclosures. Of the attributed rows, 31 still have other blockers.
* The quarterly tables confirmed 1,321 period-end balances across 166 issuer rows. Among the 138 joint passes, 83 used this evidence for a subsidiary without Companyfacts coverage. No joint filing contributes a ticker.
* For example, [Cleco Power](https://www.sec.gov/Archives/edgar/data/18672/000108981926000002/0001089819-26-000002-index.htm) is identified by its legal-entity member inside a shared filing. Its assets and liabilities plus equity both equal $5,925,672,000. The check also matches current assets, current liabilities, cash and net property. The parent company's consolidated balance sheet is excluded.

## Evidence rules

* The [original audit](annual-results.jsonl) identifies each issuer and accession. The [previous decisions](annual-review.jsonl) select supplements. The resolver rejects a missing row, duplicate key, changed primary hash or unknown status in that input. It rechecks the original archive and matches the SEC filing detail, primary, form, reporting period, filing date and registrants. The source archive stays unchanged.
* The 708 accessions include 656 extracted XML instances, 51 complete submissions and one header. Co-registrants share evidence, including 12 additional asset-backed rows. The 708 records have 706 distinct hashes. Two pairs of accessions share identical XML and remain blocked. EDGAR XML, the inline filing and the SEC quarterly tables share the same underlying disclosure. Agreement checks extraction and assignment, with no independent assurance of economic truth.
* The parser recognizes continued headings, cross-references, split titles, explicit shared proxy notices, narrowly defined omissions and separately located Item 15 appendices. It keeps competing substantive disclosures in review. Source line numbers start at one. Each SHA-256 covers the body after the heading through the inclusive end line, joined with line feeds. Subsections have their own ranges and digests.
* For a complete submission, the header and first document must match the accession, SEC issuer, filing date, form, period, sequence and filename. The primary text must match after trimming the wrapper and any recognized EDGAR delivery script. This can establish the issuer of a single-filer report while missing financial evidence still blocks it. The 198,295,181-byte Willis Lease Finance submission exceeds the 64 MiB document limit. Its header alone cannot establish the primary text.
* Every joint assignment requires the same complete, unambiguous CIK mapping in the inline filing and extracted instance. Only undimensioned host contexts or the named subsidiary's sole legal-entity dimension qualify. Typed and segment contexts are excluded. The scoped XML contains DEI and US GAAP facts. The comparison covers non-nil numeric US GAAP facts with units. Inline and XML sets must match on concept, context, unit, decimal amount and reported precision in both directions. Distinct rounded values must agree strictly within half of the coarser reporting unit. At least one match must end on the report date.
* The [SEC quarterly dataset](https://www.sec.gov/files/dera/data/financial-statement-data-sets/2026q1.zip) adds a separate check of the exact filer set, host, dates, form and instance name. For a subsidiary, the co-registrant and sole legal-entity segment must both match its member. The check compares up to 11 period-end US GAAP dollar balances, including assets, liabilities plus equity, cash, current balances, debt, receivables, property and retained earnings. Each quarterly amount must equal the most precise reported amount. Coarser duplicates must agree with that amount at their stated precision. The check requires at least three unambiguous matches, equal assets and liabilities plus equity, and no disputed comparison. This is a comparison of specific balances. It does not validate every line in the financial statements. The reported values are in `quarterly.matched_usd`. A missing Companyfacts observation can be covered this way only for a proven subsidiary 10-K. The original gaps remain in `companyfacts_gaps`. A source disagreement always blocks clearance.
* `issues` retains the current parser warnings, `remaining_issues` shows which still require work after corroboration, and `holds` records the other blockers. `removed_warnings` compares against the original annual audit. Use the pair of CIK and accession to compare versions. Only use a cached `scoped_hash` for a resolved row with `attributed=true`. The existence of a hash alone is insufficient.

## Reproduce the replay

Start from the original [annual archive](national-filings.md) and run from the repository root with an identified `SEC_USER_AGENT` in the environment. Keep the snapshot, object store and review cache local. A new SEC download can differ from this snapshot. Verify any changed source before adopting its digest. The ZIP digest below pins the version used here.

```sh
set -eu
cargo build --locked --release --bin annual-review
tool=target/release/annual-review
manifest=docs/annual-results.jsonl
prior=docs/annual-review.jsonl
cache=data/edgar/annual-review
"$tool" "$manifest" "$cache" fetch --workers 4
"$tool" "$manifest" "$cache" fetch --workers 4 --supplement "$prior"
curl --fail --location --user-agent "$SEC_USER_AGENT" \
  https://www.sec.gov/files/dera/data/financial-statement-data-sets/2026q1.zip \
  --output "$cache/2026q1.zip"
"$tool" "$manifest" "$cache" resolve data/edgar/year.db data/edgar/objects \
  data/edgar/followup.jsonl --watchlist data/edgar/followup.csv \
  --require-supplement "$prior" --statements "$cache/2026q1.zip" \
  --statements-sha256 d18c01c615da8f5cd46273b0dacaeee5b1163f4089171da0f84153a5f3c362f6
```

Fetch reuses hash-verified downloads. Repeating it retries uncached failures. Resolution runs offline and needs new output paths. Treat partial output after an error as incomplete. The reviewed scope excludes the five primary documents that returned 404 during the earlier sweep. The watchlist is an input to fresh market and filing checks. It does not establish eligibility or investment merit.

## Verification

The Rust test suite passed 700 tests. Run `cargo test --locked --test annual_followup` to verify the committed review and watchlist without the source archive. Formatting and strict Clippy passed for the library, binaries and examples. All-targets Clippy still reports the same 695 test-code errors by file and message as before this change. A separate audit recomputed section and evidence hashes, checked entity scopes and numeric matches, reread the SEC quarterly ZIP, and reconstructed the watchlist.

| Output | SHA-256 |
|---|---|
| Decisions | `983b97a25f80b57d78345b3199670f6b4f7bffc49968c1c020165905f9ea6114` |
| Open rows | `4b0fbb5369a8b4f514824ca3bb46331d6bb93c44954118540fcfccd4d4d00851` |
| Watchlist | `9795257966eab63e04420d5411e04d96e5500c463a8e80237bea1003f1aa68c7` |
