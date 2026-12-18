//! End-to-end tests of the durable content index driving an incremental scan.
//!
//! These use the real SQLite index and a real directory, counting the per-file
//! stats a scan performs. Cached entries are hints; the index never authorizes
//! a mutation on its own.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use veliqo::content_plan::{self, Options};
use veliqo::core::portable::scan_with_tree;
use veliqo::domain::filesystem::{Capabilities, FileStamp, FilesystemBackend};
use veliqo::domain::fingerprint::TreeCache;
use veliqo::persistence::{Change, ChunkIndex, IndexConfig};
use veliqo::system::NativeBackend;

fn temp_dir(name: &str) -> std::path::PathBuf {
    let mut path = std::env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    path.push(format!(
        "veliqo-index-{name}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir(&path).unwrap();
    path
}

/// Counts per-file stats while delegating everything to the native backend.
#[derive(Default)]
struct CountingBackend {
    stats: AtomicUsize,
}

impl CountingBackend {
    fn stats(&self) -> usize {
        self.stats.load(Ordering::Relaxed)
    }
}

impl FilesystemBackend for CountingBackend {
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        NativeBackend.capabilities(path)
    }

    fn stamp(&self, metadata: &fs::Metadata) -> FileStamp {
        NativeBackend.stamp(metadata)
    }

    fn stamp_path(&self, path: &Path) -> io::Result<FileStamp> {
        self.stats.fetch_add(1, Ordering::Relaxed);
        NativeBackend.stamp_path(path)
    }
}

#[test]
fn trusted_tree_avoids_stats_until_a_change_is_reconciled() {
    let dir = temp_dir("scan");
    let canonical = fs::canonicalize(&dir).unwrap();
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("a.bin"), vec![1u8; 4096]).unwrap();
    fs::write(dir.join("sub").join("b.bin"), vec![2u8; 4096]).unwrap();
    fs::write(dir.join("sub").join("c.bin"), vec![3u8; 4096]).unwrap();
    let roots = vec![dir.clone()];
    let index = ChunkIndex::open(&IndexConfig::new(dir.join("index.sqlite")), 1).unwrap();
    let backend = CountingBackend::default();
    let tree = &index as &dyn TreeCache;

    let full = scan_with_tree(&roots, &[], 1, &backend, &|| false, Some(tree));
    assert_eq!(full.files.len(), 3);
    assert_eq!(backend.stats(), 3);

    // Untrusted entries are recorded but never consulted.
    let untrusted = scan_with_tree(&roots, &[], 1, &backend, &|| false, Some(tree));
    assert_eq!(untrusted.files, full.files);
    assert_eq!(backend.stats(), 6);

    // A watcher that covered the interval trusts the tree: no file is statted.
    index.set_tree_trusted(true);
    let cached = scan_with_tree(&roots, &[], 1, &backend, &|| false, Some(tree));
    assert_eq!(cached.files, full.files);
    assert_eq!(backend.stats(), 6);

    // One changed file invalidates its subtree and ancestor chain.
    let changed = dir.join("sub").join("b.bin");
    fs::write(&changed, vec![9u8; 8192]).unwrap();
    let outcome = index
        .reconcile(&[Change::Modified(canonical.clone())])
        .unwrap();
    assert!(!outcome.full_rescan);
    assert!(outcome.forgotten >= 2);
    let rescanned = scan_with_tree(&roots, &[], 1, &backend, &|| false, Some(tree));
    assert_eq!(rescanned.files.len(), 3);
    assert_eq!(backend.stats(), 6 + 3);
    let observed = rescanned
        .files
        .iter()
        .find(|file| file.path == canonical.join("sub").join("b.bin"))
        .expect("changed file listed");
    assert_eq!(observed.stamp.length, 8192);

    // Lost history discards the tree; nothing is trusted afterwards.
    let outcome = index.reconcile(&[Change::Overflow]).unwrap();
    assert!(outcome.full_rescan);
    assert!(!index.trusted());
    assert_eq!(index.stats().unwrap().tree_entries, 0);
    let rebuilt = scan_with_tree(&roots, &[], 1, &backend, &|| false, Some(tree));
    assert_eq!(rebuilt.files.len(), 3);

    drop(index);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn snapshot_delta_defers_unique_sizes_and_promotes_new_candidates() {
    let dir = temp_dir("delta-singleton");
    let root = fs::canonicalize(&dir).unwrap().join("data");
    fs::create_dir(&root).unwrap();
    let a = root.join("a");
    let b = root.join("b");
    let unique = root.join("unique");
    let duplicate = root.join("duplicate");
    fs::write(&a, vec![1; 4096]).unwrap();
    fs::write(&b, vec![1; 4096]).unwrap();
    fs::write(&unique, vec![2; 2048]).unwrap();
    let index = ChunkIndex::open(&IndexConfig::new(dir.join("index.sqlite")), 1).unwrap();
    let options = Options::default();
    let first = content_plan::refresh(&index, &root, &options).unwrap();
    fs::write(&unique, vec![3; 3000]).unwrap();
    let (_, state) = content_plan::apply_snapshot_delta(
        &index,
        &root,
        &options,
        first.state.revision,
        std::slice::from_ref(&unique),
    )
    .unwrap();
    // A singleton cannot be a candidate, so it need not be hashed yet.
    assert!(
        index
            .plan_member(first.scope, &unique)
            .unwrap()
            .unwrap()
            .digest
            .is_none()
    );

    fs::write(&duplicate, vec![3; 3000]).unwrap();
    let (_, _) = content_plan::apply_snapshot_delta(
        &index,
        &root,
        &options,
        state.revision,
        std::slice::from_ref(&duplicate),
    )
    .unwrap();
    assert!(
        index
            .plan_member(first.scope, &unique)
            .unwrap()
            .unwrap()
            .digest
            .is_some()
    );
    let rebuilt = ChunkIndex::open(&IndexConfig::new(dir.join("rebuilt.sqlite")), 1).unwrap();
    let full = content_plan::refresh(&rebuilt, &root, &options).unwrap();
    let candidates = |store: &ChunkIndex, scope| {
        let mut members = Vec::new();
        store
            .visit_plan_candidates(scope, |size, digest, member| {
                members.push((size, digest, member.path));
                Ok(())
            })
            .unwrap();
        members
    };
    assert_eq!(
        candidates(&index, first.scope),
        candidates(&rebuilt, full.scope)
    );
    drop(rebuilt);
    drop(index);
    fs::remove_dir_all(dir).unwrap();
}
