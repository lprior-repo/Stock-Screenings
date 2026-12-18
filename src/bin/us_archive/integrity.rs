//! Validate filing item references against rendered lines, independently of
//! the object hash. Headings are one-based and excluded from body digests.
use super::{Digest, Result, Sha256};
use serde_json::Value;

pub(super) fn check_items(report: &Value) -> Result<()> {
    let lines = report
        .get("lines")
        .and_then(Value::as_array)
        .ok_or("missing rendered lines")?;
    let items = report
        .get("items")
        .and_then(Value::as_array)
        .ok_or("missing item list")?;
    for item in items {
        let offset = |name: &str| -> Result<usize> {
            Ok(usize::try_from(
                item.get(name)
                    .and_then(Value::as_u64)
                    .ok_or("invalid item offset")?,
            )?)
        };
        let start = offset("heading_line")?;
        let end = offset("end_line_inclusive")?;
        let heading = start
            .checked_sub(1)
            .and_then(|at| lines.get(at))
            .and_then(Value::as_str)
            .ok_or("heading out of bounds")?;
        if Some(heading) != item.get("heading").and_then(Value::as_str) {
            return Err("item heading mismatch".into());
        }
        let mut digest = Sha256::new();
        for (n, line) in lines
            .get(start..end)
            .ok_or("invalid item body range")?
            .iter()
            .enumerate()
        {
            if n > 0 {
                digest.update(b"\n");
            }
            digest.update(line.as_str().ok_or("non-text item body")?.as_bytes());
        }
        let expected = format!("{:x}", digest.finalize());
        if Some(expected.as_str()) != item.get("body_sha256").and_then(Value::as_str) {
            return Err("item body digest mismatch".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn validate_heading_bounds_and_multiline_body_hash() -> Result<()> {
        let report = json!({"lines":["cover","Item 1","first","second","Item 2"],
            "items":[{"heading":"Item 1","heading_line":2,"end_line_inclusive":4,
                "body_sha256":screener::model::sha256(b"first\nsecond")},
                {"heading":"Item 2","heading_line":5,"end_line_inclusive":5,
                "body_sha256":screener::model::sha256(b"")}]});
        check_items(&report)?;
        for (path, bad) in [
            ("/lines/2", json!("changed")),
            ("/items/0/heading", json!("wrong heading")),
            ("/items/0/heading_line", json!(0)),
            ("/items/0/end_line_inclusive", json!(1)),
            ("/items/0/end_line_inclusive", json!(6)),
            ("/items/1/body_sha256", Value::Null),
        ] {
            let mut changed = report.clone();
            *changed.pointer_mut(path).ok_or("fixture field missing")? = bad;
            if check_items(&changed).is_ok() {
                return Err(format!("accepted bad {path}").into());
            }
        }
        Ok(())
    }
}
