use super::*;
#[test]
fn benchmark_parser_rejects_missing_fields() {
    assert_eq!(captures(r"value=(\d+)", "value=42").unwrap(), ["42"]);
    assert!(captures(r"value=(\d+)", "value=none").is_err());
}
