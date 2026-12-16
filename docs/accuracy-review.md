# Accuracy review

This review targeted false passes in filing interpretation, watchlist decisions and offline replay. The financial examples use the December 15, 2026 snapshot. They are observations about that dataset, not current prices or investment recommendations.

## What changed

| Test input | Prior result | Current result |
| --- | --- | --- |
| 8-K with Item 9.01 and an XML attachment but no readable exhibit | Strict parse passed | Flags missing exhibit. A separate test covers a broken local link alongside a readable exhibit. |
| Combined Items 2.02 and 4.02 followed by Item 8.01 | Only 8.01 appeared and strict parse passed | All three items appear. Strict mode flags the shared body for review. |
| Submission CIK disagrees with inline CIK, no caller-supplied CIK | Strict parse passed | Conflicting issuer identifiers require review. |
| Two different CIKs in inline cover facts | Strict parse passed | Flags conflicting issuers and checks SEC context identity. |
| Plain text with `Revenue < $50m.` above Item 4.02 | Parsing lost the following notice | Preserves 4.02. Structural parsing can succeed while screening blocks reliance on the statements. |
| Copy of Apple’s 10-K with only the cover year changed | Strict parse passed | Flags the disagreement with the XBRL context. |
| Copy of Apple’s 10-K with only the amendment flag changed | Strict parse passed | Flags a mismatch with the supplied form. |
| Saved watchlist with a linked AAPL receipt and the market archive removed from a test copy | Replay reported success | Replay names the missing receipt and fails before writing a verified result. |

The [15 original filings](filing-validation.md) retained identical selected items, visible lines, inline facts and alerts. All 15 yielded a report period and the issue counts were unchanged. The altered copies were local tests. The repository includes small synthetic regression cases.

For indexed filings, the screen compares the report date with the SEC index when supplied. A missing or unreadable recent 8-K cannot suppress an indexed non-reliance or material event warning. Item 4.02 calls for reconciliation with the affected statements and any restatement before relying on them. Unusual formats and joint filings can require manual review.

## Reading a real watchlist

The following counts are matched / conflicting / unavailable. A dash indicates that no provider arithmetic ran. The same provider can report a consistent set of numbers and still differ from a second publication.

| Ticker | Provider arithmetic | Nasdaq ratios | First action |
| --- | ---: | ---: | --- |
| AAPL | 40 / 0 / 0 | 32 / 0 / 0 | Check close precision. Twelve Data reported 327.67999 while the snapshot and EODHD reported 327.68. Nasdaq displayed 327.68. |
| JPM | 40 / 0 / 0 | 4 / 16 / 12 | Reconcile 2025 net margin inputs. The snapshot implied about 20.39% and Nasdaq about 33.91%. Check the revenue definition and reporting period before interpreting the gap. |
| MSFT | 40 / 0 / 0 | 32 / 0 / 0 | Recover two more annual periods and obtain filing evidence. |
| O | — | 0 / 0 / 32 | Recover the missing close and annual feed before interpreting ratios. |

All four remained data-incomplete. There were no ready decisions. The snapshot lacked EDGAR coverage because no SEC contact was configured. Three issuers had five feed years against a minimum of seven. Agreement on ratios alone cannot establish correct absolute amounts or independent sourcing. Nasdaq’s price adjustment basis remains unverified.

## Reproduce the controls

From the repository root, run the regression tests with the pinned toolchain.

```sh
cargo test --locked dossier::filing::tests
cargo test --locked screen_cmd::
cargo test --locked verified_public_close_must_reproduce_the_exact_value_and_scope
cargo test --locked --test cli replay_requires_linked_market_evidence
cargo test --locked
```

The CLI replay test creates a disposable store, checks byte equality, moves its market evidence away and verifies that replay fails. It never changes a user archive. Two live runs also reproduced byte for byte with their original stores intact.

Replay checks hashes and scope, reparses accepted Nasdaq close and annual figures, and recomputes linked market comparisons and blockers. It uses frozen filing and macro reviews. To apply updated filing rules to an old snapshot, create a new screen. Replaying a stored run cannot discover facts absent from the original evidence.

For live watchlists, an offline screen is useful for inspection but leaves public comparisons outstanding. Acceptance requires a replayable screen with public comparisons. Other universe workflows retain their own qualification rules.
