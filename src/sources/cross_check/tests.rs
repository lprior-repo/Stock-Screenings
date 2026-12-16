use super::*;
use serde_json::json;

fn body(bytes: &str) -> Result<RawPayload> {
    RawPayload::new(
        "test",
        Dataset::TreasuryYield,
        None,
        "2026-12-16T00:00:00Z",
        bytes.as_bytes().to_vec(),
    )
}

fn dgs(csv: &str) -> Result<MacroSeries> {
    fred::public_csv(
        &body(csv)?,
        "DGS10",
        "2026-12-01",
        "2026-12-15",
        &mut vec![],
    )
}

#[test]
fn exact_series_scope_and_duplication_are_checked() -> Result<()> {
    let data = dgs(
        "observation_date,DGS10\n2026-11-30,1\n2026-12-01,4.12345\n2026-12-02,\n2026-12-16,5\n",
    )?;
    assert_eq!(data.observations.len(), 2);
    assert_eq!(
        data.observations.first().and_then(|o| o.value.amount()),
        Some(Decimal::new(412345, 5))
    );
    assert_eq!(
        data.observations.last().and_then(|o| o.value.amount()),
        None
    );
    for csv in [
        "observation_date,DGS3MO\n2026-12-15,1",
        "observation_date,DGS10\n2026-12-15,1\n2026-12-15,2",
        "observation_date,DGS10\n2026-12-15,1\n2026-12-14,2",
        "observation_date,DGS10\n2026-12-16,1",
    ] {
        assert!(dgs(csv).is_err());
    }
    Ok(())
}

#[test]
fn treasury_dispute_does_not_expose_the_previous_close() -> Result<()> {
    let (long, short) = public::treasury(
        &body("Date,3 Mo,10 Yr\n12/15/2026,1,4.861\n12/14/2026,2,4.85")?,
        "2026",
    )?;
    let mut data = dgs("observation_date,DGS10\n2026-12-14,4.85\n2026-12-15,4.86")?;
    let mut gaps = vec![];
    let check = compare(&mut data, "2026-12-15", Some(&long), &mut gaps)?;
    assert_eq!(check.status, "conflict");
    assert_eq!(check.matching_dates, 1);
    assert_eq!(check.conflicts, 1);
    assert_eq!(
        gaps.first().map(|g| g.code.as_str()),
        Some("macro_source_conflict")
    );
    assert!(data.observations.is_empty());
    assert_eq!(short.get("2026-12-15"), Some(&Some(Decimal::ONE)));
    assert!(
        public::treasury(
            &body("Date,3 Mo,10 Yr,10 Yr\n12/15/2026,1,4.86,4.86")?,
            "2026"
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn publication_lag_is_not_a_date_match_or_a_disagreement() -> Result<()> {
    let mut data = dgs("observation_date,DGS10\n2026-12-14,4.85")?;
    let points = Points::from([
        ("2026-12-14".into(), Some(Decimal::new(485, 2))),
        ("2026-12-15".into(), Some(Decimal::ONE)),
    ]);
    let check = compare(&mut data, "2026-12-15", Some(&points), &mut vec![])?;
    assert_eq!(check.status, "publisher_newer");
    assert_eq!(check.conflicts, 0);
    assert_eq!(check.comparison_on_same_date, Some(Decimal::new(485, 2)));
    assert_eq!(
        compare(&mut data, "2026-12-14", Some(&points), &mut vec![])?.status,
        "matched"
    );
    assert_eq!(
        compare(&mut data, "2026-12-15", None, &mut vec![])?.status,
        "unconfirmed"
    );
    Ok(())
}

#[test]
fn seasonal_cpi_identity_and_missing_month_are_preserved() -> Result<()> {
    let series = |id: &str| {
        json!({"status":"REQUEST_SUCCEEDED","Results":{"series":[{"seriesID":id,
        "data":[{"year":"2025","period":"M10","value":"-"},{"year":"2025","period":"M11","value":"325.063"}]}]}}).to_string()
    };
    assert!(public::bls(&body(&series("CUUR0000SA0"))?).is_err());
    let points = public::bls(&body(&series("CUSR0000SA0"))?)?;
    assert_eq!(points.get("2025-10-01"), Some(&None));
    assert_eq!(
        points.get("2025-11-01"),
        Some(&Some(Decimal::new(325063, 3)))
    );
    Ok(())
}

#[test]
fn nasdaq_rejects_wrong_symbol_missing_duplicate_or_invalid_close() -> Result<()> {
    let close = |ticker: &str, data: &[&str]| -> Result<Decimal> {
        let rows: Vec<_> = data
            .iter()
            .map(|v| json!({"date":"12/15/2026","close":v}))
            .collect();
        let payload = body(
            &json!({"status":{"rCode":200},"data":{"symbol":ticker,"totalRecords":rows.len(),
            "tradesTable":{"headers":{"close":"Close/Last"},"rows":rows}}})
            .to_string(),
        )?;
        public::nasdaq(&payload, "ABC", "2026-12-15")
    };
    assert_eq!(close("ABC", &["$12.303"])?, Decimal::new(12303, 3));
    assert!(close("XYZ", &["$12.30"]).is_err());
    for values in [vec!["$12.30", "$12.31"], vec![], vec!["$0"], vec!["12.30"]] {
        assert!(close("ABC", &values).is_err());
    }
    Ok(())
}

#[test]
fn annuals_preserve_signs_missing_lines_and_disputed_totals() -> Result<()> {
    let table = |rows: &[(&str, &str)]| {
        json!({"headers":{"value1":"Period Ending:","value2":"9/3/2025"},
        "rows":rows.iter().map(|(k,v)|json!({"value1":k,"value2":v})).collect::<Vec<_>>()})
    };
    let data = json!({"status":{"rCode":200},"data":{"symbol":"ABC",
        "incomeStatementTable":table(&[("Total Revenue","$1,000"),("Net Income","$100")]),
        "cashFlowTable":table(&[("Net Income","$100"),("Capital Expenditures","-$50"),("Net Cash Flow-Operating","$200")]),
        "balanceSheetTable":table(&[("Total Assets","$1,000"),("Total Liabilities","$900"),("Total Equity","$200")])}});
    let payload = body(&data.to_string())?;
    let years = statements::annuals(&payload, "ABC", "2025-12-31")?;
    let y = years
        .first()
        .ok_or_else(|| Error::Invalid("no period".into()))?;
    assert_eq!(y.period_end, "2025-09-03");
    assert_eq!(
        y.ratios.get("free_cash_margin"),
        Some(&Some(Decimal::new(15, 2)))
    );
    assert_eq!(
        y.arithmetic.get("net_income_across_statements"),
        Some(&"matched")
    );
    assert_eq!(
        y.arithmetic.get("cash_flows_including_fx"),
        Some(&"unavailable")
    );
    assert_eq!(
        y.arithmetic.get("assets_equal_liabilities_plus_equity"),
        Some(&"conflict")
    );
    assert!(statements::annuals(&payload, "ABC", "2025-09-02").is_err());
    assert!(statements::annuals(&payload, "XYZ", "2025-12-31").is_err());
    Ok(())
}

#[test]
fn feed_identities_keep_zero_distinct_from_absence_and_reject_positive_capex() {
    use rust_decimal::Decimal;
    let get = |k: &str| match k {
        "operatingCashFlow" => Some(Decimal::TEN),
        "netCashProvidedByInvestingActivities" | "netCashProvidedByFinancingActivities" => {
            Some(Decimal::ZERO)
        }
        "netChangeInCash" => Some(Decimal::TEN),
        "capitalExpenditure" => Some(Decimal::ONE),
        "freeCashFlow" => Some(Decimal::from(11)),
        _ => None,
    };
    let missing = statements::feed_checks(get);
    assert_eq!(missing.get("cash_flow_bridge"), Some(&"unavailable"));
    assert_eq!(missing.get("free_cash_flow"), Some(&"unavailable"));
    let zero = statements::feed_checks(|key| {
        if key == "effectOfForexChangesOnCash" {
            Some(Decimal::ZERO)
        } else {
            get(key)
        }
    });
    assert_eq!(zero.get("cash_flow_bridge"), Some(&"matched"));
}

#[test]
fn verified_public_close_must_reproduce_the_exact_value_and_scope() -> Result<()> {
    let mut payload=body(&json!({"status":{"rCode":200},"data":{"symbol":"ABC","totalRecords":1,
        "tradesTable":{"headers":{"close":"Close/Last"},"rows":[{"date":"12/15/2026","close":"$12.303"}]}}}).to_string())?;
    payload.reference.dataset = Dataset::Prices;
    payload.reference.subject = Some("ABC".into());
    let actual = Some(Decimal::new(12303, 3));
    verify_nasdaq(&payload, "ABC", "2026-12-15", actual, &[])?;
    assert!(
        verify_nasdaq(
            &payload,
            "ABC",
            "2026-12-15",
            Some(Decimal::new(1230, 2)),
            &[]
        )
        .is_err()
    );
    assert!(verify_nasdaq(&payload, "ABC", "2026-12-14", actual, &[]).is_err());
    payload.reference.subject = Some("XYZ".into());
    assert!(verify_nasdaq(&payload, "ABC", "2026-12-15", actual, &[]).is_err());
    Ok(())
}
