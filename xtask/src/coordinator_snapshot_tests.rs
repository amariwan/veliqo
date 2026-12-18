use super::*;
use std::cell::Cell;
use std::os::unix::fs::{PermissionsExt, symlink};

fn digest(base: &Path, sources: &[String]) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(&native::collect(
        base, sources, None,
    )?)?))
}

fn identity(base: &Path, sources: &[String]) -> Result<SnapshotIdentity> {
    Ok(SnapshotIdentity {
        head: "head".into(),
        source_sha256: digest(base, sources)?,
        toolchain: "rustc test".into(),
        host: "test".into(),
    })
}

#[test]
fn reuses_immutable_snapshot_and_isolates_outputs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().join("source");
    let store = temp.path().join("store");
    fs::create_dir_all(base.join("src"))?;
    fs::write(base.join("src/lib.rs"), "original")?;
    let sources = vec!["src".into(), "src/lib.rs".into()];
    let identity = identity(&base, &sources)?;
    let snapshot = create_inner(&base, &store, &sources, &identity, &digest, || {
        Ok("head".into())
    })?;
    assert_eq!(snapshot.manifest.files.len(), 1);
    assert_eq!(snapshot.manifest.files["src/lib.rs"], sha256(b"original"));
    fs::write(base.join("src/lib.rs"), "new development")?;
    fs::write(snapshot.target.join("output"), "build output")?;
    fs::write(snapshot.workspace.join("target/corpus"), "fuzz output")?;
    verify(&snapshot, digest)?;
    let reused = create_inner(&base, &store, &sources, &identity, &digest, || {
        Ok("head".into())
    })?;
    assert_eq!(reused.workspace, snapshot.workspace);
    assert_eq!(
        fs::read(snapshot.workspace.join("src/lib.rs"))?,
        b"original"
    );
    native::unseal_dirs(&snapshot.workspace)?;
    Ok(())
}

#[test]
fn materializes_only_into_an_empty_linked_checkout() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().join("source");
    fs::create_dir_all(base.join("src"))?;
    fs::write(base.join("src/lib.rs"), "original")?;
    let sources = vec!["src".into()];
    let identity = identity(&base, &sources)?;
    let snapshot = create_inner(
        &base,
        &temp.path().join("store"),
        &sources,
        &identity,
        &digest,
        || Ok("head".into()),
    )?;
    let destination = temp.path().join("checkout");
    fs::create_dir(&destination)?;
    fs::write(destination.join(".git"), "gitdir: test")?;
    materialize(&snapshot, &destination, digest)?;
    fs::write(destination.join("src/lib.rs"), "development")?;
    assert_eq!(
        fs::read(snapshot.workspace.join("src/lib.rs"))?,
        b"original"
    );
    assert!(materialize(&snapshot, &destination, digest).is_err());
    native::unseal_dirs(&snapshot.workspace)?;
    Ok(())
}

#[test]
fn rejects_tampering_and_source_links() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().join("source");
    let store = temp.path().join("store");
    fs::create_dir_all(base.join("src"))?;
    fs::write(base.join("src/lib.rs"), "original")?;
    let sources = vec!["src".into()];
    let identity = identity(&base, &sources)?;
    let snapshot = create_inner(&base, &store, &sources, &identity, &digest, || {
        Ok("head".into())
    })?;
    let file = snapshot.workspace.join("src/lib.rs");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    fs::write(&file, "tampered")?;
    assert!(verify(&snapshot, digest).is_err());
    assert!(
        create_inner(&base, &store, &sources, &identity, &digest, || Ok(
            "head".into()
        ))
        .is_err()
    );
    native::unseal_dirs(&snapshot.workspace)?;
    symlink(temp.path(), base.join("src/link"))?;
    assert!(native::collect(&base, &sources, None).is_err());
    assert!(sources_sorted(&["../outside".into()]).is_err());
    Ok(())
}

#[test]
fn rejects_changes_during_copy_and_revision_changes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().join("source");
    let store = temp.path().join("store");
    fs::create_dir_all(base.join("src"))?;
    fs::write(base.join("src/lib.rs"), "original")?;
    let sources = vec!["src".into()];
    let identity = identity(&base, &sources)?;
    let calls = Cell::new(0);
    let changing_digest = |path: &Path, sources: &[String]| {
        if calls.get() == 1 {
            fs::write(base.join("src/lib.rs"), "changed")?;
        }
        calls.set(calls.get() + 1);
        digest(path, sources)
    };
    assert!(
        create_inner(&base, &store, &sources, &identity, &changing_digest, || Ok(
            "head".into()
        ))
        .is_err()
    );
    fs::write(base.join("src/lib.rs"), "original")?;
    let heads = Cell::new(0);
    assert!(
        create_inner(&base, &store, &sources, &identity, &digest, || {
            heads.set(heads.get() + 1);
            Ok(if heads.get() == 1 { "head" } else { "changed" }.into())
        })
        .is_err()
    );
    Ok(())
}
