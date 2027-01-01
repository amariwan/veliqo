use super::*;

#[test]
fn coverage_measurement_does_not_imply_target_met() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coverage.json");
    let gate = json!({"artifact":path});
    assert_eq!(coverage_criterion(&gate, "PASS"), "NOT VERIFIED");
    std::fs::write(&path, br#"{"target_met":false}"#).unwrap();
    assert_eq!(coverage_criterion(&gate, "PASS"), "FAIL");
    std::fs::write(path, br#"{"target_met":true}"#).unwrap();
    assert_eq!(coverage_criterion(&gate, "PASS"), "PASS");
    assert_eq!(coverage_criterion(&gate, "FAIL"), "NOT VERIFIED");
}

#[test]
fn mutation_results_require_executed_and_caught_mutants() {
    let mut outcomes = json!({
        "total_mutants": 1, "caught": 1, "unviable": 0, "missed": 0, "timeout": 0,
        "outcomes": [
            {"scenario": "Baseline", "summary": "Success"},
            {"scenario": {"Mutant": {"file": "src/file.rs"}}, "summary": "CaughtMutant"}
        ]
    });
    assert!(mutation_outcomes_valid(
        outcomes.to_string().as_bytes(),
        "src/file.rs"
    ));
    assert!(!mutation_outcomes_valid(
        outcomes.to_string().as_bytes(),
        "other.rs"
    ));
    outcomes["outcomes"][1]["summary"] = json!("MissedMutant");
    assert!(!mutation_outcomes_valid(
        outcomes.to_string().as_bytes(),
        "src/file.rs"
    ));
    assert!(!mutation_outcomes_valid(b"{}", "src/file.rs"));
}
#[cfg(unix)]
#[test]
fn status_requires_revision_and_intact_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("test.log");
    std::fs::write(&log, b"passed").unwrap();
    let result = json!({"name":"test","status":"pass","exit_code":0,"command":["test"],"source_sha256":"a",
            "source_unchanged":true,"revision":"r","log_sha256":sha256(b"passed")});
    let document = json!({"source_sha256":"a","results":[result]});
    let path = dir.path().join("test.json");
    std::fs::write(&path, document.to_string()).unwrap();
    let gate = json!({"id":"test","result":path,"argv":["test"]});
    assert_eq!(gate_status(&gate, "a", "r", None), "PASS");
    assert_eq!(
        gate_status(&gate, "a", "r", Some("missing")),
        "NOT VERIFIED"
    );
    assert_eq!(gate_status(&gate, "a", "other", None), "NOT VERIFIED");
    std::fs::write(log, b"changed").unwrap();
    assert_eq!(gate_status(&gate, "a", "r", None), "NOT VERIFIED");
}

#[cfg(unix)]
#[test]
fn current_format_status_requires_binding_and_intact_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("test.log");
    std::fs::write(&log, b"passed").unwrap();
    let document = json!({"name":"test","status":"verified","exit_code":0,"command":["test"],
        "source_sha256":"a","source_unchanged":true,"revision":"r","manifest_sha256":"m",
        "artifacts":{},"log_sha256":sha256(b"passed")});
    let path = dir.path().join("test.json");
    std::fs::write(&path, document.to_string()).unwrap();
    let gate = json!({"id":"test","result":path,"argv":["test"]});
    assert_eq!(gate_status(&gate, "a", "r", Some("m")), "PASS");
    assert_eq!(gate_status(&gate, "a", "r", Some("other")), "NOT VERIFIED");
    assert_eq!(gate_status(&gate, "a", "other", Some("m")), "NOT VERIFIED");
    let mut failed = document.clone();
    failed["status"] = json!("failed");
    failed["exit_code"] = json!(1);
    std::fs::write(&path, failed.to_string()).unwrap();
    assert_eq!(gate_status(&gate, "a", "r", Some("m")), "FAIL");
    std::fs::write(&log, b"changed").unwrap();
    std::fs::write(&path, document.to_string()).unwrap();
    assert_eq!(gate_status(&gate, "a", "r", Some("m")), "NOT VERIFIED");
}

#[cfg(not(unix))]
#[test]
fn status_rejects_evidence_without_secure_publication_reads() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("test.log");
    std::fs::write(&log, b"passed").unwrap();
    let result = json!({"name":"test","status":"pass","exit_code":0,"command":["test"],"source_sha256":"a",
            "source_unchanged":true,"revision":"r","log_sha256":sha256(b"passed")});
    let path = dir.path().join("test.json");
    std::fs::write(
        &path,
        json!({"source_sha256":"a","results":[result]}).to_string(),
    )
    .unwrap();
    let gate = json!({"id":"test","result":path,"argv":["test"]});
    assert_eq!(gate_status(&gate, "a", "r", None), "NOT VERIFIED");
}
