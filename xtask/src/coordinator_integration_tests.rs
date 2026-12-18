use super::*;
use crate::coordinator_snapshot::{SnapshotIdentity, SnapshotManifest};
use std::os::unix::fs::symlink;

fn fixture() -> Result<(tempfile::TempDir, PathBuf, Snapshot, PathBuf)> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().join("active");
    let workspace = temp.path().join("worker");
    let state = temp.path().join("state");
    for dir in [&base, &workspace] {
        fs::create_dir_all(dir.join("src"))?;
        fs::write(dir.join("src/a.rs"), "original a")?;
        fs::write(dir.join("src/b.rs"), "original b")?;
    }
    let sources = vec!["src".into()];
    let files = coordinator_snapshot::file_hashes(&workspace, &sources)?;
    let snapshot = Snapshot {
        workspace,
        target: temp.path().join("target"),
        manifest: SnapshotManifest {
            schema: 1,
            identity: SnapshotIdentity {
                head: "test".into(),
                source_sha256: "test".into(),
                toolchain: "test".into(),
                host: "test".into(),
            },
            sources,
            files,
        },
    };
    Ok((temp, base, snapshot, state))
}

#[test]
fn integrates_updates_additions_and_deletions_with_backups() -> Result<()> {
    let (_temp, base, snapshot, state) = fixture()?;
    fs::write(snapshot.workspace.join("src/a.rs"), "new a")?;
    fs::remove_file(snapshot.workspace.join("src/b.rs"))?;
    fs::create_dir(snapshot.workspace.join("src/nested"))?;
    fs::write(snapshot.workspace.join("src/nested/c.rs"), "new c")?;
    let changed = integrate_in(&base, &snapshot, |_| true, &state)?;
    assert_eq!(changed, ["src/a.rs", "src/b.rs", "src/nested/c.rs"]);
    assert_eq!(fs::read(base.join("src/a.rs"))?, b"new a");
    assert!(!base.join("src/b.rs").exists());
    assert_eq!(fs::read(base.join("src/nested/c.rs"))?, b"new c");
    let txn = fs::read_dir(&state)?
        .filter_map(|e| e.ok())
        .find(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .ok_or("missing transaction")?;
    assert_eq!(fs::read(txn.path().join("backup-0"))?, b"original a");
    assert_eq!(fs::read(txn.path().join("backup-1"))?, b"original b");
    assert!(integrate_in(&base, &snapshot, |_| true, &state)?.is_empty());
    Ok(())
}

#[test]
fn conflicts_and_unauthorized_changes_write_nothing() -> Result<()> {
    let (_temp, base, snapshot, state) = fixture()?;
    fs::write(snapshot.workspace.join("src/a.rs"), "new a")?;
    fs::write(snapshot.workspace.join("src/b.rs"), "new b")?;
    fs::write(base.join("src/b.rs"), "other engineer")?;
    assert!(integrate_in(&base, &snapshot, |_| true, &state).is_err());
    assert_eq!(fs::read(base.join("src/a.rs"))?, b"original a");
    assert_eq!(fs::read(base.join("src/b.rs"))?, b"other engineer");
    fs::write(base.join("src/b.rs"), "original b")?;
    assert!(integrate_in(&base, &snapshot, |path| path != "src/b.rs", &state).is_err());
    assert_eq!(fs::read(base.join("src/a.rs"))?, b"original a");
    Ok(())
}

#[test]
fn rejects_worker_files_outside_the_snapshot() -> Result<()> {
    let (_temp, base, snapshot, state) = fixture()?;
    fs::write(snapshot.workspace.join("src/a.rs"), "new a")?;
    fs::write(snapshot.workspace.join("unexpected.txt"), "outside scope")?;
    assert!(integrate_in(&base, &snapshot, |_| true, &state).is_err());
    assert_eq!(fs::read(base.join("src/a.rs"))?, b"original a");
    Ok(())
}

#[test]
fn rejects_symlinks_in_worker_or_active_checkout() -> Result<()> {
    let (temp, base, snapshot, state) = fixture()?;
    fs::remove_file(snapshot.workspace.join("src/a.rs"))?;
    symlink(temp.path(), snapshot.workspace.join("src/a.rs"))?;
    assert!(integrate_in(&base, &snapshot, |_| true, &state).is_err());
    fs::remove_file(snapshot.workspace.join("src/a.rs"))?;
    fs::write(snapshot.workspace.join("src/a.rs"), "new a")?;
    fs::remove_file(base.join("src/a.rs"))?;
    symlink(temp.path(), base.join("src/a.rs"))?;
    assert!(integrate_in(&base, &snapshot, |_| true, &state).is_err());
    Ok(())
}

#[test]
fn recovers_an_interrupted_swap_without_losing_original() -> Result<()> {
    let (_temp, base, _snapshot, state) = fixture()?;
    let dir = state.join("txn-test");
    fs::create_dir_all(&dir)?;
    let root = native::root(&base)?;
    let parent = native::parent(&root, "src/a.rs", false)?.ok_or("missing parent")?;
    let tmp = temp("txn-test", 0);
    let journal = Journal {
        schema: 1,
        root: fs::canonicalize(&base)?
            .to_str()
            .ok_or("invalid root")?
            .to_owned(),
        root_id: native::identity(&root)?,
        committed: false,
        operations: vec![Operation {
            path: "src/a.rs".into(),
            before: Some(sha256(b"original a")),
            after: Some(sha256(b"new a")),
            mode: 0o644,
            prepared: true,
        }],
    };
    persist(&dir, &journal)?;
    native::write(&parent, &tmp, b"new a", 0o644)?;
    native::rename(&parent, &tmp, &parent, "a.rs", true)?;
    recover_locked(&root, &base, &state)?;
    assert_eq!(fs::read(base.join("src/a.rs"))?, b"original a");
    assert_eq!(fs::read(dir.join("staged-0"))?, b"new a");
    recover_locked(&root, &base, &state)?;
    Ok(())
}

#[test]
fn restores_concurrent_edits_displaced_by_a_swap_or_deletion() -> Result<()> {
    let (_temp, base, _snapshot, state) = fixture()?;
    let dir = state.join("txn-test");
    fs::create_dir_all(&dir)?;
    let root = native::root(&base)?;
    let parent = native::parent(&root, "src/a.rs", false)?.ok_or("missing parent")?;
    let journal = Journal {
        schema: 1,
        root: fs::canonicalize(&base)?
            .to_str()
            .ok_or("invalid root")?
            .to_owned(),
        root_id: native::identity(&root)?,
        committed: false,
        operations: vec![
            Operation {
                path: "src/a.rs".into(),
                before: Some(sha256(b"original a")),
                after: Some(sha256(b"new a")),
                mode: 0o644,
                prepared: true,
            },
            Operation {
                path: "src/b.rs".into(),
                before: Some(sha256(b"original b")),
                after: None,
                mode: 0o644,
                prepared: true,
            },
        ],
    };
    persist(&dir, &journal)?;
    fs::write(base.join("src/a.rs"), "concurrent a")?;
    fs::write(base.join("src/b.rs"), "concurrent b")?;
    native::write(&parent, &temp("txn-test", 0), b"new a", 0o644)?;
    native::rename(&parent, &temp("txn-test", 0), &parent, "a.rs", true)?;
    native::rename(&parent, "b.rs", &parent, &temp("txn-test", 1), false)?;
    recover_locked(&root, &base, &state)?;
    assert_eq!(fs::read(base.join("src/a.rs"))?, b"concurrent a");
    assert_eq!(fs::read(base.join("src/b.rs"))?, b"concurrent b");
    assert_eq!(fs::read(dir.join("staged-0"))?, b"new a");
    Ok(())
}

#[test]
fn never_replays_a_linked_worktrees_journal_against_another_checkout() -> Result<()> {
    let (tempdir, base, _snapshot, state) = fixture()?;
    let dir = state.join("txn-test");
    fs::create_dir_all(&dir)?;
    let root = native::root(&base)?;
    let journal = Journal {
        schema: 1,
        root: fs::canonicalize(&base)?
            .to_str()
            .ok_or("invalid root")?
            .to_owned(),
        root_id: native::identity(&root)?,
        committed: false,
        operations: vec![],
    };
    persist(&dir, &journal)?;
    let other = tempdir.path().join("other");
    fs::create_dir(&other)?;
    recover_locked(&native::root(&other)?, &other, &state)?;
    assert!(!dir.join("recovered").exists());
    Ok(())
}
