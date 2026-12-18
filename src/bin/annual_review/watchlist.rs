//! Only a resolved full-year primary can add a CIK. An unresolved amendment
//! or another blocked annual filing in the archive vetoes that issuer.
use super::{Connection, File, Path, Result};
use screener::dossier::types::{IxbrlDocument, XbrlPeriod};
use serde_json::Value;
use std::collections::BTreeMap;
use std::{
    collections::BTreeSet,
    io::{BufWriter, Write},
};
#[derive(Default)]
struct Class<'a> {
    tickers: BTreeSet<&'a str>,
    titles: BTreeSet<&'a str>,
}

fn common_equity(title: &str) -> bool {
    let text = title.to_ascii_lowercase();
    let words = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>();
    if words.iter().any(|s| {
        matches!(
            *s,
            "warrant"
                | "warrants"
                | "unit"
                | "units"
                | "preferred"
                | "preference"
                | "depositary"
                | "depository"
                | "right"
                | "rights"
                | "notes"
                | "debt"
                | "convertible"
                | "option"
                | "options"
                | "bond"
                | "bonds"
        )
    }) {
        return false;
    }
    words.windows(2).any(|pair| {
        matches!(
            pair,
            ["common", "stock" | "share" | "shares"] | ["ordinary", "shares" | "share"]
        )
    })
}

/// Keep only unambiguous symbol and title pairs within one valid context.
/// Never join separate share classes on CIK alone.
pub(super) fn equities(doc: &IxbrlDocument, cik: &str, period: &str) -> BTreeSet<String> {
    let mut classes = BTreeMap::<&str, Class<'_>>::new();
    for f in doc.facts.iter().filter(|f| !f.nil) {
        match f.concept.as_str() {
            "dei:TradingSymbol" => {
                classes
                    .entry(&f.context_ref)
                    .or_default()
                    .tickers
                    .insert(f.text.trim());
            }
            "dei:Security12bTitle" => {
                classes
                    .entry(&f.context_ref)
                    .or_default()
                    .titles
                    .insert(f.text.trim());
            }
            _ => {}
        }
    }
    let mut good = BTreeSet::new();
    let mut bad = BTreeSet::new();
    for (id, class) in classes {
        let valid=doc.contexts.get(id).is_some_and(|ctx|matches!(ctx.entity_scheme.as_str(),"https://www.sec.gov/CIK"|"http://www.sec.gov/CIK")
            &&ctx.entity_id.trim_start_matches('0')==cik.trim_start_matches('0')
            && matches!(&ctx.period,XbrlPeriod::Duration{end,..}|XbrlPeriod::Instant{date:end} if end==period));
        let ok = valid
            && class.tickers.len() == 1
            && class.titles.len() == 1
            && class.titles.iter().all(|v| common_equity(v));
        for symbol in class.tickers {
            if ok {
                good.insert(symbol.to_owned());
            } else {
                bad.insert(symbol.to_owned());
            }
        }
    }
    good.retain(|symbol| {
        !bad.contains(symbol) && !matches!(symbol.as_str(), "" | "NONE" | "N/A" | "NA" | "None")
    });
    good
}

#[derive(Default)]
pub(super) struct Candidates {
    full: BTreeSet<(String, String)>,
    cleared: BTreeSet<(String, String)>,
    blocked: BTreeSet<String>,
}
impl Candidates {
    pub(super) fn add(
        &mut self,
        cik: &str,
        acc: &str,
        form: &str,
        status: &str,
        equities: &[Value],
    ) {
        if status != "resolved" {
            self.blocked.insert(cik.into());
            return;
        }
        self.cleared.insert((cik.into(), acc.into()));
        if form == "10-K" {
            for ticker in equities.iter().filter_map(Value::as_str) {
                self.full.insert((cik.into(), ticker.into()));
            }
        }
    }
    fn symbols(&mut self, db: &Connection) -> Result<Vec<String>> {
        let mut query=db.prepare("select cik,accession from jobs where form in ('10-K','10-KT','10-K/A','10-KT/A') and state<>'parsed'")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let cik: String = row.get(0)?;
            if !self.cleared.contains(&(cik.clone(), row.get(1)?)) {
                self.blocked.insert(cik);
            }
        }
        let mut query=db.prepare("select ticker,min(cik) from symbols group by ticker having count(distinct cik)=1 order by ticker")?;
        let mut rows = query.query([])?;
        let mut symbols = Vec::new();
        while let Some(row) = rows.next()? {
            let cik: String = row.get(1)?;
            let ticker: String = row.get(0)?;
            if self.full.contains(&(cik.clone(), ticker.clone()))
                && !self.blocked.contains(&cik)
                && ticker.len() <= 12
                && ticker.starts_with(|c: char| c.is_ascii_uppercase())
                && ticker.bytes().all(|b| {
                    b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.')
                })
            {
                symbols.push(ticker)
            }
        }
        Ok(symbols)
    }
    pub(super) fn write(&mut self, db: &Connection, path: &Path) -> Result<()> {
        let symbols = self.symbols(db)?;
        let mut file = BufWriter::new(File::create_new(path)?);
        for batch in symbols.chunks(25) {
            writeln!(file, "{}", batch.join(","))?
        }
        file.flush()?;
        file.get_ref().sync_all()?;
        eprintln!("{} candidate symbols", symbols.len());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_unambiguous_equity_context_passes() -> Result<()> {
        let mut body = String::from("<html>");
        for (id, cik, symbol, title) in [
            ("a", "1", "OK", "Class A common stock"),
            ("b", "1", "OKW", "Warrants to purchase common stock"),
            ("c", "1", "OKU", "Units including an ordinary share"),
            ("d", "2", "OTHER", "Common shares"),
            ("e", "1", "BAD", "Preferred stock"),
            ("f", "1", "BAD", "Common stock"),
        ] {
            body.push_str(&format!(r#"<xbrli:context id="{id}"><xbrli:identifier scheme="http://www.sec.gov/CIK">{cik}</xbrli:identifier><xbrli:instant>2025-12-31</xbrli:instant></xbrli:context>
            <ix:nonNumeric name="dei:TradingSymbol" contextRef="{id}">{symbol}</ix:nonNumeric>
            <ix:nonNumeric name="dei:Security12bTitle" contextRef="{id}">{title}</ix:nonNumeric>"#));
        }
        body.push_str("</html>");
        let doc = screener::dossier::ixbrl::parse_ixbrl(body.as_bytes())?;
        if equities(&doc, "0000000001", "2025-12-31") != BTreeSet::from(["OK".into()])
            || !equities(&doc, "1", "2024-12-31").is_empty()
        {
            return Err("security class or period leak".into());
        }
        Ok(())
    }
    #[test]
    fn unresolved_amendments_and_ambiguous_tickers_veto_candidates() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("create table symbols(cik text,ticker text);
            insert into symbols values('1','OK'),('2','AMEND'),('3','OLD'),('4','HOLD'),('1','DUP'),('2','DUP'),('1','?');
            create table jobs(cik text,accession text,form text,state text);
            insert into jobs values('1','a','10-K','review'),('3','z','10-K/A','failed')")?;
        let mut candidates = Candidates::default();
        for cik in ["1", "3", "4"] {
            candidates.add(
                cik,
                "a",
                "10-K",
                "resolved",
                &["OK", "DUP", "OLD", "HOLD"].map(Value::from),
            );
        }
        candidates.add("2", "b", "10-K/A", "resolved", &[Value::from("AMEND")]);
        candidates.add("4", "c", "10-K/A", "review", &[]);
        if candidates.symbols(&db)? != ["OK"] {
            return Err("watchlist scope changed".into());
        }
        Ok(())
    }
}
