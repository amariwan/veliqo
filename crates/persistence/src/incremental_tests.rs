use super::*;
use crate::index::{ChunkIndex, IndexConfig};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, UNIX_EPOCH};
use veliqo_domain::filesystem::{FileId, FileStamp};
use veliqo_domain::fingerprint::{TreeCache, TreeEntry};

fn temp_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-reconcile-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

fn entry(file: u128, directory: bool) -> TreeEntry {
    let stamp = FileStamp {
        id: Some(FileId { volume: 1, file }),
        length: 10,
        modified: Some(UNIX_EPOCH + Duration::from_secs(file as u64)),
        change: Some((1, 2)),
    };
    if directory {
        TreeEntry::directory(stamp)
    } else {
        TreeEntry::file(stamp)
    }
}

#[test]
fn changes_invalidate_only_the_named_subtrees() {
    let dir = temp_dir();
    let config = IndexConfig::new(dir.join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let root = dir.join("root");
    let changed = root.join("changed");
    let kept = root.join("kept");
    index.record(&root, &entry(1, true)).unwrap();
    index.record(&changed, &entry(2, true)).unwrap();
    index
        .record(&changed.join("a.txt"), &entry(3, false))
        .unwrap();
    index.record(&kept, &entry(4, true)).unwrap();
    index.record(&kept.join("b.txt"), &entry(5, false)).unwrap();
    index.set_tree_trusted(true);

    let outcome = index
        .reconcile(&[
            Change::Modified(changed.clone()),
            Change::Removed(kept.join("gone")),
        ])
        .unwrap();
    assert!(!outcome.full_rescan);
    assert_eq!(outcome.forgotten, 2);
    assert!(index.trusted());
    assert!(index.lookup(&changed.join("a.txt")).unwrap().is_none());
    assert!(index.lookup(&kept.join("b.txt")).unwrap().is_some());

    // A rename re-examines both endpoints.
    index
        .reconcile(&[Change::Renamed {
            from: kept.join("b.txt"),
            to: root.join("moved.txt"),
        }])
        .unwrap();
    assert!(index.lookup(&kept.join("b.txt")).unwrap().is_none());

    // Lost history discards the tree and keeps trust down.
    let outcome = index.reconcile(&[Change::Overflow]).unwrap();
    assert!(outcome.full_rescan);
    assert!(!index.trusted());
    assert_eq!(index.stats().unwrap().tree_entries, 0);
    index.record(&root, &entry(1, true)).unwrap();
    // A later ordinary batch cannot certify a partially rebuilt tree.
    let outcome = index.reconcile(&[Change::Modified(changed)]).unwrap();
    assert!(outcome.full_rescan);
    assert!(!index.trusted());
    assert_eq!(index.stats().unwrap().tree_entries, 0);
    index.record(&root, &entry(1, true)).unwrap();
    // The caller explicitly certifies a completed full scan.
    index.set_tree_trusted(true);
    let outcome = index.reconcile(&[Change::Remounted(root)]).unwrap();
    assert!(outcome.full_rescan);
    assert!(!index.trusted());
    assert_eq!(index.stats().unwrap().tree_entries, 0);
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_interrupted_rebuild_cannot_be_certified_by_later_changes() {
    let dir = temp_dir();
    let index = ChunkIndex::open(&IndexConfig::new(dir.join("index.sqlite")), 1).unwrap();
    let root = dir.join("root");
    index.record(&root, &entry(1, true)).unwrap();
    index.set_tree_trusted(true);
    index.invalidate();
    index
        .record(&root.join("partial"), &entry(2, false))
        .unwrap();
    assert!(!index.trusted());
    assert!(index.reconcile(&[]).unwrap().full_rescan);
    assert!(!index.trusted());
    assert_eq!(index.stats().unwrap().tree_entries, 0);
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn paths_outside_every_root_are_dropped() {
    let roots = vec![PathBuf::from("/data")];
    assert_eq!(
        within_root(Path::new("/data/a/b"), &roots),
        Some(PathBuf::from("/data/a/b"))
    );
    assert_eq!(within_root(Path::new("/other/a"), &roots), None);
    assert_eq!(within_root(Path::new("/database"), &roots), None);
}
