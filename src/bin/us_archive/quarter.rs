//! Check identity before treating extracted quarterly sections as usable.
//! Multi-issuer filings may be valid while still needing allocation by context.
use screener::dossier::types::IxbrlDocument;
use std::collections::BTreeSet;

pub(super) fn issues(doc: Option<&IxbrlDocument>, cik: &str, form: &str) -> BTreeSet<String> {
    let mut issues = BTreeSet::new();
    let Some(doc) = doc else {
        issues.insert("quarterly inline cover unavailable".into());
        return issues;
    };
    let mut forms = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut flags = BTreeSet::new();
    for fact in doc.facts.iter().filter(|f| !f.nil) {
        match fact.concept.as_str() {
            "dei:DocumentType" => {
                forms.insert(fact.text.trim().to_ascii_uppercase());
            }
            "dei:AmendmentFlag" => {
                flags.insert(fact.amendment_flag());
            }
            "dei:EntityCentralIndexKey" => {
                let text = fact.text.trim();
                if text.len() > 10
                    || !text.bytes().all(|b| b.is_ascii_digit())
                    || text.trim_start_matches('0').is_empty()
                {
                    issues.insert("invalid cover CIK".into());
                }
                let id = text.trim_start_matches('0');
                ids.insert(id);
                let ok = doc.contexts.get(&fact.context_ref).is_some_and(|ctx| {
                    matches!(
                        ctx.entity_scheme.as_str(),
                        "http://www.sec.gov/CIK" | "https://www.sec.gov/CIK"
                    ) && ctx.entity_id.trim_start_matches('0') == id
                });
                if !ok {
                    issues.insert("cover CIK lacks a matching SEC context".into());
                }
            }
            _ => {}
        }
    }
    if ids.len() > 1 {
        issues.insert("multiple cover CIKs require issuer-specific attribution".into());
    }
    if !ids.contains(cik.trim_start_matches('0')) {
        issues.insert("expected CIK missing from quarterly cover".into());
    }
    if forms.len() != 1 || !forms.contains(form) {
        issues.insert("quarterly document type missing or inconsistent with form".into());
    }
    if flags != BTreeSet::from([Some(form.ends_with("/A"))]) {
        issues.insert("quarterly amendment flag missing or inconsistent with form".into());
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use screener::dossier::ixbrl::parse_ixbrl;
    #[test]
    fn quarter_preserves_multi_filer_scope_and_rejects_inconsistent_amendments()
    -> super::super::Result<()> {
        let doc=parse_ixbrl(br#"<html>
          <xbrli:context id="a"><xbrli:entity><xbrli:identifier scheme="http://www.sec.gov/CIK">0000000001</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:instant>2025-03-31</xbrli:instant></xbrli:period></xbrli:context>
          <ix:nonNumeric name="dei:DocumentType" contextRef="a">10-Q</ix:nonNumeric>
          <ix:nonNumeric name="dei:AmendmentFlag" contextRef="a">false</ix:nonNumeric>
          <ix:nonNumeric name="dei:EntityCentralIndexKey" contextRef="a">1</ix:nonNumeric></html>"#)?;
        assert!(issues(Some(&doc), "0000000001", "10-Q").is_empty());
        assert!(!issues(Some(&doc), "0000000002", "10-Q").is_empty());
        assert!(!issues(Some(&doc), "0000000001", "10-Q/A").is_empty());
        let mut joint = doc;
        let mut second = joint.facts.last().ok_or("missing CIK")?.clone();
        second.text = "2".into();
        joint.facts.push(second);
        let flags = issues(Some(&joint), "0000000001", "10-Q");
        assert!(flags.contains("multiple cover CIKs require issuer-specific attribution"));
        assert!(flags.contains("cover CIK lacks a matching SEC context"));
        Ok(())
    }
}
