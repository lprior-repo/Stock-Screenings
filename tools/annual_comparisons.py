"""Reproduce the frozen annual review's EDGAR index and comparative tables.

Run from the repository root with Python 3.11+. This reads archived SEC
responses. It never sends private configuration or submits trades.
"""
import argparse
import csv
import gzip
import hashlib
import json
import re
from decimal import Decimal
from zipfile import ZipFile
import subprocess
from pathlib import Path

DOCS = Path("docs")
CUTOFF = "2026-08-04"
ACCESSION = re.compile(r"[0-9]{10}-[0-9]{2}-[0-9]{6}")
NUMBER = re.compile(r"(?:[1-9][0-9]{0,2}(?:,[0-9]{3})+|0|[1-9][0-9]*)")


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read(name):
    with (DOCS / f"annual-{name}.csv").open(encoding="utf8", newline="") as f:
        return list(csv.DictReader(f))


def write(path, rows):
    with path.open("x", encoding="utf8", newline="") as f:
        writer = csv.DictWriter(f, rows[0].keys(), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def key(row):
    return row["cik"], row["accession"]


def history(directory, cik):
    check(re.fullmatch(r"[0-9]{10}", cik), "invalid CIK")
    raw = (directory / f"{cik}.json").read_bytes()
    data = json.loads(raw)
    check(str(data["cik"]).zfill(10) == cik, "wrong issuer")
    ix = data["filings"]["recent"]
    check(len(set(map(len, ix.values()))) == 1, "unequal submission arrays")
    records = {}
    for i, accession in enumerate(ix["accessionNumber"]):
        check(ACCESSION.fullmatch(accession) and accession not in records, accession)
        if ix["filingDate"][i] <= CUTOFF:
            records[accession] = {k: v[i] for k, v in ix.items()}
    return digest(raw), records


def filing_url(cik, accession, primary):
    return f"https://www.sec.gov/Archives/edgar/data/{int(cik)}/{accession.replace('-', '')}/{primary}"


def observe(directory, output, holds):
    histories = {}
    result = []
    for row in holds:
        cik, accession = key(row)
        if cik not in histories:
            histories[cik] = history(directory, cik)
        sha, recent = histories[cik]
        r = recent[accession]
        check((r["form"], r["filingDate"], r["reportDate"]) ==
              (row["form"], row["filed"], row["period"]), accession)
        check(filing_url(cik, accession, r["primaryDocument"]) == row["primary_url"], accession)
        original = row["original_accession"]
        if original:
            parent = recent[original]
            check(parent["form"] == "10-K" and parent["reportDate"] == r["reportDate"]
                  and parent["acceptanceDateTime"] < r["acceptanceDateTime"]
                  and filing_url(cik, original, parent["primaryDocument"]) == row["original_url"],
                  original)
        notices = sorted(a for a, s in recent.items() if s["form"] in ("8-K", "8-K/A")
                         and "4.02" in s["items"].split(",") and s["filingDate"] >= "2025-12-17")
        other = sorted(a for a, s in recent.items() if s["form"] == "10-K/A"
                       and s["reportDate"] == row["period"] and a != accession)
        result.append(dict(cik=cik, accession=accession, primary=r["primaryDocument"],
                           filed=r["filingDate"], period=r["reportDate"], form=r["form"],
                           original=original, other_amendments=" ".join(other),
                           notices=" ".join(notices), submissions_sha256=sha))
    write(output / "annual-history-check.csv", result)
    return histories


def line_amount(lines, number):
    # Reviewed layout is current period followed by comparative period.
    check(3 <= number <= len(lines), "outside transcript")
    line = lines[number - 1]
    if NUMBER.fullmatch(line):
        check(lines[number - 2] == "$" and NUMBER.fullmatch(lines[number - 3]),
              f"split column mismatch {number}")
        tokens = [line]
    else:
        tokens = [s.strip() for s in line.replace("\u200b", "").split("|")
                  if s.strip() and s.strip() != "$"]
        check(len(tokens) >= 2 and NUMBER.fullmatch(tokens[-2]), f"missing current amount {line}")
    check(NUMBER.fullmatch(tokens[-1]), f"invalid comparative amount {line}")
    return int(tokens[-1].replace(",", ""))


def rendered(args, file):
    # Always re-render source bytes with the same Rust reader as the annual archive.
    dest = args.output / "lines" / (file.name + ".json")
    if not dest.exists():
        subprocess.run([args.tool, "docs/annual-results.jsonl", args.output / "cache",
                        "render", file, dest], check=True)
    report = json.loads(dest.read_bytes())
    check(digest(file.read_bytes()) == report["sha256"], "render hash mismatch")
    return report["lines"]


def comparisons(args, histories):
    printed = {key(r): r for r in read("printed")}
    result = []
    seen = set()
    for loc in read("comparative-locations"):
        cik, a = key(loc)
        q = loc["comparison"]
        check((cik, a, q) not in seen, "duplicate comparison")
        seen.add((cik, a, q))
        s = histories[cik][1][q]
        annual = printed[cik, a]
        check(s["form"] in ("10-Q", "10-Q/A") and s["form"] == loc["form"]
              and s["primaryDocument"] == loc["primary"] and s["filingDate"] == loc["filed"]
              and s["filingDate"] > annual["filed"] and s["reportDate"] > annual["period"], q)
        raw = args.network / q
        check(digest(raw.read_bytes()) == loc["raw_hash"], "quarter hash mismatch")
        lines = rendered(args, raw)
        h, x, y = [int(loc[k]) for k in ("header", "assets", "financing")]
        check(0 < h < x < y <= len(lines) and y - h < 230, "statement bounds")
        title = " ".join(" ".join(lines[h-1:min(x-1, h+14)]).replace("|", " ")
                         .replace("\u200b", " ").lower().split())
        date = {"2025-12-31": "december 31", "2025-12-28": "december 28",
                "2025-10-31": "october 31"}[annual["period"]]
        check(date in title and "2025" in title and "2026" in title
              and title.index("2026") < title.index("2025"), f"wrong year order {q}")
        scale = 1000 if "thousand" in title else 1
        assets = line_amount(lines, x)
        financing = line_amount(lines, y)
        if loc["liabilities"]:
            n = int(loc["liabilities"])
            check(x < n < y, "liability row off statement")
            financing += line_amount(lines, n)
        check(assets == financing, f"quarter does not balance {q}")
        amount = int(annual["assets"])
        scope = "annual statement"
        if a in ("0001193125-26-131747", "0001193125-26-124117"):
            # Two IPOs have separate legal-parent and operating statements.
            # Read the second statement and preserve both figures.
            pos, left, right = ((2786, 2843, 2897) if cik == "0002080921" else (1611, 1639, 1675))
            doc = args.cache / (args.trace[cik, a]["parsed_hash"] + ".gz")
            data = gzip.decompress(doc.read_bytes())
            check(digest(data) == doc.stem, "annual transcript hash")
            annual_doc = json.loads(data)
            check(annual_doc["sha256"] == args.trace[cik, a]["raw_hash"], "primary mismatch")
            text = annual_doc["lines"]
            scope = text[pos-2] + " / " + text[pos-1]
            header = " ".join(text[pos-1:pos+5])
            check("in thousands" in header and "December 31" in header and "2025" in header, scope)
            values = [re.findall(r"[0-9][0-9,]*", text[n-1])[0] for n in (left, right)]
            check(values[0] == values[1], "operating totals disagree")
            amount = int(values[0].replace(",", ""))
            check(scale == 1000, "incorrect scale")
        else:
            check(int(annual["printed_scale"]) == scale, "incorrect scale")
        check(annual["equal"] == "True" and assets == amount, q)
        result.append(dict(cik=cik, accession=a, comparison=q, filed=s["filingDate"],
                           period=annual["period"], scope=scope, assets_usd=assets*scale,
                           financing_usd=financing*scale, annual_url=annual["url"],
                           comparative_url=filing_url(cik, q, s["primaryDocument"]),
                           source_sha256=loc["raw_hash"]))
    write(args.output / "annual-comparatives.csv", result)



def repeated_assets(args, histories):
    """Look for a later filing that changes the comparative balance, even
    when both representations of the original agree. Retain form conflicts.
    """
    result = []
    with ZipFile(args.companyfacts) as archive, (DOCS / "annual-balance-trace.jsonl").open() as f:
        for trace in map(json.loads, f):
            ci, accession = key(trace)
            evidence = trace["original_balance"] or {}
            compare = evidence.get("check") or {}
            amount = compare.get("matched_usd", {}).get("Assets")
            if amount is None:
                continue
            recent = histories[ci][1]
            original = evidence["accession"]
            filing = recent[original]
            raw = archive.read(f"CIK{ci}.json")
            check(digest(raw) == evidence["companyfacts"], ci)
            facts = json.loads(raw, parse_float=Decimal)
            grouped = {}
            for fact in facts["facts"]["us-gaap"]["Assets"]["units"]["USD"]:
                if (fact["form"] not in ("10-Q", "10-Q/A", "10-K/A")
                    or not filing["filingDate"] <= fact["filed"] <= CUTOFF
                    or fact["end"] != trace["period"] or "start" in fact):
                    continue
                pair = (fact["accn"], fact["form"], fact["filed"])
                grouped.setdefault(pair, set()).add(Decimal(fact["val"]))
            for (other, form, filed), numbers in grouped.items():
                registration = recent[other]
                identity = registration["form"] == form and registration["filingDate"] == filed
                result.append(dict(cik=ci, accession=accession, original=original,
                                   period=trace["period"], assets_usd=amount,
                                   comparison=other, form=registration["form"],
                                   filed=registration["filingDate"], facts_form=form,
                                   facts_filed=filed, identity=identity,
                                   reported_usd="|".join(str(n) for n in sorted(numbers)),
                                   matched=numbers == {Decimal(amount)},
                                   url=filing_url(ci, other, registration["primaryDocument"])))
    write(args.output / "annual-repeated-assets.csv", result)



def annual_lines(args, row):
    trace = args.trace[key(row)]
    data = gzip.decompress((args.cache / (trace["parsed_hash"] + ".gz")).read_bytes())
    check(digest(data) == trace["parsed_hash"], "annual transcript changed")
    annual = json.loads(data)
    check(annual["sha256"] == trace["raw_hash"], "annual identity changed")
    return annual["lines"]


def named_amount(lines, row, prefix):
    h = int(row[prefix + "_header"]) - 1
    i = int(row[prefix + "_assets_line"]) - 1
    column = int(row[prefix + "_column"]) - 1
    check(2 <= h < i < len(lines) and i-h <= 115, "invalid named statement")
    name = lines[h-2] if "partnership)" in lines[h-1].lower() else lines[h-1]
    def normalized(text):
        text = text.lower().replace("&", "and").replace("and subsidiaries", "")
        return re.sub("[^a-z0-9]", "", text)
    check(normalized(name) == normalized(row["issuer_heading"]), name)
    heading = " ".join(" ".join(lines[h:h+15]).replace("|", " ").replace("\u200b", "").split())[:150].lower()
    check("december 31" in heading and "2025" in heading, heading)
    other = "2024" if prefix == "annual" else "2026"
    check(column == int(other in heading and heading.index(other) < heading.index("2025")), heading)
    scale = 1000 if "keur" in heading or "thousand" in heading else 1000000 if "million" in heading else 1
    check(scale == int(row["scale"]), heading)
    check(lines[i].lower().startswith("total assets"), lines[i])
    text = " ".join(lines[i:i+5]).replace("\u200b", "").replace("|", " ")
    values = re.findall(r"(?<![(\d])(?:[\d,]+(?:\.\d+)?)(?![)\d])", text)
    token = values[column]
    check(re.fullmatch(r"(?:[1-9][0-9]{0,2}(?:,[0-9]{3})+|[0-9]+)(?:\.[0-9]+)?", token), text)
    return Decimal(token.replace(",", "")) * scale


def verify_supplements(args, histories):
    # Pin the source bytes before using any reviewed, one-based line numbers.
    cache = {}
    def raw(name, sha):
        path = args.network / name
        check(digest(path.read_bytes()) == sha, name)
        if name not in cache:
            cache[name] = rendered(args, path)
        return cache[name]

    for r in read("entity-assets"):
        ci, a = key(r)
        q = r["quarter_accession"]
        ix = histories[ci][1]
        check(ix[q]["form"] == "10-Q" and ix[a]["filingDate"] < ix[q]["filingDate"] == r["quarter_filed"]
              and ix[a]["reportDate"] == "2025-12-31", q)
        check(filing_url(ci, q, ix[q]["primaryDocument"]) == r["quarter_url"], q)
        quarter = raw(q, r["quarter_sha256"])
        check(named_amount(annual_lines(args, r), r, "annual") == Decimal(r["annual_total_assets"]), a)
        check(named_amount(quarter, r, "quarter") == Decimal(r["comparative_usd"]), q)

    for r in read("statement-pairs"):
        ci, _ = key(r)
        a, q = r["original"], r["comparison"]
        ix = histories[ci][1]
        check(ix[a]["form"] == "10-K" and ix[a]["reportDate"] == r["period"]
              and ix[q]["form"] == r["quarter_form"] and ix[q]["reportDate"] > r["period"]
              and ix[a]["filingDate"] < ix[q]["filingDate"] == r["quarter_filed"], a)
        check(filing_url(ci, q, ix[q]["primaryDocument"]) == r["quarter_url"], q)
        primary = raw(a, r["original_sha256"])
        if r["annual_sha256"] != r["original_sha256"]:
            check("Exhibit 13" in primary[1018] and r["annual_url"].endswith("/ubcp-20251231xex13.htm"), a)
            primary = raw("ubcp13", r["annual_sha256"])
        quarter = raw(q, r["quarter_sha256"])
        if r["quarter_form"] == "10-Q/A":
            check(" ".join(quarter[:6]) == r["cover"] and "Amendment No. 1" in r["cover"], q)
        amount = int(r["annual_total_assets"])
        scale = int(r["scale"])
        check(amount % scale == 0, a)
        for prefix, lines in (("annual", primary), ("quarter", quarter)):
            start = int(r[prefix + "_line"]) - 1
            text = r[prefix + "_text"]
            check(start >= 0 and any(" ".join(lines[start:start+n]) == text for n in range(1, 7)), a)
            values = re.findall(r"(?<![\d,])\d[\d,]*(?![\d,])", text)
            check(f"{amount//scale:,}" in values, text)

    for r in read("arithmetic"):
        lines = annual_lines(args, r)
        check(lines[int(r["lines"].split()[0])-1] == r["source_text"], key(r))
        check(sum(map(int, r["components"].split())) == int(r["annual_total_assets"]), key(r))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    for arg in ("network", "cache", "companyfacts", "output"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("--tool", default="target/release/annual-review")
    config = parser.parse_args()
    config.output.mkdir(exist_ok=False)
    for folder in ("cache", "lines"):
        (config.output / folder).mkdir()
    with (DOCS / "annual-decisions.jsonl").open() as f:
        config.trace = {key(d): d for d in map(json.loads, f)}
    index = observe(config.network, config.output, read("holds"))
    comparisons(config, index)
    verify_supplements(config, index)
    repeated_assets(config, index)
