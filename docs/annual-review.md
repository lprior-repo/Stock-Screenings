# Annual review follow-up

**Historical results only.** The original watchlist predates mandatory Item 4.02 checks. Regenerate the list with the current resolver before use. The [latest review](annual-reconciliation.md) explains remaining restrictions and the archive dates.

The [next review](annual-followup.md) rechecks every open case using additional SEC evidence. The results below preserve the earlier decisions used to select that evidence.

We reprocessed **all 2,263 review rows** from the [annual audit](annual-sweep.md). The rows span 2,020 distinct accessions. Every accession now has an SEC filing detail. One gateway timeout cleared on retry. The five unavailable primary documents from the earlier sweep were outside this queue.

| Result | Issuer rows | Accessions | Treatment |
|---|---:|---:|---|
| Resolved | 444 | 444 | Passed the revised filing checks |
| Asset-backed | 990 | 880 | SEC SIC 6189 in both records. Keep separate from operating stocks |
| Joint filing | 224 | 103 | Assign facts to the correct registrant before using them |
| Other review | 605 | 605 | Retain the specific disclosure or data gap |

The [per-row results](annual-review.jsonl) preserve every original and revised parse hash, the raw hash, the SEC detail hash, the primary URL, the remaining warnings and the next check. Use the CIK and accession together to join a row to [the original results](annual-results.jsonl). The original SQLite queue and source objects remain unchanged. Classifying a filing as asset-backed does not clear its parser warnings.

## Evidence and remaining checks

The first pass cleared 396 rows. After checking more examples we fixed additional XBRL namespace handling and distinguished short Item 8 references from the actual statements. The second pass cleared 48 more. The parser now handles explicit date continuations, combined business and property headings, financial statement page numbers and subparts of an item. It records matched Item 8 pointers on the selected item's `reference_lines`. Competing substantive disclosures still trigger review.

Across all rows we verified 45,621 item headings, ranges and body hashes. The follow-up removed 825 individual warnings and exposed 19 new warnings, including previously missed competing headings. A missing or ambiguous continuation cannot establish a report date. Conflicting amendment flags remain visible even when the SEC filing detail identifies an amendment.

The 829 remaining review rows span 782 registrants. Each row receives a primary action. More than one warning may apply.

| Primary check | Rows |
|---|---:|
| Inspect primary headings, text or missing disclosures | 397 |
| Attribute facts to the registrant in a joint filing | 224 |
| Reconcile amendment status and document type | 127 |
| Check cover identity or XBRL context | 61 |
| Reconcile external evidence | 18 |
| Verify reporting period | 2 |

Inspect the queue with the following command.

```sh
jq -c 'select(.status == "review" or .status == "joint_review") |
  {cik, accession, action, primary_url, issues, holds}' docs/annual-review.jsonl
```

## Reproduce the follow-up

Run from the repository root against the original snapshot and object store described in the [archive instructions](national-filings.md). Use an identified SEC client. The first command after compilation downloads one detail per distinct accession and reuses cached details after verifying their hashes. Repeat it to retry any failed fetches. The second command runs offline and requires fresh output paths.

```sh
cargo build --release --locked --bin annual-review --bin screener
review=target/release/annual-review
queue=docs/annual-results.jsonl
cache=data/edgar/annual-review
"$review" "$queue" "$cache" fetch --workers 4
"$review" "$queue" "$cache" resolve data/edgar/year.db data/edgar/objects \
  data/edgar/decisions.jsonl --watchlist data/edgar/candidates.csv
```

The input is the original annual audit manifest, including the indexed period, original warnings and Companyfacts coverage fields. The resolver checks both original hashes against the archived job, reparses the primary, and stores the revised report under its digest in the review cache. It checks the filing date, period, form, primary filename, withdrawal status, filer count and CIK membership. A missing or mismatched filing detail produces an `unverified` row, a nonzero exit and no watchlist. Treat partial output after an error as incomplete.

Every resolve pass checks the archived 8-K and 8-K/A item index for each issuer, including when `--corroborate` is omitted. An indexed Item 4.02 blocks all of that issuer’s candidates pending review. An uncached notice has a source URL and null body hashes. Run `fetch-notices` to obtain the text. Missing or unreadable text cannot clear the issuer. A digest mismatch still stops the run.

## Check the export

In a replay of all 2,263 rows with only the primary documents and SEC filing details cached, the index identified 30 distinct notices affecting 32 rows. No affected issuer appeared in the 491-symbol export, including BURU, CNTY and ROLR. Every exported symbol also appeared in the [496-symbol review with supplemental evidence](annual-candidates.csv). Both runs use the archive through December 2026. Neither represents a historical screen as of August 4, 2026.

## Use the candidates

The [original screening batches](annual-review-watchlist.csv) contained 270 symbols from 267 issuers in 11 lines. Each symbol must appear beside a common or ordinary share title in the same XBRL context, with a matching SEC issuer and reporting period. It must also map to exactly one CIK in the snapshot. An issuer needs a resolved 10-K in this review and no outstanding annual job in the archive. An amendment or transition report alone cannot add an issuer. The `equity_symbols` field records the cover matches before the archive-wide checks.

Run the first newly generated batch only after the resolver succeeds. Use a new output directory.

```sh
target/release/screener screen --free-sec \
  --ticker "$(head -n 1 data/edgar/candidates.csv)" \
  --output-dir out/annual-review-01
```

This export covers newly resolved reports only. A symbol is a candidate for fresh screening. The checks do not establish current tradability, investment eligibility, or the accuracy of every financial amount.
