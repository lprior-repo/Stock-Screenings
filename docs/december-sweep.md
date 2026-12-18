# December filing audit

The SEC bulk submissions index contained **2,880 distinct accessions for 2,037 registrants** across six report labels, filed December 1–16, 2026 inclusive. The queue retained 2,912 issuer and accession pairs. Joint filings explain the higher row count. Selection used SEC filing dates and form labels, with no exchange or domicile filter.

All 2,912 rows produced an archived result. Three oversized submissions required partial capture and remain in review. Independent verification recomputed the raw and parsed object hashes, matched each derived document to its raw digest and form, and checked section body hashes where present. **421 issuer rows require review**, covering 395 distinct filings and 365 registrants. A successful hash check preserves the identity of the source bytes. It cannot establish that every financial assertion or exhibit is correct.

| Form | Issuer rows | Distinct filings | Parsed | Quarterly sections | Review |
|---|---:|---:|---:|---:|---:|
| 10-K | 62 | 62 | 53 | 0 | 9 |
| 10-K/A | 10 | 10 | 8 | 0 | 2 |
| 10-Q | 222 | 219 | 0 | 213 | 9 |
| 10-Q/A | 9 | 9 | 0 | 8 | 1 |
| 8-K | 2,532 | 2,503 | 2,163 | 0 | 369 |
| 8-K/A | 77 | 77 | 46 | 0 | 31 |
| All six | 2,912 | 2,880 | 2,270 | 221 | 421 |

The [review queue](december-review.jsonl) has one JSON record per flagged issuer and accession pair. Each includes the SEC source link, filing date, specific warnings and the two SHA-256 digests. The original filings and secret configuration stay outside Git. Rows can carry more than one warning.

The second pass recovered 13 current reports whose only warning came from a Boolean transformation. It also moved ten quarterly reports into review after checking their cover facts. These results are separate from the [four-company watchlist](case-resolution.md), which uses additional accession-level evidence.

## Most frequent warnings

| Warning | Issuer rows |
|---|---:|
| Item 9.01 present without embedded readable exhibits | 197 |
| cover period end lacks a matching XBRL context | 76 |
| index and primary text disagree on item 9.01 | 61 |
| cover CIK lacks a matching SEC context | 59 |
| inline issuer CIK mismatch | 43 |
| conflicting issuer CIKs in filing | 42 |
| submission issuer CIK mismatch | 29 |
| cover amendment flag unclear or inconsistent with form | 20 |

## Cases checked individually

- [Quest Resource, accession 0001193805-26-001582](https://www.sec.gov/Archives/edgar/data/1442236/000119380526001582/0001193805-26-001582-index.json) lists the HTML primary and the PDF as 8-K. The second file is a 21-page investor presentation labeled Exhibit 99.1 on its title page. The decoded embedded PDF and [standalone copy](https://www.sec.gov/Archives/edgar/data/1442236/000119380526001582/e665946_ex99-1.pdf) share digest `51a88971d4409c0e11841d2519188e264aa0b5bf48dee5fefddae0cba238006e`. Direct text extraction returned corrupted characters. Page rendering and OCR recovered a text derivative for all 21 pages. The exhibit remains in review.
- [Ferrellgas, accession 0001104659-26-136388](https://www.sec.gov/Archives/edgar/data/922358/000110465926136388/0001104659-26-136388-index.htm) contains four registrant CIKs. Each issuer row needs entity-specific attribution before using any amount.
- [Accession 0001193125-26-494134](https://www.sec.gov/Archives/edgar/data/1649744/000119312526494134/0001193125-26-494134-index.htm) wraps “THE” in an amendment flag with the registered fixed-false conversion. The transformed value agrees with the 10-Q form. The export preserves the displayed word and rule.
- [Accession 0001104659-26-134833](https://www.sec.gov/Archives/edgar/data/2053641/000110465926134833/0001104659-26-134833-index.htm) is a 10-Q/A with a literal false amendment flag. It stays in review.
- The [oversized Wiley report](https://www.sec.gov/Archives/edgar/data/107140/000162828026079649/0001628280-26-079649-index.json) has a separately fetched primary and EX-10.1. The partial capture remains marked for review.

## Reproduction

Use the [archive commands](national-filings.md#run-a-filing-window-and-keep-an-audit-trail) and the archive digests recorded in that document. Verification includes attempted records outside this slice if the same database also contains earlier work. Filter the manifest by the six labels and filing dates above. The rest of the annual index is outside this audit.
