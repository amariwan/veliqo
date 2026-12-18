use super::*;

#[test]
fn planning_rows_require_complete_verified_samples() {
    let mut sample = json!({"files":290,"rounds":3,"plans_equal":true,
            "whole_plain_ms":[3,1,2],"whole_cached_ms":[1,1,1],
            "partial_plain_ms":[6,4,5],"partial_cached_ms":[2,2,2]});
    let historical = json!({"files":290,"results":[
            {"name":"Whole file","speedup":5.64},{"name":"Partial","speedup":5.39}]});
    let rows = planning_rows(&sample, &historical).unwrap();
    assert_eq!(rows[0]["speedup"], 2.0);
    assert_eq!(rows[1]["speedup"], 2.5);
    sample["partial_cached_ms"] = json!([0, 2, 2]);
    assert!(planning_rows(&sample, &historical).is_err());
    sample["partial_cached_ms"] = json!([2, 2]);
    assert!(planning_rows(&sample, &historical).is_err());
}
