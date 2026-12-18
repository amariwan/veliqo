use super::*;

#[test]
fn legacy_measurement_contract() -> Result<()> {
    let fixture = include_str!("../tests/golden/core-sdk-planning.json").trim();
    let result = planning_result(&format!("diagnostic\nBENCH_JSON={fixture}\n"), 8192)?;
    assert_eq!(result["whole_speedup"], 2.0);
    assert_eq!(result["partial_speedup"], 3.0);
    assert_eq!(result["document_bytes"], 8192);
    assert!(planning_result("BENCH_JSON={}\nBENCH_JSON={}", 1).is_err());
    assert!(planning_result("BENCH_JSON={}", 1).is_err());
    for value in ["0", "2", "32", "bad"] {
        assert!(rounds(value).is_err());
    }
    assert_eq!(rounds("31")?, 31);
    Ok(())
}
