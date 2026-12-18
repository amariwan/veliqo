use super::*;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn service_definition_is_idempotent_and_preserves_other_files() -> io::Result<()> {
    let directory =
        std::env::temp_dir().join(format!("veliqo-service-test-{}", std::process::id()));
    fs::create_dir(&directory)?;
    let path = directory.join("service");
    let result = (|| {
        assert!(write_service(&path, "definition")?);
        assert!(!write_service(&path, "definition")?);
        assert!(write_service(&path, "different").is_err());
        assert_eq!(fs::read_to_string(&path)?, "definition");
        Ok(())
    })();
    fs::remove_dir_all(directory)?;
    result
}

#[test]
fn windows_task_runs_as_user_without_a_time_limit() {
    let task = task_xml(r"C:\Tools & Apps\veliqo.exe", r"C:\State\A&B", r"PC\user");
    assert!(task.contains("Tools &amp; Apps"));
    assert!(task.contains("A&amp;B"));
    assert!(task.contains("<LogonType>InteractiveToken</LogonType>"));
    assert!(task.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    assert!(task.contains("<RestartOnFailure>"));
}
