use super::*;

#[test]
fn registry_covers_all_requirements_and_objectives() {
    let plan = plan(&BTreeSet::new(), &BTreeSet::new()).unwrap();
    assert_eq!(plan.len(), 18);
    assert!(
        plan.iter()
            .any(|t| t.task.id == "integrity" && t.status == TaskStatus::Ready)
    );
    assert!(
        plan.iter()
            .any(|t| t.task.id == "sdk-progress" && t.status == TaskStatus::Waiting)
    );
    let completed = BTreeSet::from(["sdk".to_owned()]);
    let passed = BTreeSet::from(["sdk-tests".to_owned()]);
    let plan = super::plan(&passed, &completed).unwrap();
    assert!(
        plan.iter()
            .any(|t| t.task.id == "sdk-progress" && t.status == TaskStatus::NeedsVerification)
    );
    assert!(
        plan.iter()
            .any(|t| t.task.id == "sdk" && t.status == TaskStatus::Complete)
    );
}

#[test]
fn passed_jobs_do_not_complete_manual_requirements() {
    let core: CoreRegistry =
        toml::from_str(include_str!("../../verification/core-sdk.toml")).unwrap();
    let jobs = core.jobs.into_iter().map(|j| j.id).collect();
    let plan = plan(&jobs, &BTreeSet::new()).unwrap();
    assert!(
        plan.iter()
            .any(|t| t.task.id == "compression" && t.status == TaskStatus::NeedsVerification)
    );
    assert!(plan.iter().all(|t| t.status != TaskStatus::Complete));
    assert!(super::plan(&BTreeSet::new(), &BTreeSet::from(["sdk".to_owned()])).is_err());
}

#[test]
fn reject_cycles_and_missing_coverage() {
    let core: CoreRegistry =
        toml::from_str(include_str!("../../verification/core-sdk.toml")).unwrap();
    let mut reg: MissionRegistry =
        toml::from_str(include_str!("../../verification/core-sdk-missions.toml")).unwrap();
    let task_id = reg.tasks[0].id.clone();
    reg.tasks[0].depends_on.push(task_id);
    assert!(validate(&reg, &core).is_err());
    reg.tasks[0].depends_on.clear();
    reg.tasks.pop();
    assert!(validate(&reg, &core).is_err());
}

#[test]
fn unchanged_approach_is_bounded_and_scope_is_restricted() {
    let attempt = Attempt {
        number: 1,
        approach: "repair index".into(),
        source_sha256: "a".repeat(64),
        worktree: PathBuf::from("worktree"),
        owned_paths: vec!["crates/core".into()],
        started_unix: 1,
        finished_unix: Some(2),
        pid: None,
        status: AttemptStatus::Failed,
        exit_code: Some(1),
    };
    assert!(retry_allowed(
        std::slice::from_ref(&attempt),
        "repair index"
    ));
    assert!(!retry_allowed(
        &[attempt.clone(), attempt.clone()],
        "repair index"
    ));
    assert!(retry_allowed(
        &[attempt.clone(), attempt],
        "replace index algorithm"
    ));
    assert!(!valid_scope("../crates/core"));
    assert!(!valid_scope("release/evidence.json"));
    assert!(valid_scope("crates/core/src/lib.rs"));
}

#[cfg(unix)]
#[test]
fn adapter_checkpoints_and_requires_a_changed_approach() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    let worktree = temp.path().join("checkout");
    let initialized = Command::new("git")
        .args(["init", "--quiet"])
        .arg(&main)
        .status()
        .unwrap();
    assert!(initialized.success());
    // Build linked-worktree metadata without creating a commit.
    let git_dir = main.join(".git/worktrees/test");
    std::fs::create_dir_all(&git_dir).unwrap();
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/test\n").unwrap();
    std::fs::write(git_dir.join("commondir"), "../..\n").unwrap();
    std::fs::write(
        git_dir.join("gitdir"),
        format!("{}\n", worktree.join(".git").display()),
    )
    .unwrap();
    std::fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", git_dir.display()),
    )
    .unwrap();
    let adapter = temp.path().join("adapter");
    // `exec` keeps the adapter a single process, so the process group is gone
    // as soon as the child is reaped.
    std::fs::write(&adapter, "#!/bin/sh\nexec cat >/dev/null\n").unwrap();
    std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o700)).unwrap();
    let planned = plan(&BTreeSet::new(), &BTreeSet::new())
        .unwrap()
        .into_iter()
        .find(|t| t.task.id == "integrity")
        .unwrap();
    let state = temp.path().join("state");
    let source = "a".repeat(64);
    let run = |approach: &str| {
        execute_in(
            &planned,
            &worktree,
            &state,
            &adapter,
            approach,
            &source,
            &planned.task.owned_paths,
            5,
            &main,
        )
    };
    assert_eq!(
        run("repair validation").unwrap().status,
        AttemptStatus::Proposed
    );
    assert_eq!(run("repair validation").unwrap().number, 2);
    assert!(run("repair validation").is_err());
    assert_eq!(run("replace validation strategy").unwrap().number, 3);
    let saved: Vec<Attempt> = serde_json::from_slice(
        &std::fs::read(state.join("missions/integrity/attempts.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved.len(), 3);
    assert!(
        saved.iter().all(|a| a.status == AttemptStatus::Proposed),
        "{saved:?}"
    );

    let checkpoint = state.join("missions/integrity/attempts.json");
    let mut interrupted = saved;
    interrupted.last_mut().unwrap().approach = planned.task.approaches[0].clone();
    interrupted.last_mut().unwrap().status = AttemptStatus::Running;
    save_attempts(&checkpoint, &interrupted).unwrap();
    assert_eq!(
        next_approach(&planned, &state).unwrap(),
        Some(planned.task.approaches[0].clone())
    );
    interrupted.last_mut().unwrap().status = AttemptStatus::Proposed;
    save_attempts(&checkpoint, &interrupted).unwrap();
    assert_eq!(
        next_approach(&planned, &state).unwrap(),
        Some(planned.task.approaches[1].clone())
    );
    interrupted.last_mut().unwrap().approach = planned.task.approaches[1].clone();
    interrupted[1].approach = planned.task.approaches[0].clone();
    save_attempts(&checkpoint, &interrupted).unwrap();
    assert_eq!(next_approach(&planned, &state).unwrap(), None);
}
