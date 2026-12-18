# Annual filing audit

The [follow-up review](annual-review.md) reprocessed the 2,263 flagged rows. The totals below preserve the original audit.

**All 6,714 previously pending issuer and accession pairs were attempted.** They represent 6,457 distinct accessions and 6,087 registrants. The archive retained primary documents for 6,709 rows. Five primary URLs returned HTTP 404. Nothing in this batch remains pending.

These are the remaining 10-K, 10-K/A, 10-KT and 10-KT/A records from the December 17, 2025 through December 16, 2026 SEC snapshot. The selected filing dates run from December 17, 2025 through July 31, 2026. The 644 earlier annual jobs, including the earlier 404 for `0070000381-26-700013`, are outside these totals. A joint filing can represent several issuers.

| Form | Rows | No audit flags | Review | HTTP 404 |
|---|---:|---:|---:|---:|
| 10-K | 6,165 | 4,092 | 2,070 | 3 |
| 10-K/A | 537 | 347 | 189 | 1 |
| 10-KT | 11 | 7 | 3 | 1 |
| 10-KT/A | 1 | 0 | 1 | 0 |
| **Total** | **6,714** | **4,446** | **2,263** | **5** |

The [complete results file](annual-results.jsonl) has one JSON object per issuer row. Filter on `disposition` for the audit outcome. `state` preserves the archive result, `issues` lists parser warnings and `cross_checks` lists additional findings. A row with `disposition` equal to `parsed` passed the automated checks described here. The audit covers primary documents. It does not certify every amount, every exhibit or suitability for investment.

## Evidence checks

- Matched each original CIK and accession against the SEC Submissions snapshot, including form, filing date and primary filename. Recomputed SHA-256 for both bulk ZIPs against the indexed digests.
- Rehashed the original and parsed objects, checked their association and verified 141,331 extracted item headings, line ranges and body hashes across the issuer rows. All 205 joint accessions had consistent primary bytes across registrants.
- Compared 6,520 extracted period ends with SEC report dates. All agreed. The other 189 retrieved rows lack a comparable date and remain in review.
- Found Companyfacts observations for 5,517 rows by issuer and accession. Of those, 5,198 had at least one observation ending on the indexed report date. All 4,446 unflagged rows had matching observations by issuer and accession. For 201 of those amendments, none of the observations ended on the report date. Amendments can omit financial statements. Observation counts measure coverage. The audit did not compare individual financial values.
- The parser returned 4,458 rows without warnings and 2,251 in review. The independent checks moved 12 more rows into review in the results file. The 2,263 review rows cover 2,020 accessions across 2,106 registrants.

The full database verifier checked 10,217 stored results across all forms. It returned a nonzero status for six unresolved jobs, the five below and one from before this batch. SQLite’s `quick_check` passed. The results file SHA-256 is `55c6aafb3c712914d551473f09337aca2df4afbd04151857913e1b31f42b72e9`.

## Why 12 more rows need review

| Rows | Finding |
|---:|---|
| 7 | Inline facts were present without matching Companyfacts observations. The issuers were Korsana Biosciences, Mesabi Trust, Northann, Man AHL Diversified I, Empire District Bondco, RG&E Storm Funding and NYSEG Storm Funding. |
| 2 | Star Mountain Lower Middle-Market Capital and ZeroStack lacked an embedded CIK in their Companyfacts files. Those observations were excluded. |
| 2 | FDCTECH amendments `0001493152-26-027724` and `0001493152-26-027771` have identical primary bytes. Preserve both accessions and avoid counting the primary content twice. |
| 1 | Cooper-Standard Holdings `0001320461-26-000012` prints the fiscal year ended December 31, 2025. The extraction did not supply a structured report date. |

The most common parser warnings were an unverified issuer CIK on 1,024 rows, competing Item 8 sections on 305 and a CIK without a matching XBRL context on 249. These counts overlap. The SEC index alone cannot establish which registrant owns a figure in a joint filing.

Two amendments already in review also showed a form conflict. Submissions identifies United Bancorp `0001104659-26-031372` and TEG Overseas `0001999261-26-000013` as 10-K/A. Their inline document types and Companyfacts records say 10-K. Both remain flagged.

## Missing documents and recovery

The following primaries, their JSON and HTML filing indexes and their complete submission text URLs all returned HTTP 404. The results file records each request path. These names suggest test records. All five count as failures.

| SEC registrant | Accession | Primary |
|---|---|---|
| SWATTestCoRC-2 | `0001690710-26-800015` | `testingspecimen1.txt` |
| Test case1 | `0001317816-26-000428` | `test2.txt` |
| SWATTestCoFI-8 | `0001691927-26-800002` | `TSPReturns.txt` |
| N2-TST-418 | `0001684418-26-800030` | `cef01-20220331.htm` |
| Amin Test Co | `0001685252-25-800138` | `doc1-1.txt` |

Volkswagen Auto Lease Trust 2025-A returned HTTP 504 on the initial pass. A direct retry of `0001104659-26-035011` recovered the primary, which matched the co-registrant's digest. The filing remains in review.

Four threads shared a single request clock. No live rate limit occurred. Offline tests exercised repeated cooldowns, shared deadlines and automatic resumption. The [archive instructions](national-filings.md#resume-an-annual-filing-sweep) cover retries, limits and verification.
