//! Standalone Exhibit 101 instances predate inline filing markup. Their
//! amounts are already signed, in base units. Never apply HTML transformations.
use super::*;
use crate::model::{FilingEvidence, MAX_PAYLOAD_BYTES};
use serde_json::Value;
use std::io::{Cursor, Read};

fn invalid() -> Error {
    Error::Invalid("invalid or mismatched standalone XBRL exhibit".into())
}

pub fn from_bundle(
    package: &[u8],
    detail: &Value,
    filing: &FilingEvidence,
    cik: &str,
) -> Result<IxbrlDocument> {
    if !crate::dossier::filing::matches_detail(detail, filing, cik) {
        return Err(invalid());
    }
    let name = instance_name(detail).ok_or_else(invalid)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(package)).map_err(|_| invalid())?;
    if !archive.file_names().any(|n| n == filing.primary_document) {
        return Err(invalid());
    }
    let file = archive.by_name(name).map_err(|_| invalid())?;
    if file.size() > MAX_PAYLOAD_BYTES {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(MAX_PAYLOAD_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if u64::try_from(bytes.len()).map_err(|_| invalid())? > MAX_PAYLOAD_BYTES {
        return Err(invalid());
    }
    let doc = parse(&bytes)?;
    verify(&doc, filing, cik)?;
    Ok(doc)
}

fn verify(doc: &IxbrlDocument, filing: &FilingEvidence, cik: &str) -> Result<()> {
    for (concept, expected) in [
        ("dei:DocumentType", filing.form.as_str()),
        (
            "dei:DocumentPeriodEndDate",
            filing.report_date.as_deref().ok_or_else(invalid)?,
        ),
        ("dei:EntityCentralIndexKey", cik),
    ] {
        let mut found = false;
        for fact in doc.facts.iter().filter(|f| f.concept == concept) {
            let ctx = doc.contexts.get(&fact.context_ref).ok_or_else(invalid)?;
            let context_end = match &ctx.period {
                XbrlPeriod::Duration { end, .. } | XbrlPeriod::Instant { date: end } => Some(end),
                XbrlPeriod::Forever => None,
            };
            if fact.nil
                || context_end != filing.report_date.as_ref()
                || fact.text != expected
                || ctx.entity_id != cik
                || !matches!(
                    ctx.entity_scheme.as_str(),
                    "http://www.sec.gov/CIK" | "https://www.sec.gov/CIK"
                )
                || ctx.has_typed_dimension
                || !ctx.dimensions.is_empty()
            {
                return Err(invalid());
            }
            found = true;
        }
        if !found {
            return Err(invalid());
        }
    }
    Ok(())
}

fn parse(bytes: &[u8]) -> Result<IxbrlDocument> {
    parse_document(bytes, false)
}

/// Parse an EDGAR-generated instance, including DEI-only amendment covers.
/// The caller must verify the source accession, date, form and registrants.
/// This does not relax the requirements for standalone historical exhibits.
pub fn extracted(bytes: &[u8]) -> Result<IxbrlDocument> {
    if u64::try_from(bytes.len()).map_err(|_| invalid())? > MAX_PAYLOAD_BYTES {
        return Err(invalid());
    }
    parse_document(bytes, true)
}

fn namespace_ok(
    e: &quick_xml::events::BytesStart<'_>,
    decoder: Decoder,
    prefix: &[u8],
    expected: &str,
    extracted: bool,
    bytes: &[u8],
) -> Result<bool> {
    let key = [b"xmlns:".as_slice(), prefix].concat();
    let needle = [prefix, b":"].concat();
    Ok(match attr_value(e, decoder, &key)? {
        Some(ns) if prefix == b"us-gaap" => ns.starts_with(expected),
        Some(ns) => ns == expected,
        None => extracted && !bytes.windows(needle.len()).any(|s| s == needle),
    })
}

fn parse_document(bytes: &[u8], extracted: bool) -> Result<IxbrlDocument> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let mut reader = Reader::from_str(text);
    let decoder = reader.decoder();
    let mut parser = Parser::new(DEFAULT_LIMITS, decoder);
    loop {
        let event = reader.read_event().map_err(|_| invalid())?;
        if let Event::Start(e) | Event::Empty(e) = &event {
            let name = e.name();
            if parser.stack.is_empty() {
                parser.default_instance_ns = name.as_ref() == b"xbrl";
                let ns = if parser.default_instance_ns {
                    b"xmlns".as_slice()
                } else {
                    b"xmlns:xbrli".as_slice()
                };
                if parser.saw_root
                    || !matches!(name.as_ref(), b"xbrli:xbrl" | b"xbrl")
                    || attr_value(e, decoder, ns)?.as_deref()
                        != Some("http://www.xbrl.org/2003/instance")
                    || !namespace_ok(
                        e,
                        decoder,
                        b"iso4217",
                        "http://www.xbrl.org/2003/iso4217",
                        extracted,
                        bytes,
                    )?
                    || !namespace_ok(
                        e,
                        decoder,
                        b"xbrldi",
                        "http://xbrl.org/2006/xbrldi",
                        extracted,
                        bytes,
                    )?
                    || !namespace_ok(
                        e,
                        decoder,
                        b"us-gaap",
                        "http://fasb.org/us-gaap/",
                        extracted,
                        bytes,
                    )?
                    || !attr_value(e, decoder, b"xmlns:dei")?
                        .is_some_and(|s| s.starts_with("http://xbrl.sec.gov/dei/"))
                {
                    return Err(invalid());
                }
            } else if name.as_ref().starts_with(b"ix:")
                || (matches!(e.local_name().as_ref(), b"explicitMember" | b"typedMember")
                    && !name.as_ref().starts_with(b"xbrldi:"))
                || e.attributes().any(|a| {
                    a.is_ok_and(|v| {
                        matches!(
                            v.key.as_ref(),
                            b"xmlns"
                                | b"xmlns:xbrli"
                                | b"xmlns:us-gaap"
                                | b"xmlns:dei"
                                | b"xmlns:iso4217"
                                | b"xmlns:xbrldi"
                        )
                    })
                })
            {
                return Err(invalid());
            }
            if parser.stack.len() == 1
                && (name.as_ref().starts_with(b"us-gaap:") || name.as_ref().starts_with(b"dei:"))
            {
                if parser.doc.facts.len() >= DEFAULT_LIMITS.max_facts {
                    return Err(invalid());
                }
                let context_ref = attr_value(e, decoder, b"contextRef")?.ok_or_else(invalid)?;
                let unit_ref = attr_value(e, decoder, b"unitRef")?;
                if [b"scale".as_slice(), b"sign", b"format"]
                    .iter()
                    .any(|key| !matches!(attr_value(e, decoder, key), Ok(None)))
                {
                    return Err(invalid());
                }
                let nil = match attr_value(e, decoder, b"xsi:nil")?.as_deref() {
                    None | Some("false" | "0") => false,
                    Some("true" | "1") => true,
                    _ => return Err(invalid()),
                };
                let kind = if unit_ref.is_some() {
                    FactKind::NonFraction
                } else {
                    FactKind::NonNumeric
                };
                let body = if matches!(event, Event::Empty(_)) {
                    std::borrow::Cow::Borrowed("")
                } else {
                    reader.read_text(name).map_err(|_| invalid())?
                };
                let value = body.trim();
                let amount = if nil
                    || unit_ref.is_none()
                    || value.len() > 64
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+'))
                {
                    None
                } else {
                    Decimal::from_str_exact(value).ok()
                };
                parser.doc.facts.push(IxbrlFact {
                    boolean_transform: None,
                    concept: std::str::from_utf8(name.as_ref())
                        .map_err(|_| invalid())?
                        .to_string(),
                    context_ref,
                    unit_ref,
                    decimals: attr_value(e, decoder, b"decimals")?,
                    nil,
                    kind,
                    text: value.chars().take(MAX_FACT_TEXT_CHARS).collect(),
                    amount,
                });
                continue;
            }
        }
        if matches!(event, Event::DocType(_)) {
            return Err(invalid());
        }
        if matches!(parser.handle(event, reader.buffer_position())?, Flow::Stop) {
            break;
        }
    }
    let doc = parser.finish()?;
    if doc.truncated {
        return Err(invalid());
    }
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    const RAW: &str = r#"<xbrl xmlns="http://www.xbrl.org/2003/instance" xmlns:us-gaap="http://fasb.org/us-gaap/2017-01-31" xmlns:dei="http://xbrl.sec.gov/dei/2014-01-31" xmlns:iso4217="http://www.xbrl.org/2003/iso4217" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xbrldi="http://xbrl.org/2006/xbrldi">
    <context id="c"><entity><identifier scheme="http://www.sec.gov/CIK">0000000001</identifier></entity><period><instant>2017-12-31</instant></period></context>
    <unit id="s"><measure>shares</measure></unit>
    <unit id="u"><measure>iso4217:USD</measure></unit>
    <dei:DocumentType contextRef="c">10-K</dei:DocumentType>
    <dei:DocumentPeriodEndDate contextRef="c">2017-12-31</dei:DocumentPeriodEndDate>
    <dei:EntityCentralIndexKey contextRef="c">0000000001</dei:EntityCentralIndexKey>
    <us-gaap:Assets contextRef="c" unitRef="u" decimals="-3">-42000</us-gaap:Assets>
    <us-gaap:Debt contextRef="c" unitRef="u" xsi:nil="true"/>
    </xbrl>"#;

    #[test]
    fn standalone_preserves_signed_base_units_and_requires_matching_cover() -> Result<()> {
        let doc = parse(RAW.as_bytes())?;
        assert_eq!(doc.units.get("s").map(String::as_str), Some("xbrli:shares"));
        assert_eq!(
            doc.facts
                .iter()
                .find(|v| v.concept == "us-gaap:Assets")
                .and_then(|v| v.amount),
            Some(Decimal::from(-42000))
        );
        assert!(
            doc.facts
                .last()
                .is_some_and(|f| f.nil && f.amount.is_none())
        );
        let mut filing = FilingEvidence {
            form: "10-K".into(),
            accession: "a".into(),
            filing_date: "2018-02-01".into(),
            report_date: Some("2017-12-31".into()),
            primary_document: "a.htm".into(),
            items: None,
            amended_annual: false,
            non_reliance: false,
        };
        verify(&doc, &filing, "0000000001")?;
        let wrong = parse(
            RAW.replace("<instant>2017-12-31", "<instant>2016-12-31")
                .as_bytes(),
        )?;
        assert!(verify(&wrong, &filing, "0000000001").is_err());
        assert!(verify(&doc, &filing, "0000000002").is_err());
        filing.form = "10-K/A".into();
        assert!(verify(&doc, &filing, "0000000001").is_err());
        Ok(())
    }

    #[test]
    fn extracted_cover_may_omit_only_unused_namespaces() {
        let text = r#"<xbrl xmlns="http://www.xbrl.org/2003/instance" xmlns:dei="http://xbrl.sec.gov/dei/2025"><dei:DocumentType contextRef="c">10-K/A</dei:DocumentType></xbrl>"#;
        assert!(extracted(text.as_bytes()).is_ok());
        assert!(parse(text.as_bytes()).is_err());
        assert!(
            extracted(
                text.replace("dei:DocumentType", "us-gaap:Assets")
                    .as_bytes()
            )
            .is_err()
        );
        assert!(
            extracted(
                text.replace(
                    "</xbrl>",
                    "<unit id='u'><measure>iso4217:USD</measure></unit></xbrl>"
                )
                .as_bytes()
            )
            .is_err()
        );
        assert!(
            extracted(
                text.replace("http://xbrl.sec.gov/dei/", "https://example.org/")
                    .as_bytes()
            )
            .is_err()
        );
    }

    #[test]
    fn reject_malformed_or_ambiguous_instances() {
        assert!(parse(RAW.replace("</xbrl>", "").as_bytes()).is_err());
        assert!(parse(RAW.replace("2003/iso4217", "2003/unknown").as_bytes()).is_err());
        assert!(
            parse(
                RAW.replace("decimals=", r#"scale="3" decimals="#)
                    .as_bytes()
            )
            .is_err()
        );
        assert!(parse(RAW.replace("fasb.org", "invalid").as_bytes()).is_err());
        let row = serde_json::json!({"file":{"type":"EX-101.INS","doc":"a.xml"}});
        let details = serde_json::json!({"filingDocs":{"data-files":{"files":[row,row]}}});
        assert_eq!(instance_name(&details), None);
    }
}
