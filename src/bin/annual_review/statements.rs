//! Cross-check co-registrant balances in the SEC Financial Statement Data Sets.
//! A co-registrant label is only meaningful within a verified accession and
//! a one-to-one DEI legal entity mapping. Never substitute a parent total.
use super::{Path, Result, Row};
use rust_decimal::Decimal;
use screener::dossier::types::{IxbrlDocument, XbrlPeriod};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Cursor, Read},
};

#[derive(Deserialize)]
struct Submission {
    adsh: String,
    cik: String,
    aciks: String,
    nciks: usize,
    form: String,
    period: String,
    filed: String,
    instance: String,
    accepted: String,
}
#[derive(Deserialize)]
struct Number {
    adsh: String,
    tag: String,
    version: String,
    ddate: String,
    qtrs: String,
    uom: String,
    segments: String,
    coreg: String,
    value: String,
}

type Balances = BTreeMap<String, BTreeSet<Decimal>>;
#[derive(Default)]
pub(super) struct Statements {
    digest: String,
    filings: BTreeMap<String, Submission>,
    amounts: BTreeMap<(String, String), Balances>,
}
fn balance(tag: &str) -> bool {
    matches!(
        tag,
        "Assets"
            | "LiabilitiesAndStockholdersEquity"
            | "CashAndCashEquivalentsAtCarryingValue"
            | "AssetsCurrent"
            | "LiabilitiesCurrent"
            | "Liabilities"
            | "StockholdersEquity"
            | "PropertyPlantAndEquipmentNet"
            | "AccountsReceivableNetCurrent"
            | "LongTermDebtNoncurrent"
            | "RetainedEarningsAccumulatedDeficit"
    )
}

fn table<T: serde::de::DeserializeOwned>(
    zip: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
    name: &str,
    wanted: &BTreeSet<&[u8]>,
    mut add: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    if zip.file_names().filter(|v| *v == name).count() != 1 {
        return Err("missing or duplicate SEC table".into());
    }
    let file = zip.by_name(name)?;
    if file.size() > 1_500_000_000 {
        return Err("SEC table exceeds limit".into());
    }
    let mut reader = csv::ReaderBuilder::new().delimiter(b'\t').from_reader(file);
    let header = reader.byte_headers()?.clone();
    if header.get(0) != Some(b"adsh".as_slice()) {
        return Err("missing accession column".into());
    }
    let mut record = csv::ByteRecord::new();
    while reader.read_byte_record(&mut record)? {
        if record.get(0).is_some_and(|a| wanted.contains(a)) {
            add(record.deserialize(Some(&header))?)?;
        }
    }
    Ok(())
}

impl Statements {
    pub(super) fn load(path: &Path, expected: &str, rows: &[Row]) -> Result<Self> {
        const MAX: u64 = 256 * 1024 * 1024;
        let mut data = Vec::new();
        File::open(path)?
            .take(MAX.saturating_add(1))
            .read_to_end(&mut data)?;
        if u64::try_from(data.len())? > MAX || screener::model::sha256(&data) != expected {
            return Err("SEC quarterly ZIP size or digest mismatch".into());
        }
        let mut archive = zip::ZipArchive::new(Cursor::new(data))?;
        let wanted = rows.iter().map(|r| r.accession.as_bytes()).collect();
        let mut out = Self {
            digest: expected.to_string(),
            ..Self::default()
        };
        table(&mut archive, "sub.txt", &wanted, |s: Submission| {
            if out.filings.insert(s.adsh.clone(), s).is_some() {
                return Err("duplicate SEC submission".into());
            }
            Ok(())
        })?;
        if out.filings.is_empty() {
            return Err("no requested accessions in SEC quarterly ZIP".into());
        }
        table(&mut archive, "num.txt", &wanted, |n: Number| out.add(n))?;
        Ok(out)
    }
    pub(super) fn contains(&self, accession: &str) -> bool {
        self.filings.contains_key(accession)
    }
    fn add(&mut self, n: Number) -> Result<()> {
        let key = if n.coreg.is_empty() {
            if n.segments.is_empty() {
                String::new()
            } else if n.segments.starts_with("ConsolidatedEntities=")
                && n.segments.ends_with(';')
                && n.segments.matches(';').count() == 1
            {
                n.segments.clone()
            } else {
                return Ok(());
            }
        } else if n.segments == format!("LegalEntity={};", n.coreg) {
            n.coreg.clone()
        } else {
            return Ok(());
        };
        if !balance(&n.tag)
            || n.uom != "USD"
            || n.qtrs != "0"
            || !n.version.starts_with("us-gaap/")
            || n.value.is_empty()
            || self
                .filings
                .get(&n.adsh)
                .is_none_or(|s| s.period != n.ddate)
        {
            return Ok(());
        }
        self.amounts
            .entry((n.adsh, key))
            .or_default()
            .entry(n.tag)
            .or_default()
            .insert(Decimal::from_str_exact(&n.value)?);
        Ok(())
    }
    // A later EDGAR change can backdate the filing. Keep the quarterly
    // dates in the proof. Permit only a one-day change and require the
    // original acceptance minute, full submission and end-of-month period.
    pub(super) fn correction(&self, row: &Row, bytes: &[u8]) -> Option<Value> {
        let s = self.filings.get(&row.accession)?;
        let top = std::str::from_utf8(bytes).ok()?.split("<FILER>").next()?;
        let field = |name: &str| {
            let mut values = top.lines().filter_map(|v| v.trim().strip_prefix(name));
            let first = values.next()?;
            values.next().is_none().then_some(first)
        };
        let change = field("<DATE-OF-FILING-DATE-CHANGE>")?;
        let accepted = field("<ACCEPTANCE-DATETIME>")?;
        let format = time::format_description::parse_borrowed::<2>("[year][month][day]").ok()?;
        let date = |v: &str| time::Date::parse(v, &format).ok();
        let original = date(&s.filed)?;
        let revised = date(field("<FILING-DATE>")?)?;
        let day = date(accepted.get(..8)?)?;
        let period = date(&s.period)?;
        let actual = date(field("<PERIOD>")?)?;
        let stamp = s
            .accepted
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>();
        if revised.next_day()? != original
            || date(change)? <= original
            || !(day == original || day == revised)
            || accepted.get(..12)? != stamp.get(..12)?
            || period.month() != actual.month()
            || period.year() != actual.year()
            || period.next_day()?.day() != 1
            || !(0..=6).contains(&period.to_julian_day().checked_sub(actual.to_julian_day())?)
            || revised.to_string() != row.filed
            || Some(actual.to_string()) != row.indexed_period
        {
            return None;
        }
        Some(
            json!({"quarterly_filed":s.filed,"quarterly_period":s.period,"quarterly_accepted":s.accepted,"header_changed":change,"header_period":actual.to_string(),"header_filed":row.filed}),
        )
    }
    pub(super) fn compare(
        &self,
        row: &Row,
        ids: &BTreeSet<String>,
        file: &str,
        proof: &Value,
        doc: &IxbrlDocument,
    ) -> Option<Value> {
        self.compare_checked(row, ids, file, proof, doc, None)
    }
    pub(super) fn compare_checked(
        &self,
        row: &Row,
        ids: &BTreeSet<String>,
        file: &str,
        proof: &Value,
        doc: &IxbrlDocument,
        correction: Option<Value>,
    ) -> Option<Value> {
        let s = self.filings.get(&row.accession)?;
        let host = proof.get("host_cik")?.as_str()?;
        let period = row.indexed_period.as_ref()?;
        let filers = s
            .aciks
            .split_whitespace()
            .chain(std::iter::once(s.cik.as_str()))
            .map(|v| format!("{v:0>10}"))
            .collect::<BTreeSet<_>>();
        let identity = &filers == ids
            && ids.len() == s.nciks
            && host == format!("{:0>10}", s.cik)
            && (correction.is_some()
                || (s.filed == row.filed.replace('-', "") && s.period == period.replace('-', "")))
            && s.form == row.form
            && s.instance == file;
        let label = match proof.get("legal_entity_member")? {
            Value::Null if host == row.cik => "",
            Value::String(name) if host != row.cik => {
                let (_, local) = name.split_once(':')?;
                let label = local.strip_suffix("Member")?;
                if label.is_empty()
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                {
                    return None;
                }
                label
            }
            _ => return None,
        };
        let consolidated = proof.get("entity_axis").and_then(Value::as_str)
            == Some("srt:ConsolidatedEntitiesAxis");
        let key = if consolidated {
            format!("ConsolidatedEntities={label};")
        } else {
            label.to_string()
        };
        let mut matching = BTreeMap::new();
        let mut disputed = BTreeSet::new();
        if let Some(values) = self.amounts.get(&(row.accession.clone(), key)) {
            for (tag, numbers) in values {
                let mut source = super::attribution::Amounts::new();
                for f in &doc.facts {
                    if f.concept.strip_prefix("us-gaap:") == Some(tag)
                        && !f.nil
                        && f.unit_ref
                            .as_ref()
                            .and_then(|u| doc.units.get(u))
                            .map(String::as_str)
                            == Some("iso4217:USD")
                        && doc.contexts.get(&f.context_ref).is_some_and(
                            |ctx| matches!(&ctx.period,XbrlPeriod::Instant{date} if date==period),
                        )
                    {
                        source.insert((f.amount, f.decimals.as_deref()));
                    }
                }
                // Quarterly tables publish one value. It must be the most precise
                // disclosed amount, with every coarser duplicate consistent.
                if numbers.len() == 1
                    && super::attribution::precise(&source).as_ref() == numbers.first()
                {
                    matching.insert(tag.as_str(), numbers.first()?);
                } else {
                    disputed.insert(tag.as_str());
                }
            }
        }
        if let (Some(assets), Some(total)) = (
            matching.get("Assets"),
            matching.get("LiabilitiesAndStockholdersEquity"),
        ) && assets != total
        {
            disputed.insert("unbalanced balance sheet");
        }
        // Some investment issuers publish the two components but no
        // combined total. Require exact decimal equality in all three tags.
        let components = match (
            matching.get("Assets"),
            matching.get("Liabilities"),
            matching.get("StockholdersEquity"),
        ) {
            (Some(a), Some(l), Some(e)) => l.checked_add(**e) == Some(**a),
            _ => false,
        };
        let verified = identity
            && matching.len() >= 3
            && matching.contains_key("Assets")
            && (matching.contains_key("LiabilitiesAndStockholdersEquity") || components)
            && disputed.is_empty();
        Some(
            json!({"filing_date_correction":correction,"components_equal_assets":components,"zip_sha256":self.digest,"identity":identity,"coreg":if consolidated{""}else{label},"consolidated_member":if consolidated{Some(label)}else{None},"matched_usd":matching,"disputed":disputed,"verified":verified}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use screener::dossier::ixbrl::instance::extracted;

    #[test]
    fn exact_co_registrant_balance_sheet_only() -> Result<()> {
        let (row, _) = crate::resolve::tests::sample();
        let mut t = Statements::default();
        t.filings.insert(
            row.accession.clone(),
            Submission {
                adsh: row.accession.clone(),
                cik: "1".into(),
                aciks: "2".into(),
                nciks: 2,
                form: "10-K".into(),
                filed: "20260119".into(),
                period: "20251231".into(),
                instance: "i.xml".into(),
                accepted: String::new(),
            },
        );
        let record = |tag: &str, value: &str| Number {
            adsh: row.accession.clone(),
            tag: tag.into(),
            version: "us-gaap/2025".into(),
            ddate: "20251231".into(),
            qtrs: "0".into(),
            uom: "USD".into(),
            segments: "LegalEntity=Sub;".into(),
            coreg: "Sub".into(),
            value: value.into(),
        };
        let mut xml = String::from(
            r#"<xbrl xmlns="http://www.xbrl.org/2003/instance" xmlns:dei="http://xbrl.sec.gov/dei/2025" xmlns:us-gaap="http://fasb.org/us-gaap/2025" xmlns:iso4217="http://www.xbrl.org/2003/iso4217">
        <context id="c"><entity><identifier scheme="http://www.sec.gov/CIK">0000000001</identifier></entity><period><instant>2025-12-31</instant></period></context><unit id="u"><measure>iso4217:USD</measure></unit>"#,
        );
        for (tag, n) in [
            ("Assets", "100"),
            ("LiabilitiesAndStockholdersEquity", "100"),
            ("Liabilities", "80"),
        ] {
            xml.push_str(&format!(
                r#"<us-gaap:{tag} contextRef="c" unitRef="u" decimals="0">{n}</us-gaap:{tag}>"#
            ));
            t.add(record(tag, n))?;
        }
        xml.push_str("</xbrl>");
        let ids = BTreeSet::from(["0000000001".into(), "0000000002".into()]);
        let doc = extracted(xml.as_bytes())?;
        let check = |s: &Statements, file: &str, label: &str| {
            let proof = json!({"host_cik":"0000000001","legal_entity_member":label});
            s.compare(&row, &ids, file, &proof, &doc)
                .is_some_and(|v| v.get("verified") == Some(&json!(true)))
        };
        for (key, value) in [
            ("segments", "LegalEntity=Sub;Country=FR;"),
            ("coreg", "Other"),
            ("qtrs", "4"),
            ("ddate", "20241231"),
            ("uom", "EUR"),
        ] {
            let mut n = record("Assets", "999");
            match key {
                "segments" => n.segments = value.into(),
                "coreg" => n.coreg = value.into(),
                "qtrs" => n.qtrs = value.into(),
                "ddate" => n.ddate = value.into(),
                _ => n.uom = value.into(),
            }
            t.add(n)?;
        }
        if !check(&t, "i.xml", "ex:SubMember")
            || check(&t, "other.xml", "ex:SubMember")
            || check(&t, "i.xml", "ex:OtherMember")
        {
            return Err("scope or filing selection failure".into());
        }
        // Periods in an XML member are literal. Never strip punctuation
        // or coalesce two legal names into one.
        for (tag, n) in [
            ("Assets", "100"),
            ("LiabilitiesAndStockholdersEquity", "100"),
            ("Liabilities", "80"),
        ] {
            let mut sub = record(tag, n);
            sub.coreg = "SubL.P.".into();
            sub.segments = "LegalEntity=SubL.P.;".into();
            t.add(sub)?;
        }
        if !check(&t, "i.xml", "ex:SubL.P.Member") || check(&t, "i.xml", "ex:SubLPMember") {
            return Err("lost literal punctuation".into());
        }
        t.add(record("Assets", "99"))?;
        if check(&t, "i.xml", "ex:SubMember") {
            return Err("conflicting balance accepted".into());
        }
        Ok(())
    }

    #[test]
    fn quoted_tab_in_segment_preserves_column_boundaries() -> Result<()> {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer.start_file("num.txt", zip::write::SimpleFileOptions::default())?;
        writer.write_all(b"adsh\ttag\tversion\tddate\tqtrs\tuom\tsegments\tcoreg\tvalue\tfootnote\na\tAssets\tus-gaap/2025\t20251231\t0\tUSD\t\"Investment=equity\tsecurities;\"\t\t99.0000\t\n")?;
        let mut archive = zip::ZipArchive::new(writer.finish()?)?;
        let mut received = false;
        table(
            &mut archive,
            "num.txt",
            &BTreeSet::from([b"a".as_slice()]),
            |n: Number| {
                received = n.value == "99.0000"
                    && n.coreg.is_empty()
                    && n.segments == "Investment=equity\tsecurities;";
                Ok(())
            },
        )?;
        if !received {
            return Err("quoted tab shifted the balance".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod date_tests {
    use super::*;
    #[test]
    fn late_date_updates_must_match_both_acceptance_and_period() {
        let (mut row, _) = crate::resolve::tests::sample();
        row.filed = "2026-03-30".into();
        row.indexed_period = Some("2025-12-28".into());
        let mut data = Statements::default();
        data.filings.insert(
            row.accession.clone(),
            Submission {
                adsh: row.accession.clone(),
                cik: "2".into(),
                aciks: String::new(),
                nciks: 1,
                form: "10-K".into(),
                period: "20251231".into(),
                filed: "20260331".into(),
                instance: "a.xml".into(),
                accepted: "2026-03-31 07:46:00.0".into(),
            },
        );
        let header = "<SEC-HEADER>\n<ACCEPTANCE-DATETIME>20260331074628\n<FILING-DATE>20260330\n<PERIOD>20251228\n<DATE-OF-FILING-DATE-CHANGE>20260422\n<FILER>";
        assert!(data.correction(&row, header.as_bytes()).is_some());
        for (from, to) in [
            ("074628", "074728"),
            ("20260422", "20260331"),
            ("20251228", "20251128"),
            ("20260330", "20260328"),
            ("DATE-OF-FILING-DATE-CHANGE", "OTHER"),
        ] {
            assert!(
                data.correction(&row, header.replace(from, to).as_bytes())
                    .is_none()
            );
        }
    }
}
