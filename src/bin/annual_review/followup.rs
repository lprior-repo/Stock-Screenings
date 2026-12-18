//! Replay the accession-specific follow-up without changing candidate eligibility.
//! The reviewed excerpts are fixed inputs. Never apply a column choice, currency,
//! legal-entity interpretation or notice assessment to another filing.
use super::{BTreeMap, File, Path, Result};
use screener::{
    dossier::sections::render_document,
    model::{MAX_PAYLOAD_BYTES, sha256, validate_date, validate_hash},
};
use serde::Deserialize;
use std::io::{Read, Write};

const CUTOFF: &str = "2026-08-04";

#[derive(Deserialize)]
struct Pending {
    cik: String,
    accession: String,
    period: String,
    category: String,
    notice_urls: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Excerpt {
    accession: String,
    form: String,
    filed: String,
    report_date: String,
    url: String,
    sha256: String,
    line: usize,
    lines: Vec<String>,
}

impl Excerpt {
    fn validate(&self, cik: &str) -> Result<()> {
        validate_date(&self.filed)?;
        validate_date(&self.report_date)?;
        validate_hash(&self.sha256)?;
        let prefix = format!(
            "https://www.sec.gov/Archives/edgar/data/{}/{}/",
            cik.parse::<u64>()?,
            self.accession.replace('-', "")
        );
        if self.filed.as_str() > CUTOFF
            || self.report_date > self.filed
            || self.line == 0
            || self.lines.is_empty()
            || !self.url.starts_with(&prefix)
        {
            return Err(format!("invalid source {}", self.url).into());
        }
        Ok(())
    }

    fn verify_lines(&self, rendered: &[String]) -> Result<()> {
        let start = self.line.checked_sub(1).ok_or("invalid line")?;
        let end = start
            .checked_add(self.lines.len())
            .ok_or("range overflow")?;
        if rendered.get(start..end) != Some(self.lines.as_slice()) {
            return Err(format!("changed text {} at line {}", self.accession, self.line).into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assets {
    source: Excerpt,
    column: usize,
    currency: String,
    scale: i64,
}

// Only the reviewed integer rows are supported. Reject decimals, signs and
// malformed grouping rather than accidentally changing a value's magnitude.
fn amount(text: &str, column: usize) -> Result<i64> {
    let cell = text
        .split(|c: char| c.is_whitespace() || c == '|' || c == '$')
        .filter(|s| !s.is_empty())
        .nth(column)
        .ok_or("missing amount")?;
    if matches!(cell, "—" | "-") {
        return Ok(0);
    }
    let mut groups = cell.split(',');
    let first = groups.next().ok_or("empty cell")?;
    if first.is_empty()
        || (cell.contains(',') && first.len() > 3)
        || groups.any(|g| g.len() != 3)
        || !cell.chars().all(|c| c == ',' || c.is_ascii_digit())
    {
        return Err(format!("invalid amount {cell}").into());
    }
    Ok(cell.replace(',', "").parse()?)
}

impl Assets {
    fn at(&self, column: usize) -> Result<i64> {
        let text = self.source.lines.join(" ").to_ascii_lowercase();
        let row = text
            .strip_prefix("total assets")
            .ok_or("missing asset label")?;
        if !matches!(self.scale, 1 | 1000 | 1_000_000)
            || !matches!(self.currency.as_str(), "USD" | "EUR")
        {
            return Err("unexpected units".into());
        }
        amount(row, column)?
            .checked_mul(self.scale)
            .ok_or_else(|| "asset overflow".into())
    }

    fn value(&self) -> Result<i64> {
        self.at(self.column)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    cik: String,
    accession: String,
    period: String,
    mode: String,
    reason: String,
    annual: Option<Assets>,
    comparison: Option<Assets>,
    earlier_comparison: Option<Assets>,
    superseded: Option<Assets>,
    opinion: Option<Excerpt>,
    evidence: Vec<Excerpt>,
    notices: Vec<Excerpt>,
}

impl Case {
    fn excerpts(&self) -> impl Iterator<Item = &Excerpt> {
        self.evidence
            .iter()
            .chain(&self.notices)
            .chain(&self.opinion)
            .chain(
                self.annual
                    .iter()
                    .chain(&self.comparison)
                    .chain(&self.earlier_comparison)
                    .chain(&self.superseded)
                    .map(|a| &a.source),
            )
    }

    fn cell(&self, line: usize, label: &str, column: usize) -> Result<i64> {
        for source in &self.evidence {
            if let Some(text) = line
                .checked_sub(source.line)
                .and_then(|i| source.lines.get(i))
                && let Some(row) = text.strip_prefix(label)
            {
                return amount(row, column);
            }
        }
        Err(format!("missing evidence line {line}").into())
    }

    fn verify_face(&self, annual: &Assets) -> Result<()> {
        // HeartSciences dates conflict. Verify the printed face only.
        for column in 0..=1 {
            let sum = |rows: &[usize]| -> Result<i64> {
                rows.iter().try_fold(0_i64, |total, n| {
                    total
                        .checked_add(self.cell(*n, "", column)?)
                        .ok_or_else(|| "asset sum overflow".into())
                })
            };
            if sum(&[1390, 1392, 1394, 1396, 1398, 1400])? != self.cell(1402, "", column)?
                || sum(&[1402, 1404, 1406, 1408, 1410])? != annual.at(column)?
            {
                return Err("printed asset components disagree".into());
            }
        }
        Ok(())
    }

    // Deep Fission displays the sum of rounded line items. Comparing the
    // rounded grand total alone would produce a false discrepancy.
    fn verify_rounding(&self, a: &Assets, b: &Assets) -> Result<()> {
        let (mut exact, mut shown) = (0_i64, 0_i64);
        for (original, comparative) in [(2022, 186), (2026, 189), (2035, 198), (2038, 201)] {
            let dollars = self.cell(original, "", 0)?;
            let thousands = self.cell(comparative, "", 0)?;
            if dollars.checked_add(500).and_then(|n| n.checked_div(1000)) != Some(thousands) {
                return Err("individual comparative does not round".into());
            }
            exact = exact.checked_add(dollars).ok_or("annual overflow")?;
            shown = shown.checked_add(thousands).ok_or("comparative overflow")?;
        }
        if exact != a.value()? || shown.checked_mul(1000) != Some(b.value()?) {
            return Err("component totals disagree".into());
        }
        Ok(())
    }

    fn verify_delta(&self, delta: i64) -> Result<()> {
        let change = |old, new, scale| -> Result<i64> {
            i64::checked_sub(new, old)
                .and_then(|d| d.checked_mul(scale))
                .ok_or_else(|| "bridge overflow".into())
        };
        match self.mode.as_str() {
            "held_for_sale" => {
                let taxes = self.cell(1829, "Deferred income taxes", 1)?;
                let old = self.cell(274, "Total liabilities", 1)?;
                let new = self.cell(284, "Total liabilities", 1)?;
                if change(old, new, 1_000_000)? != delta || change(0, taxes, 1_000_000)? != delta {
                    return Err("held-for-sale change does not reconcile".into());
                }
            }
            "lease_difference" => {
                for (old, new, label) in [
                    (1586, 88, "Operating lease right of use assets"),
                    (1597, 98, "Current portion of operating lease liability"),
                    (1606, 104, "Total liabilities"),
                ] {
                    let new_label = if new == 104 {
                        "TOTAL LIABILITIES"
                    } else {
                        label
                    };
                    if change(
                        self.cell(old, label, 0)?,
                        self.cell(new, new_label, 1)?,
                        1000,
                    )? != delta
                    {
                        return Err("lease change does not reconcile".into());
                    }
                }
            }

            "predecessor" if delta == 0 => return Err("unexpected predecessor match".into()),
            "annual_only" | "replacement" | "dated_only" | "notice_after_amendment"
                if delta != 0 =>
            {
                return Err("comparative disagreement".into());
            }
            _ => {}
        }
        Ok(())
    }

    fn check(&self, pending: &Pending) -> Result<()> {
        let category = match self.mode.as_str() {
            "replacement" | "withdrawn" => "annual_period_named",
            "annual_only" | "component_rounding" | "notice_after_amendment" => "notice_scope",
            "dated_only" | "lease_difference" => "later_snapshot",
            "group_only" => "attribution",
            "unaudited" => "unaudited",
            "held_for_sale" | "context_conflict" | "currency_change" | "predecessor" => {
                "comparability"
            }
            _ => return Err("unknown finding".into()),
        };
        let expected: super::BTreeSet<_> = pending.notice_urls.split_whitespace().collect();
        let observed: super::BTreeSet<_> = self.notices.iter().map(|e| e.url.as_str()).collect();
        if category != pending.category
            || self.period != pending.period
            || !self
                .excerpts()
                .any(|e| e.accession == self.accession && e.report_date == self.period)
            || expected != observed
            || observed.len() != self.notices.len()
            || self
                .notices
                .iter()
                .any(|e| !matches!(e.form.as_str(), "8-K" | "8-K/A"))
        {
            return Err("case or notice mismatch".into());
        }
        for e in self.excerpts() {
            e.validate(&self.cik)?;
        }
        let Some(a) = &self.annual else {
            return match self.mode.as_str() {
                "group_only" | "withdrawn" | "unaudited" if self.comparison.is_none() => Ok(()),
                _ => Err("missing annual statement".into()),
            };
        };
        if a.source.report_date != self.period
            || !matches!(a.source.form.as_str(), "10-K" | "10-K/A")
            || a.column != 0
        {
            return Err("wrong annual period or column".into());
        }
        if !self.notices.is_empty() || self.mode == "context_conflict" {
            let opinion = self
                .opinion
                .as_ref()
                .ok_or("missing financial statement opinion")?;
            if opinion.accession != a.source.accession
                || !opinion
                    .lines
                    .join(" ")
                    .contains("present fairly, in all material respects")
            {
                return Err("opinion not tied to source".into());
            }
        }
        if self.mode == "context_conflict" {
            return self.verify_face(a);
        }
        let b = self.comparison.as_ref().ok_or("missing comparative")?;
        if b.column != 1
            || b.source.report_date <= self.period
            || b.source.accession == a.source.accession
        {
            return Err("wrong comparative period or column".into());
        }
        if self.mode == "replacement" && self.superseded.is_none() {
            return Err("no superseded statement".into());
        }
        if self.mode == "component_rounding" {
            self.verify_rounding(a, b)?;
        }
        if self.mode == "notice_after_amendment"
            && !(b.source.form == "10-Q/A"
                && self.notices.iter().any(|e| {
                    e.filed > b.source.filed && e.lines.join(" ").contains(&b.source.accession)
                }))
        {
            return Err("notice does not identify the corrective filing".into());
        }
        if let Some(old) = &self.superseded
            && (a.source.form != "10-K/A"
                || old.source.report_date != self.period
                || old.source.filed >= a.source.filed)
        {
            return Err("invalid replacement chronology".into());
        }
        if let Some(earlier) = &self.earlier_comparison {
            let expected = if self.mode == "predecessor" { b } else { a };
            if earlier.source.filed >= b.source.filed
                || earlier.source.report_date <= self.period
                || earlier.value()? != expected.value()?
            {
                return Err("unexpected earlier comparative".into());
            }
        }
        if self.mode == "currency_change" {
            if a.currency != "EUR" || b.currency != "USD" {
                return Err("currency change absent".into());
            }
        } else {
            if a.currency != b.currency {
                return Err("incompatible units".into());
            }
            self.verify_delta(
                b.value()?
                    .checked_sub(a.value()?)
                    .ok_or("difference overflow")?,
            )?;
        }
        Ok(())
    }
}

fn verify_raw(dir: &Path, sources: &[&Excerpt]) -> Result<()> {
    let first = sources.first().ok_or("missing source")?;
    let mut raw = Vec::new();
    File::open(dir.join(&first.accession))?
        .take(MAX_PAYLOAD_BYTES.saturating_add(1))
        .read_to_end(&mut raw)?;
    if u64::try_from(raw.len())? > MAX_PAYLOAD_BYTES || sha256(&raw) != first.sha256 {
        return Err(format!("changed primary {}", first.accession).into());
    }
    let (rendered, _) = render_document(std::str::from_utf8(&raw)?)?;
    for source in sources {
        source.verify_lines(&rendered)?;
    }
    Ok(())
}

fn pinned(dir: &Path, name: &str) -> Result<Vec<u8>> {
    let bytes = std::fs::read(dir.join(name))?;
    let expected = format!("{}  {name}", sha256(&bytes));
    if !include_str!("../../../docs/annual-reassessment.sha256")
        .lines()
        .any(|s| s == expected)
    {
        return Err(format!("unreviewed input {name}").into());
    }
    Ok(bytes)
}

fn report(dir: &Path, raw: Option<&Path>) -> Result<Vec<u8>> {
    #[derive(Deserialize)]
    struct Notice {
        cik: String,
        accession: String,
        filed: String,
        raw_sha256: String,
    }
    let mut notices = BTreeMap::new();
    for row in csv::Reader::from_reader(pinned(dir, "annual-notices.csv")?.as_slice())
        .deserialize::<Notice>()
    {
        let n = row?;
        if notices
            .insert((n.cik, n.accession), (n.filed, n.raw_sha256))
            .is_some()
        {
            return Err("duplicate notice".into());
        }
    }
    let mut pending = BTreeMap::new();
    for row in csv::Reader::from_reader(pinned(dir, "annual-unresolved.csv")?.as_slice())
        .deserialize::<Pending>()
    {
        let p = row?;
        if pending
            .insert((p.cik.clone(), p.accession.clone()), p)
            .is_some()
        {
            return Err("duplicate pending case".into());
        }
    }
    let cases = std::str::from_utf8(&pinned(dir, "annual-reassessment.jsonl")?)?
        .lines()
        .map(serde_json::from_str::<Case>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut sources = BTreeMap::<&str, Vec<&Excerpt>>::new();
    let mut out = csv::Writer::from_writer(Vec::new());
    out.write_record([
        "cik",
        "accession",
        "period",
        "category",
        "finding",
        "screen_eligible",
        "annual_source",
        "annual_currency",
        "annual_assets",
        "comparison_source",
        "comparison_currency",
        "comparative_assets",
        "original_assets",
        "original_prior_assets",
        "replacement_prior_assets",
        "reason",
    ])?;
    for case in &cases {
        let p = pending
            .remove(&(case.cik.clone(), case.accession.clone()))
            .ok_or("unexpected follow-up")?;
        case.check(&p)
            .map_err(|e| format!("{}: {e}", case.accession))?;
        for e in &case.notices {
            if !notices
                .get(&(case.cik.clone(), e.accession.clone()))
                .is_some_and(|(date, hash)| *date == e.filed && *hash == e.sha256)
            {
                return Err("unverified 4.02 source".into());
            }
        }
        for e in case.excerpts() {
            sources.entry(&e.accession).or_default().push(e);
        }
        let mut row = vec![
            case.cik.clone(),
            case.accession.clone(),
            case.period.clone(),
            p.category,
            case.mode.clone(),
            "false".to_owned(),
        ];
        for asset in [&case.annual, &case.comparison] {
            if let Some(a) = asset {
                row.extend([
                    a.source.url.clone(),
                    a.currency.clone(),
                    a.value()?.to_string(),
                ]);
            } else {
                row.extend([String::new(), String::new(), String::new()]);
            }
        }
        if let (Some(old), Some(new)) = (&case.superseded, &case.annual) {
            row.extend([
                old.value()?.to_string(),
                old.at(1)?.to_string(),
                new.at(1)?.to_string(),
            ]);
        } else {
            row.extend([String::new(), String::new(), String::new()]);
        }
        row.push(case.reason.clone());
        out.write_record(row)?;
    }
    if !pending.is_empty() {
        return Err("omitted cases".into());
    }
    for excerpts in sources.values() {
        let first = excerpts.first().ok_or("empty source")?;
        if excerpts.iter().any(|e| {
            e.sha256 != first.sha256
                || e.url != first.url
                || e.filed != first.filed
                || e.report_date != first.report_date
                || e.form != first.form
        }) {
            return Err("inconsistent document identity".into());
        }
        if let Some(path) = raw {
            verify_raw(path, excerpts)?;
        }
    }
    Ok(out.into_inner()?)
}

pub(super) fn run(dir: &Path, output: &Path, raw: Option<&Path>) -> Result<()> {
    let bytes = report(dir, raw)?;
    File::create_new(output)?.write_all(&bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn docs() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs")
    }

    #[test]
    fn every_pending_key_is_replayed_without_releasing_screening_inputs() -> Result<()> {
        let bytes = report(&docs(), None)?;
        let mut csv = csv::Reader::from_reader(bytes.as_slice());
        let mut seen = super::super::BTreeSet::new();
        for row in csv.records() {
            let record = row?;
            check_eq!(record.get(5), Some("false"));
            check!(seen.insert((
                record.get(0).ok_or("CIK")?.to_owned(),
                record.get(1).ok_or("accession")?.to_owned()
            )));
        }
        check_eq!(seen.len(), 44);
        check_eq!(
            bytes,
            std::fs::read(docs().join("annual-reassessment.csv"))?
        );
        Ok(())
    }

    #[test]
    fn rejects_malformed_numbers_and_unreviewed_units() -> Result<()> {
        for text in ["(12)", "1,00", "2.5", "-1", "+12", "1,234,", "1.0e7"] {
            check!(amount(text, 0).is_err(), "{text}");
        }
        let mut row = example("held_for_sale")?;
        let a = row.annual.as_mut().ok_or("missing annual")?;
        a.scale = 10;
        check!(a.value().is_err());
        a.scale = 1_000_000;
        a.source.lines = vec!["Total assets 9,223,372,036,854,775,807".into()];
        check!(a.value().is_err());
        Ok(())
    }

    fn example(mode: &str) -> Result<Case> {
        for line in include_str!("../../../docs/annual-reassessment.jsonl").lines() {
            let item: Case = serde_json::from_str(line)?;
            if item.mode == mode {
                return Ok(item);
            }
        }
        Err("missing reviewed example".into())
    }

    #[test]
    fn changed_source_ranges_dates_and_documents_fail_closed() -> Result<()> {
        let row = example("replacement")?;
        let mut e = row.opinion.ok_or("opinion")?;
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join(&e.accession), b"changed")?;
        check!(verify_raw(dir.path(), &[&e]).is_err());
        e.filed = "2026-08-05".into();
        check!(e.validate(&row.cik).is_err());
        e.line = 0;
        check!(e.verify_lines(&e.lines).is_err());
        e.line = 1;
        e.verify_lines(&e.lines)?;
        check!(e.verify_lines(&["other".into()]).is_err());
        Ok(())
    }

    #[test]
    fn component_and_liability_bridges_must_reconcile() -> Result<()> {
        let mut row = example("component_rounding")?;
        let a = row.annual.as_ref().ok_or("annual")?;
        let b = row.comparison.as_ref().ok_or("comparative")?;
        row.verify_rounding(a, b)?;
        let item = row
            .evidence
            .iter_mut()
            .find(|e| e.line == 182)
            .ok_or("comparative components")?;
        *item.lines.get_mut(4).ok_or("cash")? = "23,718".into();
        check!(
            row.verify_rounding(
                row.annual.as_ref().ok_or("annual")?,
                row.comparison.as_ref().ok_or("comparative")?
            )
            .is_err()
        );
        for (mode, delta) in [("held_for_sale", 32_000_000), ("lease_difference", 5000)] {
            let row = example(mode)?;
            row.verify_delta(delta)?;
            check!(row.verify_delta(0).is_err());
        }
        Ok(())
    }
}
