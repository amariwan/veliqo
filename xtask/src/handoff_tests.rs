use super::*;
#[test]
fn rejects_invalid_and_escaping_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("handoff.json");
    let value = serde_json::json!({
        "task_id": "a", "status": "completed", "owner": "b", "summary": "c",
        "changes": [{"path": "../outside", "kind": "modified"}],
        "verification": [], "remaining_risks": []
    });
    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(load(path.to_str().unwrap()).is_err());
}
#[test]
fn accepts_example() {
    let path = root().join("xtask/tests/golden/handoff.json");
    assert!(load(path.to_str().unwrap()).is_ok());
}
