# Live filing and specification review

**Decision status — incomplete for all four securities.** The sample covers AAPL, JPM, MSFT and O for the December 15, 2026 session. It uses the current [investment framework](FRAMEWORK.txt), question registry and policy. The [original build specification](https://github.com/lprior-repo/Stock-Screenings/blob/6ca0828ef442c7ee5766c84663bfe9d82924217b08511b8ce74ec8604bd14abe/docs/BUILD_SPEC.md#verification) is a historical checklist. The current code also has a revised Filter 4, a free SEC route and explicit networked screening commands. The historical spec’s paid-feed and refresh-only assumptions differ from those workflows.

## Follow-up review

The [case-by-case review](case-resolution.md) covers all 42 flagged filings and 19 financial discrepancies. It includes the expanded comparisons using standalone XBRL and accession details. The original run below provides the baseline.

## Original watchlist run

The initial watchlist captured 4 annual filings and 44 current reports. The extended capture added 44 original annual filings, one annual amendment and 28 current reports. All 121 indexed documents in scope parsed. A flagged document still requires review. The 8-K window starts 365 days before the session and includes both endpoints. Older annual reports may lack inline XBRL.

| Issuer and latest 10-K | Annual reports incl. amendments | Current reports incl. amendments | Flagged | Provider vs SEC matches | Differences | Unavailable |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [AAPL](https://www.sec.gov/Archives/edgar/data/320193/000032019326000026/aapl-20260926.htm) | 12 | 9 | 8 | 61 | 4 | 0 |
| [JPM](https://www.sec.gov/Archives/edgar/data/19617/000162828026008131/jpm-20251231.htm) | 12 | 27 | 16 | 30 | 10 | 25 |
| [MSFT](https://www.sec.gov/Archives/edgar/data/789019/000119312526323660/msft-20260630.htm) | 12 | 11 | 6 | 60 | 5 | 0 |
| [O](https://www.sec.gov/Archives/edgar/data/726728/000072672826000011/o-20251231.htm) | 13 | 25 | 12 | — | — | — |
| **Total** | **49** | **72** | **42** | **151** | **19** | **25** |

A dash means no provider rows were available. Each ticker links to its latest 10-K in this capture. All four latest annual filings passed the structural parser. Some sections incorporate other material by reference. For example, JPM’s Item 8 points to financial statements elsewhere. A recognized heading alone does not establish that every referenced page was captured.

The [42-document review queue](filing-review-queue.md) lists the original issues by accession. Nineteen documents lacked enough primary-text evidence to confirm the issuer and report date, 16 had a document-count mismatch, and seven disagreed with the index on Item 9.01. Categories can overlap. Older primary files often need their submission headers or separate XBRL files. Every parsed file hash, original source hash and selected section body hash was rechecked. The original [15-file regression sample](filing-validation.md) retained the same items, lines, facts, issues and alerts.

The annual figures cover 12 fiscal periods per issuer. The additional evidence raised exact matches between SEC Company Facts mappings and inline filing figures from 39 to 293 of 624 field comparisons. Both originate with the issuer. The remaining 331 comparisons were unavailable. A missing component, ambiguous context or unverified debt formula is insufficient for a comparison.

For the provider comparison, the provider supplied five annual periods for AAPL, JPM and MSFT. Of 195 checks, 151 matched exactly, 19 differed and 25 lacked comparable inputs. Fourteen differences involved total debt and five involved JPM revenue. For example, 2025 JPM revenue was $279.745 billion in the feed and $182.447 billion in the SEC mapping. Check which interest expenses each definition deducts. For debt, reconcile borrowings, finance leases and operating leases before using the aggregate. No provider annual rows were available for O, which also lacked an exact snapshot price. The earlier [accuracy review](accuracy-review.md) used a different financial basis before SEC access was configured.

## Verification checklist

| Requirement | Evidence and remaining work |
| --- | --- |
| Immutable inputs and offline replay | The supplement retains the parent’s financials and original receipts. Repeating the supplement on the complete snapshot issued no further filing requests. A fresh offline replay reproduced the saved result byte for byte. |
| Full constituent universe | Open. These are four selected securities. Index membership, multiple share classes and the market-wide denominator still need a separately verified roster. |
| Filing extraction target of 95% | All four members passed all five required extraction groups, 20 of 20. This measures section availability. It cannot establish population coverage or the correctness of every parsed section. |
| Ten independent reference companies | Open. The run lacked the ten attested reference cases. Automated agreement between two SEC representations cannot meet that requirement. |
| Filing completeness and restatements | All requested indexed documents were present. Continuous historical coverage remained unverified for all four issuers. Calendar gaps between submission files can include ordinary days without filings. The screen preserves that uncertainty. |
| Numeric boundaries, thresholds, monotonicity and splits | The tests in [numeric.rs](../tests/numeric.rs) and [filter4.rs](../tests/filter4.rs) cover negative earnings, zero and negative book value, zero shares, trigger equality, lower prices, split invariance and disagreement about corporate actions. Zero shares leave a missing valuation with a reason. |
| Missing fields and unsupported judgments | The [research tests](../tests/research.rs) and [acceptance workflow](../tests/acceptance.rs) exercise fabricated quotes, missing evidence and owner inputs. A missing field cannot become a reported zero. |
| Registry and research | The shipped registry matched the framework. There are 150 entries, including 101 marked answer-required. The run supplied no completed analyst or owner answers. Filter 6 remains conditional on the growth thesis. |
| Output size and command behavior | [CLI tests](../tests/cli.rs) cover the 60-line summary and 80-line explanation bounds, archived replay and missing receipts. The reports retain full supporting detail on disk. |

**Open decision gates.** Resolve filing and provider discrepancies, verify split and price evidence, obtain the missing primary data, run the verified roster and supply independent reference attestations. Research answers, portfolio context and the final owner judgment still require evidence. The screen returned a nonzero status under `--strict` after exporting the findings.

## Reproduce with your own store

Set `SEC_USER_AGENT` to your real name or organization and contact email in the process environment or a private, Git-ignored `keys.env` in the working directory. Live acquisition used the configured FMP feed, public checks and a previously captured AAPL market receipt. A new capture can see revised values. The following command omits the optional receipt. Supply `--receipt` with a matching local receipt ID to include it.

```sh
cargo build --locked --release --bin screener
target/release/screener screen --ticker AAPL,MSFT,JPM,O --as-of 2026-12-15 \
  --full-filings --strict --output-dir out/edgar-review
```

Use a new output directory. The full filing option accepts up to 25 securities and 1,000 indexed filing requests. It uses the frozen filing index, including separate amendments, and skips previously successful matching receipts. SEC requests made by this transport are spaced at least 205 ms apart within a process. Do not run multiple concurrent refreshes against the same service.

Inspect `report.md`, `summary.json`, `qualification.json` and `filings/index.json`. Parent acquisition gaps stay in the immutable history even after a supplement fills them. The per-issuer filing counts show the current coverage. To replay, keep the store and any linked market evidence, then use the run ID from the summary.

```sh
target/release/screener replay --run "$RUN" --output out/replayed.json
cmp out/edgar-review/run.json out/replayed.json
```
