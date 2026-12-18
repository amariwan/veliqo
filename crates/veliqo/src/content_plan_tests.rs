use super::*;
use crate::{core::chunking::Params, persistence::IndexConfig};
use std::sync::atomic::{AtomicU64, Ordering};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "veliqo-content-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(fs::canonicalize(path).unwrap()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create test directory: {error}"),
            }
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn bulk_walk_matches_live_stamps_and_skips_links_and_exclusions() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir_all(root.join("nested")).unwrap();
    fs::create_dir(root.join("excluded")).unwrap();
    let names = [
        root.join("plain"),
        root.join("nested").join("überblick-測試"),
    ];
    for path in &names {
        fs::write(path, b"content").unwrap();
    }
    fs::write(root.join("excluded").join("hidden"), b"content").unwrap();
    symlink(&names[0], root.join("link")).unwrap();
    let options = Options {
        min_size: 1,
        excludes: vec!["excluded".into()],
    };
    let entries = LiveFiles::new(&root, &options)
        .unwrap()
        .collect::<io::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(entries.len(), names.len());
    for entry in entries {
        assert!(names.contains(&entry.path));
        let live = NativeBackend.stamp_path(&entry.path).unwrap();
        assert_eq!(
            FileFingerprint::from_stamp(&entry.stamp),
            FileFingerprint::from_stamp(&live)
        );
    }
}

#[test]
fn policy_scope_is_order_independent_and_versioned() {
    let scope = |root: &Path, options: &Options| {
        PlanScope::for_root(
            root,
            "volume",
            crate::domain::filesystem::FileId { volume: 1, file: 2 },
            options.min_size,
            &options.excludes,
        )
    };
    let a = Options {
        min_size: 1,
        excludes: vec!["x".into(), "y".into()],
    };
    let b = Options {
        min_size: 1,
        excludes: vec!["y".into(), "x".into(), "x".into()],
    };
    assert_eq!(scope(Path::new("/data"), &a), scope(Path::new("/data"), &b));
    assert_ne!(
        scope(Path::new("/data"), &a),
        scope(Path::new("/elsewhere"), &a)
    );
    assert_ne!(
        scope(Path::new("/data"), &a),
        scope(Path::new("/data"), &Options::default())
    );
}

#[test]
fn index_location_is_checked_before_creation() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    let inside = root.join("new").join("index.sqlite");
    assert!(validate_index_location(&root, &inside).is_err());
    assert!(!root.join("new").exists());
    assert!(validate_index_location(&root, &scratch.0.join("index.sqlite")).is_ok());
    #[cfg(unix)]
    {
        let link = scratch.0.join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(validate_index_location(&root, &link.join("index.sqlite")).is_err());
    }
}

#[test]
fn rebuild_hashes_small_size_groups_and_defers_singletons() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    let a = root.join("a");
    let b = root.join("b");
    let singleton = root.join("singleton");
    let large = root.join("large");
    fs::write(&a, b"same").unwrap();
    fs::write(&b, b"same").unwrap();
    fs::write(&singleton, b"unique size").unwrap();
    fs::write(&large, vec![1; EARLY_HASH_LIMIT as usize + 1]).unwrap();
    let config = IndexConfig::new(scratch.0.join("index.sqlite"));
    let index = ChunkIndex::open(&config, Params::default().fingerprint()).unwrap();
    let plan = refresh(&index, &root, &Options::default()).unwrap();
    let a = index.plan_member(plan.scope, &a).unwrap().unwrap().digest;
    let b = index.plan_member(plan.scope, &b).unwrap().unwrap().digest;
    assert!(a.is_some());
    assert_eq!(a, b);
    for path in [singleton, large] {
        assert!(
            index
                .plan_member(plan.scope, &path)
                .unwrap()
                .unwrap()
                .digest
                .is_none()
        );
    }
}

#[test]
fn delta_promotes_singleton_and_removes_deleted_path() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    let a = root.join("a");
    let b = root.join("b");
    fs::write(&a, b"same").unwrap();
    fs::write(&b, b"longer").unwrap();
    let config = IndexConfig::new(scratch.0.join("index.sqlite"));
    let index = ChunkIndex::open(&config, Params::default().fingerprint()).unwrap();
    let options = Options::default();
    let (_, key) = checked_scope(&index, &root, &options).unwrap();
    let entries = [&a, &b].into_iter().map(|path| {
        let stamp = NativeBackend.stamp_path(path)?;
        let entry = FileEntry {
            path: path.clone(),
            stamp,
        };
        Ok(PlanMember {
            path: entry.path.clone(),
            fingerprint: fingerprint(&entry)?,
            digest: None,
        })
    });
    let checkpoint = Checkpoint::untrusted();
    let state = index
        .write_plan(key, None, checkpoint.as_bytes(), true, &[], entries)
        .unwrap();
    fs::write(&b, b"same").unwrap();
    let state = apply(
        &index,
        &root,
        &options,
        key,
        &state,
        std::slice::from_ref(&b),
        &checkpoint,
    )
    .unwrap();
    let a_digest = index.plan_member(key, &a).unwrap().unwrap().digest;
    let b_digest = index.plan_member(key, &b).unwrap().unwrap().digest;
    assert!(a_digest.is_some());
    assert_eq!(a_digest, b_digest);
    fs::remove_file(&b).unwrap();
    let state = apply(
        &index,
        &root,
        &options,
        key,
        &state,
        std::slice::from_ref(&b),
        &checkpoint,
    )
    .unwrap();
    assert_eq!(state.members, 1);
    assert!(index.plan_member(key, &b).unwrap().is_none());
}

#[test]
fn delta_hashes_only_when_a_size_group_can_match() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    let unique = root.join("unique");
    let duplicate = root.join("duplicate");
    const SIZE: usize = 1024 * 1024;
    fs::write(&unique, vec![1; SIZE]).unwrap();
    let index = ChunkIndex::open(&IndexConfig::new(scratch.0.join("index.sqlite")), 1).unwrap();
    let options = Options::default();
    let initial = refresh(&index, &root, &options).unwrap();

    fs::write(&unique, vec![2; SIZE]).unwrap();
    HASH_WORK.with(|work| work.set((0, 0)));
    let (_, updated) = apply_snapshot_delta(
        &index,
        &root,
        &options,
        initial.state.revision,
        std::slice::from_ref(&unique),
    )
    .unwrap();
    assert_eq!(HASH_WORK.with(|work| work.get()), (0, 0));

    fs::write(&duplicate, vec![2; SIZE]).unwrap();
    let (_, updated) = apply_snapshot_delta(
        &index,
        &root,
        &options,
        updated.revision,
        std::slice::from_ref(&duplicate),
    )
    .unwrap();
    assert_eq!(HASH_WORK.with(|work| work.get()), (2, 2 * SIZE as u64));
    assert_eq!(updated.members, 2);
    assert_eq!(
        index
            .plan_member(initial.scope, &unique)
            .unwrap()
            .unwrap()
            .digest,
        index
            .plan_member(initial.scope, &duplicate)
            .unwrap()
            .unwrap()
            .digest,
    );
}

#[test]
fn refresh_detects_immediate_writes_additions_and_deletions() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    let a = root.join("a");
    let b = root.join("b");
    let c = root.join("c");
    fs::write(&a, b"aaaa").unwrap();
    fs::write(&b, b"aaaa").unwrap();
    let config = IndexConfig::new(scratch.0.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let options = Options::default();
    let first = refresh(&index, &root, &options).unwrap();
    assert_eq!(first.kind, RefreshKind::Rebuilt);
    assert_eq!(
        refresh(&index, &root, &options).unwrap().kind,
        RefreshKind::Unchanged
    );
    let original = index.plan_member(first.scope, &a).unwrap().unwrap().digest;
    fs::write(&a, b"bbbb").unwrap();
    let modified = refresh(&index, &root, &options).unwrap();
    assert_eq!(modified.kind, RefreshKind::Incremental);
    assert_ne!(
        index.plan_member(first.scope, &a).unwrap().unwrap().digest,
        original
    );
    fs::write(&c, b"bbbb").unwrap();
    fs::remove_file(&b).unwrap();
    let changed = refresh(&index, &root, &options).unwrap();
    assert_eq!(changed.kind, RefreshKind::Incremental);
    assert_eq!(changed.state.members, 2);
    assert!(index.plan_member(first.scope, &b).unwrap().is_none());
    let mut candidates = Vec::new();
    index
        .visit_plan_candidates(first.scope, |_, _, member| {
            candidates.push(member.path);
            Ok(())
        })
        .unwrap();
    candidates.sort();
    assert_eq!(candidates, vec![a, c]);
}

#[test]
fn incomplete_build_is_recovered() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a"), b"same").unwrap();
    let config = IndexConfig::new(scratch.0.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let options = Options::default();
    let key = checked_scope(&index, &root, &options).unwrap().1;
    index
        .write_plan(key, None, BUILDING, true, &[], [])
        .unwrap();
    let recovered = refresh(&index, &root, &options).unwrap();
    assert_eq!(recovered.kind, RefreshKind::Rebuilt);
    assert_eq!(recovered.state.members, 1);
}

#[test]
fn snapshot_delta_is_revision_checked_and_never_certifies_live_state() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    let a = root.join("a");
    let b = root.join("b");
    fs::write(&a, b"same").unwrap();
    let config = IndexConfig::new(scratch.0.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let options = Options::default();
    let first = refresh(&index, &root, &options).unwrap();
    let (_, unchanged) =
        apply_snapshot_delta(&index, &root, &options, first.state.revision, &[]).unwrap();
    assert_eq!(unchanged.revision, first.state.revision);
    fs::write(&b, b"same").unwrap();
    let (_, updated) = apply_snapshot_delta(
        &index,
        &root,
        &options,
        first.state.revision,
        std::slice::from_ref(&b),
    )
    .unwrap();
    assert_eq!(updated.members, 2);
    assert!(
        !Checkpoint::from_bytes(&updated.checkpoint)
            .unwrap()
            .has_native_cursor()
    );
    assert_eq!(
        apply_snapshot_delta(&index, &root, &options, first.state.revision, &[b])
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(
        apply_snapshot_delta(&index, &root, &options, first.state.revision, &[])
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(
        open_snapshot(&index, &root, &options).unwrap().1.revision,
        updated.revision
    );
    assert!(
        apply_snapshot_delta(
            &index,
            &root,
            &options,
            updated.revision,
            &[scratch.0.join("outside")]
        )
        .is_err()
    );
    assert_eq!(
        refresh(&index, &root, &options).unwrap().kind,
        RefreshKind::Unchanged
    );
}

#[test]
fn ambiguous_unhashed_members_require_reconciliation() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    let a = root.join("a");
    let b = root.join("b");
    let c = root.join("c");
    fs::write(&a, b"same").unwrap();
    fs::write(&b, b"same").unwrap();
    fs::write(&c, b"same").unwrap();
    let config = IndexConfig::new(scratch.0.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let options = Options::default();
    let first = refresh(&index, &root, &options).unwrap();
    // Simulate an incomplete plan with two unhashed members of one size.
    let mut members = Vec::new();
    for path in [a, b] {
        let stamp = NativeBackend.stamp_path(&path).unwrap();
        members.push(Ok(PlanMember {
            path: path.clone(),
            fingerprint: fingerprint(&FileEntry { path, stamp }).unwrap(),
            digest: None,
        }));
    }
    let state = index
        .write_plan(
            first.scope,
            Some(first.state.revision),
            &first.state.checkpoint,
            true,
            &[],
            members,
        )
        .unwrap();
    assert_eq!(
        apply_snapshot_delta(&index, &root, &options, state.revision, &[c])
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(index.plan_state(first.scope).unwrap().unwrap(), state);
}

#[cfg(unix)]
#[test]
fn symlink_root_is_rejected() {
    let scratch = Scratch::new();
    let root = scratch.0.join("data");
    fs::create_dir(&root).unwrap();
    let link = scratch.0.join("link");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    let config = IndexConfig::new(scratch.0.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    assert_eq!(
        refresh(&index, &link, &Options::default())
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
}
