use super::*;
use serde_json::json;

#[cfg(unix)]
#[test]
fn only_intact_matching_records_promote_capabilities() {
    let dir = tempfile::tempdir().unwrap();
    let log = b"native test passed\n";
    std::fs::write(dir.path().join("apfs.log"), log).unwrap();
    let mut item = json!({"schema":1,"name":"apfs","scope":"native tests","status":"verified",
            "exit_code":0,"source_unchanged":true,"source_sha256":"current","revision":"revision",
            "native_apfs":true,"log_sha256":sha256(log),"artifacts":{}});
    let dest = dir.path().join("results.md");
    let save = |v: &Value| std::fs::write(dir.path().join("apfs.json"), v.to_string()).unwrap();
    save(&item);
    render_at(Some(dir.path()), &dest, None, "current", "revision").unwrap();
    assert!(
        std::fs::read_to_string(&dest)
            .unwrap()
            .contains("APFS content and metadata | partially verified")
    );
    std::fs::write(dir.path().join("apfs.log"), b"changed").unwrap();
    render_at(Some(dir.path()), &dest, None, "current", "revision").unwrap();
    assert!(
        std::fs::read_to_string(&dest)
            .unwrap()
            .contains("| apfs | native tests | unverified")
    );
    item["source_sha256"] = json!("old");
    save(&item);
    render_at(Some(dir.path()), &dest, None, "current", "revision").unwrap();
    assert!(
        std::fs::read_to_string(&dest)
            .unwrap()
            .contains("| apfs | native tests | stale")
    );
}

#[cfg(not(unix))]
#[test]
fn evidence_without_secure_publication_reads_is_unverified() {
    let dir = tempfile::tempdir().unwrap();
    let log = b"native test passed\n";
    std::fs::write(dir.path().join("apfs.log"), log).unwrap();
    let item = json!({"schema":1,"name":"apfs","scope":"native tests","status":"verified",
            "exit_code":0,"source_unchanged":true,"source_sha256":"current","revision":"revision",
            "native_apfs":true,"log_sha256":sha256(log),"artifacts":{}});
    assert_eq!(
        status(&item, dir.path(), "current", "revision"),
        "unverified"
    );
}

#[test]
fn missing_required_artifact_is_unverified() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("benchmark.log"), b"ok").unwrap();
    let item = json!({"name":"benchmark","status":"verified","exit_code":0,"source_unchanged":true,
            "source_sha256":"a","revision":"b","log_sha256":sha256(b"ok"),"artifacts":{}});
    assert_eq!(status(&item, dir.path(), "a", "b"), "unverified");
}
