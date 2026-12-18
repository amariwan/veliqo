use super::*;
#[test]
fn parses_last_valid_action() {
    assert_eq!(
        action("noise\n{\"action\":\"done\",\"summary\":\"ok\"}\ntrailer")["summary"],
        "ok"
    );
    assert_eq!(action("invalid")["action"], "blocked");
}
#[test]
fn completion_and_stall_write_handoffs() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("target/log");
    let done = supervise(
        "printf '%s\\n' '{\"action\":\"done\",\"summary\":\"ok\"}'",
        dir.path(),
        4,
        5,
        &log,
    )
    .unwrap();
    assert_eq!(done["status"], "completed");
    let blocked = supervise(
        "printf '%s\\n' '{\"action\":\"command\",\"command\":\"true\"}'",
        dir.path(),
        8,
        5,
        &log,
    )
    .unwrap();
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["reason"], "repeated command: true");
}
