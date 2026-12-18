# What the 327 annual filings support

All 327 [previous holds](annual-holds.csv) across 300 SEC registrants were reviewed. The [decision file](annual-dispositions.csv) gives one result for each CIK and accession. **No row authorizes unrestricted screening.** A usable historical balance does not resolve an amendment, establish audit quality or clear a stock for investment.

| Result | Rows | Permitted use |
| --- | ---: | --- |
| `limited` | 261 | Only the named statement, period, total assets and any expressly permitted citations or paired totals |
| `exclude` | 22 | Keep out of operating-company data. Follow the separate operating accession where supplied |
| `hold` | 31 | No amount released |
| `date_quarantine` | 13 | Only later notices appear in the snapshot. No amount released |

The 261 rows represent **250 distinct CIK and source-accession pairs across 248 registrants**. Repeated amendments are not additional observations. Keep CIKs as ten-character text. Use `asset_source_accession`, `period` and `statement_scope` together. Never add co-filers together. A reviewed original amount is not a value from the amendment.

The underlying archive extends to December 2026. This review limits new filing comparisons to August 4, 2026 and checks indexed Item 4.02 notices from December 17, 2025 through that date. The source population, earlier decisions and bulk files were selected using a later snapshot. Filtering the dates cannot undo selection bias or historical revisions. **Do not use this report for a point-in-time backtest.** The candidate list and the production screening gates are unchanged.

## Follow-up on all 44 cases

The [follow-up report](annual-reassessment.csv) covers all 44 rows across 40 registrants. The [evidence](annual-reassessment.jsonl) includes 185 excerpts from 109 primary documents filed by August 4, 2026. The documents comprise 42 annual reports, 15 annual amendments, 30 quarterly reports, five quarterly amendments and 17 non-reliance notices. A separate filing by the same company is corroboration from that issuer. It provides no independent assurance.

| Finding | Rows | What the evidence supports |
| --- | ---: | --- |
| Exact repeat of the selected annual asset total | 29 | Six rows use replacements, eleven concern notices scoped to other statements or periods, and twelve remain date-quarantined. These are 26 distinct source annual reports. |
| Difference traced to specific line items | 3 | Hartford, Deep Fission and Revium. Keep the originally published amounts and the later presentations separate. Revium remains date-quarantined. |
| Different reporting basis | 2 | Preserve the accounting predecessor and currency distinctions for Enzon and Sono. |
| Date conflict | 1 | Both printed HeartSciences totals add up. The inline dates still conflict with the face. |
| No separate audited balance for this registrant | 8 | Five group or co-issuer reports and three unaudited statements. No amounts assigned. |
| Reliance withdrawn | 1 | CS Diagnostics identified the $499.4 million intangible as improperly recognized. Management's preliminary conclusion supplies no replacement statement. |

The report records evidence for review. **All 44 remain ineligible for screening.** The original 327-row export stays frozen. An exact repeat establishes only the amount printed in a specified column. It cannot clear a notice, prove accuracy of other fields, or establish historical availability. Empty values mean unavailable. Amounts are in whole units of the stated currency. The original and replacement prior-year columns compare two presentations of the same preceding year.

### Corrections and differences

* Ducommun amended assets from $1,186,225,000 to $1,186,415,000. The previous year's comparative changed from $1,126,101,000 to $1,126,273,000. The May 12 quarter reproduces the revised balance.
* Both FDCTech June 8 amendments lead to the July 1 amendment. The amended quarter reproduces $64,051,886. The original was $63,771,196. Count this once. Stablecoin Development's unchanged $9,035,000 does not validate its restated warrant liability or losses.
* BestGofer's May 19 notice explicitly identifies the May 8 quarterly amendment and the $78,754 impairment. The amendment retains the November comparative of $116,477.
* Deep Fission's first quarter repeats $24,691,085 exactly. Rounding cash, prepayments, equipment and long-term prepayments individually to thousands removes $422, $154, $102 and $407 respectively. Those four rounded values sum to the June comparative of $24,690,000. Preserve the full-precision original.
* Revium's right-of-use asset moves from $119,000 to $124,000 and its current lease liability from $55,000 to $60,000. This accounts for the full $5,000 change on each side. The filings reviewed do not establish which measurement should supersede the other.
* Ameritek's 2024 amendment identifies the ZenaTech securities valuation correction. Its $16,207,378 asset total replaces $7,185,283 and repeats in the following annual comparative. It remains subject to the snapshot restriction.

## Original hold categories

The [44 original cases](annual-unresolved.csv) include the exact source, reason and evidence required. They comprise 31 holds and 13 date quarantines.

* **19** link to 17 distinct [Item 4.02 notices](annual-notices.csv) by the cutoff. Seven rows concern an annual period named in the notice. Twelve concern interim statements, cash flows or comparative years. A notice is not proof that every period is unreliable. A later filing alone does not establish remediation.
* **Five** lack standalone amounts for the precise registrant. The [entity evidence](annual-entity-routes.csv) records the reduced or combined disclosures. The same table identifies 13 servicing filings with alternative operating reports, six series, two asset-backed reports and one voting trust excluded from the operating-company route.
* **Three** have unaudited statements without corroborating later balances. Matching printed totals cannot establish independent assurance.
* **Four** have accounting, currency or date differences as described below.
* **Thirteen** have only post-cutoff notices. Those notices are quarantined and do not count as adverse events on August 4. A contemporaneous archive is needed for historical replay.

## Differences that change the result

| Filing | Evidence and decision |
| --- | --- |
| [Enzon](https://www.sec.gov/Archives/edgar/data/727510/000110465926054911/enzn-20260331x10q.htm) | The original $42.813 million became $402.142 million in both later comparatives. The Q1 filing describes the reverse recapitalization and identifies Enzon as the accounting acquiree. Do not splice the predecessor series. |
| [Hartford](https://www.sec.gov/Archives/edgar/data/874766/000087476626000060/hig-20260630.htm) | The annual filing and Q1 showed $85.997 billion. Q2 showed $86.029 billion for the same date. Note 17 shows $32 million of deferred tax liabilities held for sale. Total liabilities rose from $67.018 billion to $67.050 billion, matching the full change in assets. Retain the original and recast presentations separately. |
| [HeartSciences](https://www.sec.gov/Archives/edgar/data/1468492/000143774926024337/hscs20260430_10k.htm) | Printed assets of $5,262,673 at April 30, 2026 were tagged to June 30. The prior April 30 amount of $4,222,909 was tagged to December 31. Require corrected periods. |
| [Sono Group](https://www.sec.gov/Archives/edgar/data/1840416/000117184326003535/sev20260331_10q.htm) | The 10-Q describes a reporting-currency change. €1.424 million translates to approximately $1.671 million at the December 31 [Federal Reserve H.10](https://www.federalreserve.gov/releases/h10/20260105/) rate of 1.1736. The [ECB fixing](https://data-api.ecb.europa.eu/service/data/EXR/D.USD.EUR.SP00.A?startPeriod=2025-12-31&endPeriod=2025-12-31&format=csvdata) was 1.1750. Preserve both original units. Neither rate proves the company's exact method. |

## Evidence behind the decisions

1. [Submissions](annual-history-check.csv) confirms form, date, period and primary document for 172 annual reports and 155 amendments, including 152 links to original filings. [The balance trace](annual-balance-trace.jsonl) checks the original inline facts against SEC Companyfacts by CIK, accession, form, filing date, instant, USD unit and concept. Across the queue 18,436 tag matches include repeated originals. On 224 rows assets tied without disputed comparable keys. These are related SEC data sources, not independent audits.
2. [Repeated assets](annual-repeated-assets.csv) records 329 comparisons across 211 rows, including 17 changed values and two form conflicts. The actual covers for Stagewise and JFB identify quarterly amendments. Both printed figures agree with the originals. Keep the erroneous Companyfacts form out of further use.
3. [Quarterly comparisons](annual-comparatives.csv) and [line locations](annual-comparative-locations.csv) pair both sides of 33 statements with 38 quarterly comparisons. ARKO Petroleum and SOLV Energy each have separate parent and operating statements. [Named entities](annual-entity-assets.csv) adds 32 comparisons across 21 filings including the Sono hold. [Fifteen additional statement pairs](annual-statement-pairs.csv) record amounts, scale, citations and hashes. United Bancorp's [Exhibit 13](https://www.sec.gov/Archives/edgar/data/731653/000110465926030899/ubcp-20251231xex13.htm) shows $857.445 million at year-end. The $828.079 million average must not replace it.
4. [Arithmetic checks](annual-arithmetic.csv) cover two named statements with auditor opinions and two explicit zero-asset disclosures. The latter require narrative support and offsetting liabilities and deficits. Never treat a dash alone as zero or use zero assets as a denominator.
5. [Section reviews](annual-section-review.csv) bind reviewed boundaries to the exact raw document, primary, transcript, form and warning. There are 192 distinct document and warning pairs, 179 resolved. Repeated co-filers account for 185 resolved occurrences. Optional blank items remain unknown. Unresolved Item 9A or malformed inline disclosures stay blocked even when a separate balance is usable.

The export's `original_tag_component_gap_usd` is original matched Assets less Liabilities less StockholdersEquity. Across the limited rows, 99 differences are zero, 62 are nonzero and 100 lack one or more tags. A blank is unknown. Parent equity may omit other interests, including redeemable shares. Do not infer the cause of a difference or use these components to reconstruct a ratio. A verified printed amount does not validate unrelated tags.

## Replay

Run from the repository root using a fresh output path. The Rust command verifies the [input hashes](annual-review-inputs.sha256), checks the full queue and refuses unexpected evidence. This is a reproducible review of these exact documents. Changed filings need a new review.

```sh
cargo build --locked --bin annual-review
work=$(mktemp -d)
target/debug/annual-review docs/annual-results.jsonl "$work/cache" dispositions docs "$work/decisions.csv"
cmp docs/annual-dispositions.csv "$work/decisions.csv"
target/debug/annual-review docs/annual-results.jsonl "$work/cache" followup docs "$work/followup.csv"
cmp docs/annual-reassessment.csv "$work/followup.csv"
cargo test --locked --bin annual-review
```

The follow-up command verifies the [pinned inputs](annual-reassessment.sha256), checks one-to-one coverage of the pending queue, checks notice identities and dates, and recomputes the amounts from the selected excerpts. Period interpretation, unit selection, amendment scope and legal entity attribution are reviewed inputs. To also verify the 109 original primary documents, append `--responses "$responses"` to the follow-up command with a fresh output path. Each raw primary document must be named by its dashed accession without an extension. The command checks SHA-256 before rendering each document, then checks every cited line. The large raw responses are outside Git.

Recomputing the original source checks also requires the original national object directory, annual parsed cache, archived Companyfacts ZIP and downloaded SEC responses. These large inputs are not committed. The [archive instructions](national-filings.md) explain collection. For the [comparison tool](../tools/annual_comparisons.py), store SEC Submissions JSON as ten-digit CIK plus `.json`, primary bytes under the dashed accession, and United Bancorp's exhibit as `ubcp13`. The tool verifies reviewed source locations and regenerates the history, comparative and repeated-asset tables. Reviewed excerpts and interpretations are curated inputs. A live SEC refresh may differ.

```sh
target/debug/annual-review docs/annual-results.jsonl "$cache" trace "$objects" \
  docs/annual-decisions.jsonl docs/annual-casework.jsonl "$facts" \
  c24039826dcc538f3966436e0ae57c031b8073c03076ad8c43d0b72ee230c6ec "$work/trace.jsonl"
cmp docs/annual-balance-trace.jsonl "$work/trace.jsonl"
python3 tools/annual_comparisons.py "$responses" "$cache" "$facts" "$work/check" --tool target/debug/annual-review
for file in annual-history-check.csv annual-comparatives.csv annual-repeated-assets.csv
do
  cmp "docs/$file" "$work/check/$file" || exit 1
done
```

### Engineering checks

The Rust review used `references/nasa-jpl-standards.md`, `references/runtime-performance-architecture.md`, `references/zero-cost-abstractions.md` and `references/latency-throughput-playbook.md` from the Holzman Rust skill. The implementation uses checked decimal arithmetic and preserves the source bytes separately. No performance waiver or speed claim applies. The test suite uses [fallible assertions](../tests/support/checks.rs) for functions returning a Result. Fixture access, equality and failure diagnostics are tested directly. Run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked` from the repository root.
