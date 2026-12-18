use super::*;

#[test]
fn legacy_golden() -> Result<()> {
    let input: Value = serde_json::from_str(include_str!("../tests/golden/coverage-input.json"))?;
    let expected: Value =
        serde_json::from_str(include_str!("../tests/golden/coverage-output.json"))?;
    assert_eq!(report(&input)?, expected);
    let tmp = tempfile::tempdir()?;
    let input_path = tmp.path().join("input.json");
    let output = tmp.path().join("output.json");
    write(&input_path, serde_json::to_vec(&input)?)?;
    assert!(gate(&input_path, &output, true).is_err());
    assert_eq!(json(&output)?, expected);
    Ok(())
}

#[test]
fn invalid_reports_fail() {
    assert!(report(&json!({"data":null})).is_err());
    assert!(report(&json!({"data":[{}]})).is_err());
    assert!(classify(&[&json!({"summary":{"branches":{}}})]).is_err());
}
