//! Reproduce reviewed line references in non-XBRL statements. A tie of
//! displayed figures is a narrow arithmetic check, never an audit opinion.
use super::{BTreeMap, Path, Result, Row, related::quote};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::OnceLock;

#[derive(Deserialize)]
pub(super) struct Location {
    cik: String,
    accession: String,
    raw_hash: String,
    period: String,
    header: usize,
    assets: usize,
    financing: usize,
    liabilities: Option<usize>,
    column: usize,
    scale: u64,
}
pub(super) fn load(path: &Path) -> Result<BTreeMap<(String, String), Location>> {
    let mut out = BTreeMap::new();
    for line in csv::Reader::from_path(path)?.deserialize::<Location>() {
        let l = line?;
        if out
            .insert((l.cik.clone(), l.accession.clone()), l)
            .is_some()
        {
            return Err("duplicate statement location".into());
        }
    }
    Ok(out)
}
fn text(v: &str) -> String {
    v.replace(['|', '\u{200b}'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn amount(lines: &[String], number: usize, column: usize) -> Result<(u64, Value)> {
    let start = number.checked_sub(1).ok_or("line numbers start at one")?;
    let range = lines.get(start..).ok_or("line out of bounds")?;
    static MONEY: OnceLock<ResultRegex> = OnceLock::new();
    let re = MONEY
        .get_or_init(|| regex::Regex::new(r"^(?:[0-9]{1,3}(?:,[0-9]{3})+|0|[1-9][0-9]*)$"))
        .as_ref()
        .map_err(|_| "invalid amount pattern")?;
    let mut count = 0usize;
    for (offset, line) in range.iter().take(9).enumerate() {
        let clean = text(line);
        if offset == 1
            && clean.eq_ignore_ascii_case("stockholders’ deficit")
            && range
                .first()
                .is_some_and(|s| s.trim_end().ends_with("preferred stock, and"))
        {
            continue;
        }
        let clean = if offset == 0 {
            clean.strip_suffix(" (Note 3)").unwrap_or(&clean)
        } else {
            &clean
        };
        for token in clean.split_whitespace() {
            let v = token.trim_start_matches('$');
            if v.is_empty() {
                continue;
            }
            if matches!(v, "-" | "–" | "—") {
                return Err("dash is not an explicit number".into());
            }
            if re.is_match(v) {
                count = count.saturating_add(1);
                if count == column {
                    let i = start.saturating_add(offset);
                    return Ok((v.replace(',', "").parse()?, quote(i, line)));
                }
            } else if offset > 0
                || v.starts_with(|c: char| c.is_ascii_digit())
                || v.starts_with('-')
                || v.starts_with('(') && v.ends_with(')') && v.contains(',')
            {
                return Err("ambiguous or signed amount".into());
            }
        }
    }
    Err("no printed amount".into())
}
type ResultRegex = std::result::Result<regex::Regex, regex::Error>;
impl Location {
    pub(super) fn verify(&self, row: &Row, lines: &[String]) -> Result<Value> {
        if self.raw_hash != row.raw_hash
            || self.cik != row.cik
            || self.accession != row.accession
            || row.form != "10-K"
            || row.indexed_period.as_ref() != Some(&self.period)
            || self.header >= self.assets
            || self.assets >= self.financing
            || self.financing.saturating_sub(self.header) > 230
            || self
                .liabilities
                .is_some_and(|i| i <= self.assets || i >= self.financing)
            || !matches!(self.column, 1 | 2)
            || !matches!(self.scale, 1 | 1000)
        {
            return Err("source or position mismatch".into());
        }
        let start = self
            .header
            .checked_sub(1)
            .ok_or("invalid statement header")?;
        let end = self.assets.checked_sub(1).ok_or("invalid assets row")?;
        let header = lines
            .get(start..end)
            .ok_or("statement header unavailable")?;
        let title = text(
            &header
                .iter()
                .take(13)
                .cloned()
                .collect::<Vec<_>>()
                .join(" "),
        )
        .to_lowercase();
        let year = self.period.get(..4).ok_or("missing period")?;
        let date = time::Date::parse(
            &self.period,
            &time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")?,
        )?;
        let day = format!("{} {}", date.month(), date.day()).to_lowercase();
        if !title.contains(year)
            || !title.contains(&day)
            || title.contains("thousand") != (self.scale == 1000)
            || !["balance sheet", "statement of", "statements of"]
                .iter()
                .any(|v| title.contains(v))
        {
            return Err("date, title or scale not present in statement".into());
        }
        let previous = date.year().checked_sub(1).ok_or("year")?.to_string();
        if title
            .find(&previous)
            .is_some_and(|i| Some(i) < title.find(year))
            != (self.column == 2)
        {
            return Err("unexpected period order".into());
        }
        let header_line = header.first().ok_or("missing header")?;
        let (assets, a) = amount(lines, self.assets, self.column)?;
        let (other, b) = amount(lines, self.financing, self.column)?;
        let liability = self
            .liabilities
            .map(|n| amount(lines, n, self.column))
            .transpose()?;
        let financing = other
            .checked_add(liability.as_ref().map_or(0, |x| x.0))
            .ok_or("amount overflow")?;
        Ok(
            json!({"header":quote(start,header_line),"period":self.period,"column":self.column,"scale":self.scale,
            "assets":assets,"financing":financing,"equal":assets==financing,"assets_source":a,"financing_source":b,
            "liabilities_component":liability,"unaudited_in_heading":title.contains("unaudited")}),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_column_and_reject_ambiguous_figures() {
        let l = ["Total assets | $ | 3,865,849 | $ | 2,260,841".into()];
        assert!(amount(&l, 1, 2).is_ok_and(|v| v.0 == 2260841));
        for bad in ["$ — $ 100", "$ 80,800,00", "$ (1,000)", "$ 20.5", "$ -1"] {
            assert!(amount(&[bad.into()], 1, 1).is_err());
        }
    }
}
