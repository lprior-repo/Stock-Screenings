//! Acquire the exact instance listed by EDGAR, or the complete submission
//! when there is no extracted instance. Never guess an XML filename.
use super::{BTreeMap, BTreeSet, BufRead, BufReader, Connection, File, Objects, Path, Result, Row};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Prior {
    cik: String,
    accession: String,
    raw_hash: String,
    status: String,
}

pub(super) fn selected(rows: &[Row], path: &Path) -> Result<BTreeSet<String>> {
    Ok(selected_rows(rows, path)?
        .into_iter()
        .map(|(_, a)| a)
        .collect())
}
pub(super) fn selected_rows(rows: &[Row], path: &Path) -> Result<BTreeSet<(String, String)>> {
    let mut pending = rows
        .iter()
        .map(|r| ((r.cik.clone(), r.accession.clone()), &r.raw_hash))
        .collect::<BTreeMap<_, _>>();
    let mut selected = BTreeSet::new();
    for line in BufReader::new(File::open(path)?).lines() {
        let row: Prior = serde_json::from_str(&line?)?;
        if pending.remove(&(row.cik.clone(), row.accession.clone())) != Some(&row.raw_hash) {
            return Err("changed, duplicate or unknown prior review".into());
        }
        match row.status.as_str() {
            "review" | "joint_review" | "unverified" => {
                selected.insert((row.cik, row.accession));
            }
            "asset_backed" | "resolved" => {}
            _ => return Err("unknown review status".into()),
        }
    }
    if !pending.is_empty() {
        return Err("incomplete prior review".into());
    }
    Ok(selected)
}

pub(super) fn filename(detail: &Value, acc: &str) -> Result<String> {
    if detail.pointer("/filingInfo/accno").and_then(Value::as_str) != Some(acc)
        || detail
            .pointer("/filingInfo/withdrawn-flag")
            .and_then(Value::as_str)
            != Some("N")
    {
        return Err("mismatched or withdrawn filing".into());
    }
    let mut files = detail
        .pointer("/filingDocs/data-files/files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("file"))
        .filter(|e| {
            e.get("type").and_then(Value::as_str) == Some("XML")
                && e.get("desc")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.contains("EXTRACTED") && s.contains("XBRL INSTANCE"))
        });
    let Some(file) = files.next() else {
        let name = format!("{acc}.txt");
        if detail
            .pointer("/filingDocs/format-files/files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|file| {
                file.get("doc").and_then(Value::as_str) == Some(name.as_str())
                    && file
                        .get("size")
                        .and_then(Value::as_u64)
                        .is_some_and(|n| n > screener::model::MAX_PAYLOAD_BYTES)
            })
        {
            return Ok(format!("{acc}.hdr.sgml"));
        }
        return Ok(name);
    };
    let name = file
        .get("doc")
        .and_then(Value::as_str)
        .ok_or("missing extracted instance filename")?;
    if files.next().is_some()
        || !name.ends_with(".xml")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        return Err("ambiguous or invalid extracted instance".into());
    }
    Ok(name.into())
}
pub(super) fn source(db: &Connection, store: &Objects<'_>, acc: &str) -> Result<(String, String)> {
    let (cik, hash): (String, String) = db.query_row(
        "select cik,hash from details where accession=?",
        [acc],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let detail: Value = serde_json::from_slice(&store.load(&hash)?)?;
    Ok((cik, filename(&detail, acc)?))
}

pub(super) fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut values = text
        .lines()
        .filter_map(|s| s.trim().strip_prefix(key))
        .map(str::trim);
    let first = values.next()?;
    values.next().is_none().then_some(first)
}
fn primary_text(input: &str) -> Option<&str> {
    let input = input.trim();
    if input.starts_with("<DOCUMENT>") {
        return Some(
            input
                .split_once("<TEXT>")?
                .1
                .split_once("</TEXT>")?
                .0
                .trim(),
        );
    }
    Some(input)
}
fn identical_primary(raw: &str, source: &str) -> bool {
    if raw == source {
        return true;
    }
    // EDGAR adds a delivery script just before the closing body. Only
    // discard this precise empty tag and require byte equality otherwise.
    let Some((before, tail)) = raw.rsplit_once("<script type=\"text/javascript\"  src=\"/") else {
        return false;
    };
    let Some((path, after)) = tail.split_once("\"></script>") else {
        return false;
    };
    !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_'))
        && after.to_ascii_lowercase().starts_with("</body>")
        && source.strip_prefix(before) == Some(after)
}
pub(super) fn submission(row: &Row, raw: &[u8], submission: &[u8]) -> Result<Value> {
    let text = std::str::from_utf8(submission)?;
    let (header, documents) = text
        .split_once("</SEC-HEADER>")
        .ok_or("missing submission header")?;
    let period = row
        .indexed_period
        .as_ref()
        .ok_or("missing period")?
        .replace('-', "");
    if !text.trim_end().ends_with("</SEC-DOCUMENT>")
        || field(header, "ACCESSION NUMBER:") != Some(&row.accession)
        || field(header, "CONFORMED SUBMISSION TYPE:") != Some(&row.form)
        || field(header, "FILED AS OF DATE:") != Some(&row.filed.replace('-', ""))
        || field(header, "CONFORMED PERIOD OF REPORT:") != Some(&period)
        || !header
            .lines()
            .any(|s| s.trim().strip_prefix("CENTRAL INDEX KEY:").map(str::trim) == Some(&row.cik))
    {
        return Err("SEC submission identity mismatch".into());
    }
    let doc = documents
        .split_once("<DOCUMENT>")
        .and_then(|(_, s)| s.split_once("</DOCUMENT>"))
        .map(|(s, _)| s)
        .ok_or("missing submission primary")?;
    let (meta, body) = doc.split_once("<TEXT>").ok_or("no submission text")?;
    let primary = primary_text(std::str::from_utf8(raw)?).ok_or("invalid document wrapper")?;
    if field(meta, "<SEQUENCE>") != Some("1")
        || field(meta, "<TYPE>") != Some(&row.form)
        || field(meta, "<FILENAME>") != Some(&row.primary)
        || !identical_primary(
            primary,
            body.split_once("</TEXT>").ok_or("unclosed text")?.0.trim(),
        )
    {
        return Err("SEC submission primary mismatch".into());
    }
    Ok(
        serde_json::json!({"kind":"complete_submission","header_identity":true,"matched_primary":true,"period":row.indexed_period}),
    )
}

pub(super) fn header(row: &Row, data: &[u8]) -> Result<Value> {
    let text = std::str::from_utf8(data)?;
    if !text.starts_with("<SEC-HEADER>")
        || !text.trim_end().ends_with("</SEC-HEADER>")
        || field(text, "<ACCESSION-NUMBER>") != Some(&row.accession)
        || field(text, "<FILING-DATE>") != Some(&row.filed.replace('-', ""))
        || field(text, "<PERIOD>")
            != Some(
                &row.indexed_period
                    .as_ref()
                    .ok_or("missing period")?
                    .replace('-', ""),
            )
        || field(text, "<TYPE>") != Some(&row.form)
        || field(text, "<CIK>") != Some(&row.cik)
    {
        return Err("unmatched submission header".into());
    }
    Ok(serde_json::json!({"kind":"header_only","header_identity":true,"matched_primary":false}))
}

pub(super) fn exhibits(detail: &Value) -> Result<Vec<String>> {
    let mut names = BTreeSet::new();
    for entry in detail
        .pointer("/filingDocs/format-files/files")
        .and_then(Value::as_array)
        .ok_or("missing EDGAR file list")?
        .iter()
        .skip(1)
    {
        if !entry
            .get("inline-xbrl")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        {
            continue;
        }
        let name = entry
            .get("doc")
            .and_then(Value::as_str)
            .ok_or("missing inline exhibit name")?;
        if !entry
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.starts_with("EX-"))
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            || !(name.ends_with(".htm") || name.ends_with(".html"))
            || !names.insert(name.to_owned())
            || names.len() > 32
        {
            return Err("unsafe or ambiguous inline exhibit".into());
        }
    }
    Ok(names.into_iter().collect())
}

pub(super) fn valid_response(name: &str, acc: &str, data: &[u8]) -> bool {
    if name.ends_with(".htm") || name.ends_with(".html") {
        data.windows(4).any(|v| v.eq_ignore_ascii_case(b"<ix:"))
            && data.windows(7).any(|v| v.eq_ignore_ascii_case(b"</html>"))
    } else if name.ends_with(".xml") {
        data.windows(5).any(|v| v == b":xbrl" || v == b"<xbrl")
            && (data.trim_ascii_end().ends_with(b":xbrl>")
                || data.trim_ascii_end().ends_with(b"</xbrl>"))
    } else if name.ends_with(".sgml") {
        data.starts_with(b"<SEC-HEADER>") && data.trim_ascii_end().ends_with(b"</SEC-HEADER>")
    } else {
        data.starts_with(b"<SEC-DOCUMENT>")
            && data.windows(acc.len()).any(|v| v == acc.as_bytes())
            && data.trim_ascii_end().ends_with(b"</SEC-DOCUMENT>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn select_exact_instance_or_bounded_fallback() -> Result<()> {
        let (row, mut d) = crate::resolve::tests::sample();
        let cell =
            json!({"file":{"desc":"EXTRACTED XBRL INSTANCE DOCUMENT","type":"XML","doc":"a.xml"}});
        let set = |d: &mut Value, entries: Value| -> Result<()> {
            *d.pointer_mut("/filingDocs").ok_or("missing files")? =
                json!({"data-files":{"files":entries}});
            Ok(())
        };
        set(&mut d, json!([cell]))?;
        if filename(&d, &row.accession)? != "a.xml" {
            return Err("wrong file".into());
        }
        set(&mut d, json!([cell, cell]))?;
        if filename(&d, &row.accession).is_ok() {
            return Err("duplicate XML accepted".into());
        }
        let mut bad = cell;
        *bad.pointer_mut("/file/doc").ok_or("missing file")? = json!("../a.xml");
        set(&mut d, json!([bad]))?;
        if filename(&d, &row.accession).is_ok() {
            return Err("unsafe filename".into());
        }
        *d.pointer_mut("/filingDocs").ok_or("missing files")? = json!({"format-files":{"files":[{"doc":format!("{}.txt",row.accession),"size":198295181}]}});
        if !filename(&d, &row.accession)?.ends_with(".hdr.sgml") {
            return Err("oversized document".into());
        }
        Ok(())
    }
    #[test]
    fn only_the_delivery_script_can_differ() {
        let (row, _) = crate::resolve::tests::sample();
        let text=b"<SEC-DOCUMENT>\n<SEC-HEADER>\nACCESSION NUMBER: 0000000001-26-000001\nCONFORMED SUBMISSION TYPE: 10-K\nFILED AS OF DATE: 20260119\nCONFORMED PERIOD OF REPORT: 20251231\nCENTRAL INDEX KEY: 0000000002\n</SEC-HEADER>\n<DOCUMENT>\n<TYPE>10-K\n<SEQUENCE>1\n<FILENAME>both.htm\n<TEXT><body>9</body></TEXT></DOCUMENT></SEC-DOCUMENT>";
        assert!(
            submission(
                &row,
                br#"<body>9<script type="text/javascript"  src="/a/b-c"></script></body>"#,
                text
            )
            .is_ok()
        );
        assert!(submission(&row, b"<body>8</body>", text).is_err());
        assert!(!valid_response("x.xml", &row.accession, b"<xbrl>"));
        assert!(!identical_primary(
            r#"<script type="text/javascript"  src="/a">changed</script></body>"#,
            "</body>"
        ));
    }
    #[test]
    fn prior_selection_requires_a_complete_unchanged_manifest() -> Result<()> {
        let (row, _) = crate::resolve::tests::sample();
        let path = tempfile::NamedTempFile::new()?;
        let entry = json!({"cik":row.cik,"accession":row.accession,"status":"review","raw_hash":row.raw_hash});
        let rows = &[row];
        for invalid in [
            String::new(),
            format!("{entry}\n{entry}"),
            entry.to_string().replace("review", "other"),
            entry
                .to_string()
                .replace("\"raw_hash\":\"\"", "\"raw_hash\":\"changed\""),
        ] {
            std::fs::write(path.path(), invalid)?;
            if selected(rows, path.path()).is_ok() {
                return Err("accepted invalid prior".into());
            }
        }
        std::fs::write(path.path(), entry.to_string())?;
        if selected(rows, path.path())?.len() != 1 {
            return Err("missing supplement selection".into());
        }
        Ok(())
    }
}

// Some SEC deliveries lose angle brackets. Use only the untouched primary
// and the exact named XML instance in a matching complete submission. Never
// insert punctuation into a broken statement, guess an amount or ignore text.
pub(super) fn recover<'a>(
    row: &Row,
    raw: &[u8],
    full: &'a [u8],
    instance: &str,
) -> Result<(&'a [u8], &'a [u8])> {
    let text = std::str::from_utf8(full)?;
    let (_, docs) = text
        .split_once("</SEC-HEADER>")
        .ok_or("missing SEC header")?;
    let first = docs
        .split_once("<DOCUMENT>")
        .and_then(|(_, t)| t.split_once("</DOCUMENT>"))
        .ok_or("missing document")?
        .0;
    let wrapped = first
        .split_once("<TEXT>")
        .and_then(|(_, t)| t.split_once("</TEXT>"))
        .ok_or("missing primary text")?
        .0
        .trim();
    submission(row, wrapped.as_bytes(), full)?;
    let original = wrapped
        .strip_prefix("<XBRL>")
        .and_then(|s| s.strip_suffix("</XBRL>"))
        .ok_or("missing inline wrapper")?
        .trim();
    if !delivery_matches(std::str::from_utf8(raw)?.trim(), original) {
        return Err("primary changes exceed delivery damage".into());
    }
    let mut found = None;
    for part in docs.split("<DOCUMENT>").skip(1) {
        let (meta, body) = part.split_once("<TEXT>").ok_or("missing document text")?;
        if field(meta, "<FILENAME>") != Some(instance) {
            continue;
        }
        if found.is_some() || field(meta, "<TYPE>") != Some("XML") {
            return Err("ambiguous instance".into());
        }
        found = Some(
            body.split_once("</TEXT>")
                .ok_or("missing instance")?
                .0
                .trim()
                .strip_prefix("<XML>")
                .and_then(|s| s.strip_suffix("</XML>"))
                .ok_or("invalid XML wrapper")?
                .trim(),
        );
    }
    Ok((original.as_bytes(), found.ok_or("missing XML")?.as_bytes()))
}
fn delivery_matches(raw: &str, original: &str) -> bool {
    let mut input = raw.to_owned();
    if let Some((before, tail)) = raw.rsplit_once("<script type=\"text/javascript\"  src=\"/") {
        let Some((_, after)) = tail.split_once("\"></script>") else {
            return false;
        };
        input = format!("{before}{after}");
        if !identical_primary(raw, &input) {
            return false;
        }
    }
    let mut delivered = input.bytes().peekable();
    let mut dropped = 0usize;
    for b in original.bytes() {
        if delivered.peek() == Some(&b) {
            delivered.next();
        } else if b == b'>' {
            dropped = dropped.saturating_add(1);
        } else {
            return false;
        }
    }
    delivered.next().is_none() && dropped <= 512
}
#[cfg(test)]
mod recovery_tests {
    use super::delivery_matches;
    #[test]
    fn cannot_change_digits_or_reorder_text_during_recovery() {
        assert!(delivery_matches("<html>45</html", "<html>45</html>"));
        assert!(!delivery_matches("<html>54</html", "<html>45</html>"));
        assert!(!delivery_matches("<html>45</html>", "<html>4</html>"));
    }
}
