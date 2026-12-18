use super::*;
use crate::index::IndexConfig;
use std::sync::atomic::{AtomicU64, Ordering};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "veliqo-plan-store-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create test directory: {error}"),
            }
        }
    }
    fn open(&self) -> ChunkIndex {
        ChunkIndex::open(&IndexConfig::new(self.0.join("index.sqlite")), 1).unwrap()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn entry(name: &str, size: u64, digest: Option<u8>) -> PlanMember {
    PlanMember {
        path: PathBuf::from(name),
        fingerprint: FileFingerprint {
            id: FileId {
                volume: 1,
                file: size as u128 + name.len() as u128,
            },
            length: size,
            modified: Some((-1, 123)),
            change: Some((3, 456)),
        },
        digest: digest.map(|d| [d; 32]),
    }
}

#[test]
fn rejects_oversized_lookup_before_allocating_results() {
    let scratch = Scratch::new();
    let index = scratch.open();
    let paths = vec![PathBuf::new(); super::super::BATCH_ROWS + 1];
    let error = index
        .plan_members_for_paths(PlanScope([0; 32]), &paths)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    let refs: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
    let error = index
        .plan_fingerprints_for_paths(PlanScope([0; 32]), &refs)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn singleton_promotion_uses_the_size_and_digest_index() {
    let scratch = Scratch::new();
    let store = scratch.open();
    let connection = store.connection.lock().unwrap();
    let mut query = connection
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            crate::sql::statements::PLANS_UNHASHED_PLAN_MEMBERS_SELECT
        ))
        .unwrap();
    let details: Vec<String> = query
        .query_map(params![&[0u8; 32][..], 64], |row| row.get(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        details.iter().any(|detail| {
            detail.contains("content_size")
                && detail.contains("size=?")
                && detail.contains("digest=?")
        }),
        "unexpected query plan: {details:?}"
    );
}

#[test]
fn budget_stops_streaming_and_rolls_back() {
    let scratch = Scratch::new();
    let mut config = IndexConfig::new(scratch.0.join("index.sqlite"));
    config.max_entries = Some(2);
    let index = ChunkIndex::open(&config, 1).unwrap();
    let scope = PlanScope([4; 32]);
    let mut produced = 0;
    let entries = ["a", "b", "c", "d"].into_iter().map(|name| {
        produced += 1;
        Ok(entry(name, 1, None))
    });
    let error = index
        .write_plan(scope, None, &[0], true, &[], entries)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert_eq!(produced, 3);
    assert!(index.plan_state(scope).unwrap().is_none());
}

#[test]
fn merkle_deltas_match_rebuild_and_roll_back() {
    let scratch = Scratch::new();
    let store = scratch.open();
    let scope = PlanScope([23; 32]);
    let a = entry("a", 9, Some(1));
    let b = entry("b", 9, Some(2));
    let first = store
        .write_plan(
            scope,
            None,
            b"one",
            true,
            &[],
            [Ok(b.clone()), Ok(a.clone())],
        )
        .unwrap();
    let original = store.plan_fingerprint(scope).unwrap().unwrap();
    let next = store
        .write_plan(
            scope,
            Some(first.revision),
            b"two",
            false,
            std::slice::from_ref(&a.path),
            [],
        )
        .unwrap();
    let changed = store.plan_fingerprint(scope).unwrap().unwrap();
    assert_ne!(original, changed);
    store
        .rebuild_plan_fingerprint(scope, next.revision)
        .unwrap();
    assert_eq!(store.plan_fingerprint(scope).unwrap(), Some(changed));
    let failed = store.write_plan(
        scope,
        Some(next.revision),
        b"bad",
        false,
        &[],
        [Ok(a.clone()), Err(io::Error::other("failure"))],
    );
    assert!(failed.is_err());
    assert_eq!(store.plan_fingerprint(scope).unwrap(), Some(changed));
    store
        .write_plan(scope, Some(next.revision), b"three", false, &[], [Ok(a)])
        .unwrap();
    assert_eq!(store.plan_fingerprint(scope).unwrap(), Some(original));
}

#[test]
fn directory_fingerprints_match_independent_trees_and_ignore_siblings() {
    let scratch = Scratch::new();
    let store = scratch.open();
    let scope = PlanScope([25; 32]);
    let subset = PlanScope([26; 32]);
    let directory = std::env::temp_dir().join("root").join("a");
    let mut a = entry("one", 9, Some(1));
    a.path = directory.join("one");
    let mut b = entry("two", 9, Some(2));
    b.path = directory.join("nested").join("two");
    let mut sibling = entry("three", 9, Some(3));
    sibling.path = directory.with_file_name("ab").join("three");
    let state = store
        .write_plan(
            scope,
            None,
            b"one",
            true,
            &[],
            [Ok(sibling.clone()), Ok(a.clone()), Ok(b.clone())],
        )
        .unwrap();
    store
        .write_plan(
            subset,
            None,
            b"one",
            true,
            &[],
            [Ok(a.clone()), Ok(b.clone())],
        )
        .unwrap();
    let fingerprint = store.plan_directory_fingerprint(scope, &directory).unwrap();
    assert_eq!(fingerprint, store.plan_fingerprint(subset).unwrap());
    let next = store
        .write_plan(
            scope,
            Some(state.revision),
            b"two",
            false,
            std::slice::from_ref(&sibling.path),
            [],
        )
        .unwrap();
    assert_eq!(
        store.plan_directory_fingerprint(scope, &directory).unwrap(),
        fingerprint
    );
    store
        .write_plan(
            scope,
            Some(next.revision),
            b"three",
            false,
            std::slice::from_ref(&a.path),
            [],
        )
        .unwrap();
    assert_ne!(
        store.plan_directory_fingerprint(scope, &directory).unwrap(),
        fingerprint
    );
    assert!(
        store
            .plan_directory_fingerprint(scope, Path::new("relative"))
            .is_err()
    );
}

#[test]
fn read_snapshot_is_bounded_and_keeps_its_revision() {
    let scratch = Scratch::new();
    let store = scratch.open();
    let scope = PlanScope([24; 32]);
    let a = entry("a", 9, Some(1));
    let paths = [a.path.clone(), PathBuf::from("missing")];
    assert!(store.plan_read_snapshot(scope, &paths).unwrap().is_none());
    assert!(store.plan_snapshot_header(scope).unwrap().is_none());
    let first = store
        .write_plan(scope, None, b"one", true, &[], [Ok(a.clone())])
        .unwrap();
    let snapshot = store.plan_read_snapshot(scope, &paths).unwrap().unwrap();
    let header = store.plan_snapshot_header(scope).unwrap().unwrap();
    assert_eq!(header.scope(), scope);
    assert_eq!(header.state(), &first);
    assert_eq!(header.fingerprint(), store.plan_fingerprint(scope).unwrap());
    let shared = snapshot.clone();
    assert_eq!(snapshot.scope(), scope);
    assert_eq!(snapshot.revision(), first.revision);
    assert_eq!(snapshot.get(&a.path), Some(Some(&a)));
    assert_eq!(snapshot.get(Path::new("missing")), Some(None));
    assert_eq!(snapshot.get(Path::new("unrequested")), None);
    store
        .write_plan(
            scope,
            Some(first.revision),
            b"two",
            false,
            std::slice::from_ref(&a.path),
            [],
        )
        .unwrap();
    assert_eq!(shared.get(&a.path), Some(Some(&a)));
    let current = store.plan_read_snapshot(scope, &paths).unwrap().unwrap();
    assert_ne!(current.revision(), snapshot.revision());
    assert_eq!(current.get(&a.path), Some(None));
    assert_eq!(header.state().revision, first.revision);
    let current_header = store.plan_snapshot_header(scope).unwrap().unwrap();
    assert_eq!(current_header.state().revision, current.revision());
    assert_ne!(current_header.fingerprint(), header.fingerprint());
    let oversized = vec![PathBuf::new(); super::super::BATCH_ROWS + 1];
    assert_eq!(
        store
            .plan_read_snapshot(scope, &oversized)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn delta_is_atomic_and_revision_checked() {
    let scratch = Scratch::new();
    let store = scratch.open();
    let scope = PlanScope([1; 32]);
    let a = entry("a", 9, None);
    let b = entry("b", 9, Some(7));
    let first = store
        .write_plan(scope, None, b"one", true, &[], [Ok(a.clone())])
        .unwrap();
    assert_eq!(first.members, 1);
    assert_eq!(
        store
            .plan_fingerprints_for_paths(scope, &[&a.path, Path::new("missing")])
            .unwrap(),
        vec![Some(a.fingerprint), None]
    );
    assert_eq!(
        store.unhashed_plan_members(scope, 9).unwrap().as_slice(),
        std::slice::from_ref(&a)
    );
    let mut promoted = a.clone();
    promoted.digest = Some([7; 32]);
    let next = store
        .write_plan(
            scope,
            Some(first.revision),
            b"two",
            false,
            &[],
            [Ok(promoted.clone()), Ok(b.clone())],
        )
        .unwrap();
    assert_eq!(next.members, 2);
    let mut candidates = Vec::new();
    store
        .visit_plan_candidates(scope, |_, _, e| {
            candidates.push(e.path);
            Ok(())
        })
        .unwrap();
    assert_eq!(candidates, [a.path.clone(), b.path.clone()]);
    assert!(
        store
            .write_plan(scope, Some(first.revision), b"stale", false, &[], [])
            .is_err()
    );
    let failed = store.write_plan(
        scope,
        Some(next.revision),
        b"failed",
        false,
        std::slice::from_ref(&a.path),
        [
            Ok(entry("c", 1, None)),
            Err(io::Error::other("producer failed")),
        ],
    );
    assert!(failed.is_err());
    assert_eq!(store.plan_state(scope).unwrap(), Some(next.clone()));
    assert_eq!(store.plan_member(scope, &a.path).unwrap(), Some(promoted));
    assert_eq!(store.plan_member(scope, &b.path).unwrap(), Some(b));
    let removed = store
        .write_plan(scope, Some(next.revision), b"three", false, &[a.path], [])
        .unwrap();
    assert_eq!(removed.members, 1);
    assert_eq!(store.plan_size_count_up_to_two(scope, 9).unwrap(), 1);
    let mut remaining = 0;
    store
        .visit_plan_candidates(scope, |_, _, _| {
            remaining += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(remaining, 0);
}

#[test]
fn version_eight_plans_are_backfilled_and_remain_incremental() {
    let scratch = Scratch::new();
    let scope = PlanScope([3; 32]);
    let store = scratch.open();
    let state = store
        .write_plan(
            scope,
            None,
            b"one",
            true,
            &[],
            [Ok(entry("a", 9, Some(7))), Ok(entry("b", 9, Some(7)))],
        )
        .unwrap();
    drop(store);
    let connection = rusqlite::Connection::open(scratch.0.join("index.sqlite")).unwrap();
    super::super::remove_retention_schema(&connection).unwrap();
    connection
        .execute_batch(
            "DROP TRIGGER content_group_insert;
                 DROP TRIGGER content_group_delete;
                 DROP TRIGGER content_group_no_update;
                 DROP TABLE content_groups;
                 PRAGMA user_version = 8;",
        )
        .unwrap();
    drop(connection);
    let store = scratch.open();
    let mut count = 0;
    store
        .visit_plan_candidates(scope, |_, _, _| {
            count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(count, 2);
    store
        .write_plan(
            scope,
            Some(state.revision),
            b"two",
            true,
            &[],
            [Ok(entry("c", 1, None))],
        )
        .unwrap();
    store
        .visit_plan_candidates(scope, |_, _, _| panic!("stale candidate group"))
        .unwrap();
}

#[test]
fn budget_failure_preserves_previous_snapshot() {
    let scratch = Scratch::new();
    let mut config = IndexConfig::new(scratch.0.join("index.sqlite"));
    config.max_entries = Some(1);
    let store = ChunkIndex::open(&config, 1).unwrap();
    let scope = PlanScope([2; 32]);
    let first = store
        .write_plan(scope, None, b"one", true, &[], [Ok(entry("a", 1, None))])
        .unwrap();
    let error = store
        .write_plan(
            scope,
            Some(first.revision),
            b"two",
            true,
            &[],
            [Ok(entry("a", 1, None)), Ok(entry("b", 2, None))],
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert_eq!(store.plan_state(scope).unwrap(), Some(first));
}

#[test]
fn bulk_replacement_preserves_other_scopes_and_restores_indexes_on_failure() {
    let scratch = Scratch::new();
    let store = scratch.open();
    let a = PlanScope([11; 32]);
    let b = PlanScope([12; 32]);
    let members = || [Ok(entry("a", 9, Some(7))), Ok(entry("b", 9, Some(7)))];
    let first = store
        .write_plan(a, None, b"a", true, &[], members())
        .unwrap();
    let second = store
        .write_plan(b, None, b"b", true, &[], members())
        .unwrap();
    let failure = store.write_plan(
        a,
        Some(first.revision),
        b"failed",
        true,
        &[],
        [Ok(entry("c", 1, Some(8))), Err(io::Error::other("failed"))],
    );
    assert!(failure.is_err());
    assert_eq!(store.plan_state(a).unwrap(), Some(first.clone()));
    let count = |scope| {
        let mut count = 0;
        store
            .visit_plan_candidates(scope, |_, _, _| {
                count += 1;
                Ok(())
            })
            .unwrap();
        count
    };
    assert_eq!(count(a), 2);
    assert_eq!(count(b), 2);
    assert_eq!(store.plan_state(b).unwrap(), Some(second));
    let replaced = store
        .write_plan(
            a,
            Some(first.revision),
            b"replacement",
            true,
            &[],
            [Ok(entry("c", 9, Some(7)))],
        )
        .unwrap();
    assert_eq!(count(a), 0);
    assert_eq!(count(b), 2);
    store
        .write_plan(
            a,
            Some(replaced.revision),
            b"delta",
            false,
            &[],
            [Ok(entry("d", 9, Some(7)))],
        )
        .unwrap();
    assert_eq!(count(a), 2);
    assert_eq!(count(b), 2);
}

#[test]
fn readers_keep_the_previous_plan_during_bulk_replacement() {
    use std::{sync::mpsc, time::Duration};

    let scratch = Scratch::new();
    let writer = scratch.open();
    let reader = scratch.open();
    let scope = PlanScope([13; 32]);
    let first = writer
        .write_plan(
            scope,
            None,
            b"old",
            true,
            &[],
            [Ok(entry("a", 9, Some(7))), Ok(entry("b", 9, Some(7)))],
        )
        .unwrap();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (continue_tx, continue_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let entries = std::iter::once_with(|| {
            ready_tx.send(()).map_err(io::Error::other)?;
            continue_rx
                .recv_timeout(Duration::from_secs(10))
                .map_err(io::Error::other)?;
            Ok(entry("c", 1, None))
        });
        writer.write_plan(scope, Some(first.revision), b"new", true, &[], entries)
    });
    ready_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let visible = reader.plan_state(scope).unwrap().unwrap();
    let mut candidates = 0;
    reader
        .visit_plan_candidates(scope, |_, _, _| {
            candidates += 1;
            Ok(())
        })
        .unwrap();
    continue_tx.send(()).unwrap();
    let committed = thread.join().unwrap().unwrap();
    assert_eq!(visible.checkpoint, b"old");
    assert_eq!(candidates, 2);
    assert_eq!(reader.plan_state(scope).unwrap(), Some(committed));
}

#[cfg(unix)]
#[test]
fn path_encoding_is_lossless() {
    use std::os::unix::ffi::OsStringExt;
    let path: PathBuf = std::ffi::OsString::from_vec(vec![b'a', 0xff, b'b']).into();
    assert_eq!(decode_path(&encode_path(&path)).unwrap(), path);
}
