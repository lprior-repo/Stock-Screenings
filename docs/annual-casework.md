# Decisions on the 419 open annual filings

**92 more rows passed and 327 remain blocked across 300 issuers.** A row identifies one CIK and accession. [All 419 decisions](annual-outcomes.csv) record the prior action, outcome, remaining evidence, source and next check. [The blocked rows](annual-holds.csv) put non-reliance and changed amounts first. Read CIKs as ten-character text.

Of the 92 passes, **71** passed the annual checks for screening and **21** permit only attributed facts. The [candidate list](annual-candidates.csv) now has 496 symbols for 487 issuers in 20 batches, up 48 symbols with none removed. Annual checks alone cannot establish that a stock passes the investment framework.

| Previous queue | Rows | Passed annual checks | Scoped facts only | Still held |
|---|---:|---:|---:|---:|
| Primary sections | 166 | 71 | 11 | 84 |
| Amendment contradictions | 127 | 0 | 0 | 127 |
| Other evidence | 57 | 0 | 2 | 55 |
| Joint reports | 48 | 0 | 4 | 44 |
| 8-K non-reliance | 16 | 0 | 0 | 16 |
| Cover identity | 5 | 0 | 4 | 1 |
| **Total** | **419** | **71** | **21** | **327** |

The [full replay](annual-decisions.jsonl) covers all 2,263 flagged rows from the [annual sweep](annual-sweep.md). All 854 prior passes held. The new totals are 755 annual passes, 191 scoped passes, 327 holds and 990 asset-backed rows requiring separate analysis. The [case evidence](annual-casework.jsonl) adds investigation results for the 419 previously open rows. These are checks against an archive labeled through December 16, 2026. They exclude the five unavailable primaries in the original sweep and do not cover every US company.

**Date limitation.** The workspace clock and archive extend beyond August 4, 2026. All 419 annual rows were filed by July 29, but 13 of 30 notices and 58 of 109 follow-up filings are dated after August 4. Thirteen annual rows have only later notices, eight with no other recorded blocker. The outcome and hold sheets show the notice dates. We retained the original archive and all its holds for reproducibility. Do not use this replay to infer what was known on August 4 or as a live watchlist. A point-in-time screen also needs contemporaneous index, company facts and market data.

## What the additional documents showed

### Original and amended financial statements

The investigation verified original-report links for all 153 amendments with registration histories in this queue, including all 127 disputed amendment flags. There are 147 distinct original accessions. The original headers agree with issuer, period, form, filing date, accession and Eastern acceptance time. Each original predates the amendment. Original inline cover checks matched separately for 148 rows. Five did not have a matching, readable original inline cover. The ledger distinguishes those checks. A verified link does not establish the accuracy of the amounts.

The [financial differences](annual-differences.csv) preserve both reported values, the economic period, the unit, the primary digest and both source URLs. For example, Ducommun reported a 2025 net loss of $33.938 million in the [original](https://www.sec.gov/Archives/edgar/data/30305/000162828026011952/dco-20251231.htm) and $37.353 million in the [amendment](https://www.sec.gov/Archives/edgar/data/30305/000162828026032536/dco-20251231.htm). Both losses appear in the printed statements.

- Across 153 amendment rows, 112 primaries contained no tagged US GAAP numeric values and nine lacked an inline document. The remaining 32 went through the amount comparison. Thirty had comparable amounts. Two had no comparable keys and their review sheets leave the difference count blank. The comparison matched 9,899 amounts exactly and identified 334 differences for nine issuers. Two FDCTECH accessions contain identical amended bytes. Deduplicating by CIK, amended digest, concept, period, unit and both amounts leaves 257 distinct differences. These can include precision changes, reclassifications or restatements.
- The comparison uses undimensioned SEC CIK contexts, exact periods, concept names, canonical units and checked decimal arithmetic. Ambiguous duplicate values, amendment-only keys and unavailable original inline evidence are recorded separately. An absent tag cannot be treated as zero or evidence of no change.
- Of the 127 false amendment flags, 100 amended primaries had no tagged GAAP amounts. Six of the other 27 showed changed comparable amounts. Two of the 127 also had the wrong XML document type. The archive and visible text establish that these are amendments. The contradictory XML remains on file and cannot silently replace original financials.

The [amendment scope review](annual-amendment-scope.csv) provides a primary topic and a hash of the cited line for each of the 127 contradictions. The topics are analyst annotations. Seventy involve Part III disclosures, 17 exhibits or certifications, 11 auditor reports and nine separate entities’ financial statements. Three filings had no clear purpose statement, so the sheet records only the form heading for those three. A topic does not exclude other changes.

One correction escaped the tagged comparison entirely. AMD’s [original MD&A](https://www.sec.gov/Archives/edgar/data/2488/000000248826000018/amd-20251227.htm) reported 31% shipment growth and 15% average selling price growth for Client processors. Its [amended MD&A](https://www.sec.gov/Archives/edgar/data/2488/000000248826000021/amd-20251227.htm) reports 15% and 31% respectively. Client revenue growth remained 51%. The new Rust comparison found this swap at rendered lines 696 and 124 across the two documents. It checks all 153 pairs for unique matching prose lines that differ only in unsigned percentages. It excludes tables, short lines, very long lines and ambiguous duplicates. Other changes in wording or amounts can escape this check.

### Non-reliance and later filings

All 30 [Item 4.02 notices](annual-notices.csv) remain linked to 32 annual rows across 28 issuers. We checked 109 [same-day or subsequent filings](annual-post-notice.csv) from the first notice per issuer through the snapshot, including 24 quarterly amendments, 17 annual amendments, 50 quarterly reports, 12 annual reports and six amended current reports. The original and follow-up groups overlap. Together they cover 255 distinct issuer and report pairs. The archive includes dates beyond August 4 as described above.

The follow-up date filter includes the day of a notice. The export records any error-correction cover text and actual document dates. A subsequent amendment might address another period or only add an exhibit. None automatically lifts a hold. Twenty rows have no other remaining blocker and 12 have additional problems.

### Financial statements without XBRL

The SEC identified 52 filings without XBRL, including nine amendments and three joint reports. One single-filer annual report concerned voting trust interests. We located [statement rows](annual-statement-locations.csv) in the other 39 using the exact primary digests and reviewed source lines. The Rust reader verifies the heading, date, year column, scale and amount syntax. The [printed comparisons](annual-printed.csv) retain the displayed scale. Where the statement prints separate liabilities and net assets, the evidence includes the components.

Thirty-seven pairs tied, including three with unaudited language in the heading. CS Diagnostics reported $499,485,555 of assets against $499,485,556 in liabilities and equity. ConectiSys printed dashes. The reader refuses to invent a number. A balanced pair supports a specific arithmetic check and cannot supply missing structured history.

For Willis Lease, the 198,295,181-byte [submission](https://www.sec.gov/Archives/edgar/data/1018164/000101816426000036/0001018164-26-000036.txt) exceeds the automated 64 MiB limit. A separate check matched its header and complete first document against the archived primary after removing the delivery script. The first 1,737,386 bytes of the submission hashed to `40debf7c261896712abd3e0d1431f9b0ca453c0caf2231fc6e882644a3e0ce4f`. Its [amendment](https://www.sec.gov/Archives/edgar/data/1018164/000101816426000041/wlfc-20251231.htm) states that it supplies omitted XBRL. The two original printed totals, each $3,936,315 thousand, agree with the amended print and both undimensioned USD tags at December 31, 2025. The automated decision retains its header-only limitation. The XML flag remains inconsistent and the original lacks tagged amounts for comparison.

### Damaged deliveries, joint issuers and sections

Two delivered HTML documents and their separately downloaded XML instances failed to parse. Their full SEC submissions contained intact originals. Recovery checks submission identity, the sequence-one document, the exact instance filename and the primary bytes, allowing the known delivery script and missing closing angle brackets. It parses the intact source without editing financial text. The ledger retains both delivery and recovery hashes. The SEC headers documented later filing-date changes. Acceptance minutes, one-day filing differences, period normalization and quarterly comparisons supported 573 scoped numeric matches. Neither issuer entered the watchlist through this recovery.

The joint checks isolate an undimensioned host only when the host’s own CIK and period agree in inline and extracted XML and its quarterly balances corroborate that scope. The remaining 43 joint holds include 13 filings with an asset-backed co-filer, 19 without a target cover, five without numeric facts in the cover scope, three numeric conflicts and three other issuer-mapping questions.

The section review preserves candidate headings and excerpts. Twelve filings had checked smaller-reporting-company evidence for a missing Item 1A. Eleven passed and one remained on non-reliance hold. Among the 80 outstanding primary-section cases, 69 have source excerpts, ten are amendments without numbered item boundaries, and one has a controls heading competing with a list of differences. The additional scope comparison matched 32,673 numeric observations on 60 held reports. That comparison does not waive a section or non-reliance hold.

## Reproduce and verify

Start with the [previous replay instructions](annual-recheck.md#replay-the-review) for the pinned archive, cache, indexes, ZIP digests and identified SEC contact. After caching the notices, run the following additional fetch before resolving. The fetch reuses verified objects. Individual source errors are logged and uncached failures can be retried.

```bash
"$tool" "$manifest" "$cache" fetch-related "$db" docs/annual-recheck.jsonl
```

Use the previous resolve command with new output paths `data/edgar/decisions.jsonl` and `data/edgar/candidates.csv`. Then generate the case evidence offline.

```bash
"$tool" "$manifest" "$cache" examine "$db" data/edgar/objects \
  docs/annual-recheck.jsonl data/edgar/decisions.jsonl \
  docs/annual-statement-locations.csv data/edgar/casework.jsonl
cargo test --locked --test annual_followup
```

Keep the prior decision file intact. The commands create new files, and a nonzero exit invalidates partial output. The CSV review sheets include analyst annotations and are derived from these ledgers. Large source archives and private configuration remain local.

The complete Rust suite passed 727 tests. Formatting and strict Clippy passed for the library, binaries and examples. All-targets Clippy still reports 695 pre-existing test diagnostics, unchanged by file and message. A separate audit reconstructed all candidate symbols, checked all 419 evidence records and 255 linked reports, verified 45,843 item hashes and 190 subsections, and checked 107,840 matching numeric observations in the main replay. Quarterly tables corroborated 1,620 dollar values on 206 rows. These free SEC products share issuer data, so matching representations cannot rule out an error in the original filing.
