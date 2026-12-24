use super::*;
use veliqo_domain::ResourceSnapshot;
use veliqo_domain::filesystem::{Capabilities, Support};

struct MemoryBackend;
impl FilesystemBackend for MemoryBackend {
    fn capabilities(&self, _: &std::path::Path) -> io::Result<Capabilities> {
        Ok(Capabilities {
            filesystem: "memory".into(),
            deduplication: Support::Unsupported,
            compression: Support::Unsupported,
        })
    }
    fn stamp(&self, metadata: &std::fs::Metadata) -> FileStamp {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            FileStamp {
                id: Some(veliqo_domain::filesystem::FileId {
                    volume: metadata.dev(),
                    file: metadata.ino() as u128,
                }),
                length: metadata.len(),
                modified: metadata.modified().ok(),
                change: Some((metadata.ctime(), metadata.ctime_nsec())),
            }
        }
        #[cfg(not(unix))]
        {
            FileStamp {
                id: None,
                length: metadata.len(),
                modified: metadata.modified().ok(),
                change: None,
            }
        }
    }
}

fn write(dir: &std::path::Path, name: &str, data: &[u8]) -> FileEntry {
    let path = dir.join(name);
    fs::write(&path, data).unwrap();
    FileEntry {
        stamp: MemoryBackend.stamp(&fs::symlink_metadata(&path).unwrap()),
        path,
    }
}

#[test]
fn default_stamped_open_returns_descriptor_identity() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let entry = write(sandbox.path(), "file", b"content");
    let (file, stamp) = MemoryBackend.open_read_stamped(&entry.path).unwrap();
    assert_eq!(stamp, entry.stamp);
    assert_eq!(MemoryBackend.stamp_file(&file).unwrap(), stamp);
}

#[cfg(unix)]
#[test]
fn default_stamped_open_rejects_directories() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let error = MemoryBackend.open_read_stamped(sandbox.path()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn overlapping_file_roots_are_counted_once_below_the_size_threshold() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let file = sandbox.path().join("small");
    fs::write(&file, b"abc").unwrap();
    let roots = vec![sandbox.path().to_path_buf(), file.clone(), file];
    let result = scan(&roots, &[], 10, &MemoryBackend, &|| false);
    assert_eq!(result.regular_files, 1);
    assert_eq!(result.logical_bytes, 3);
    assert!(result.files.is_empty());
}

#[test]
fn worker_count_is_bounded_and_adaptive() {
    let mut snapshot = ResourceSnapshot {
        parallelism: Some(4),
        ..ResourceSnapshot::default()
    };
    assert_eq!(adaptive_workers(Some(1), &snapshot, 10), 1);
    assert_eq!(adaptive_workers(Some(4), &snapshot, 2), 2);
    assert!(adaptive_workers(None, &snapshot, 64) >= 1);
    snapshot.low_power_mode = Some(true);
    assert_eq!(adaptive_workers(Some(4), &snapshot, 64), 2);
    snapshot.thermal_level = Some("critical".into());
    assert_eq!(adaptive_workers(Some(4), &snapshot, 64), 1);
}

#[test]
fn load_and_memory_pressure_reduce_workers() {
    let busy = ResourceSnapshot {
        parallelism: Some(8),
        load_average: Some(4.0),
        ..Default::default()
    };
    assert_eq!(adaptive_workers(Some(8), &busy, 64), 4);
    let saturated = ResourceSnapshot {
        parallelism: Some(8),
        load_average: Some(7.5),
        ..Default::default()
    };
    assert_eq!(adaptive_workers(Some(8), &saturated, 64), 1);
    let low_memory = ResourceSnapshot {
        parallelism: Some(8),
        available_memory_bytes: Some(16 * 1024 * 1024),
        ..Default::default()
    };
    assert_eq!(adaptive_workers(Some(8), &low_memory, 64), 2);
    let idle = ResourceSnapshot {
        parallelism: Some(8),
        load_average: Some(0.5),
        available_memory_bytes: Some(1024 * 1024 * 1024),
        ..Default::default()
    };
    assert_eq!(adaptive_workers(Some(8), &idle, 64), 8);
}

#[test]
fn bounded_planning_matches_sequential_planning() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let dir = sandbox.path();
    let data = vec![7u8; 4096];
    let files = vec![
        write(dir, "a", &data),
        write(dir, "b", &data),
        write(dir, "c", b"different"),
        write(dir, "d", b"different"),
        write(dir, "e", b"unique"),
    ];
    let scan = Scan {
        files,
        ..Default::default()
    };
    let sequential = plan(&scan, &MemoryBackend, &|| false);
    for workers in [2, 3, 8] {
        let parallel = plan_bounded(&scan, &MemoryBackend, &|| false, workers);
        assert_eq!(sequential.groups, parallel.groups);
        assert_eq!(sequential.hash_errors, parallel.hash_errors);
    }
}

#[test]
fn samples_only_filter_and_never_authorize_duplicate_groups() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let dir = sandbox.path();
    let original = vec![7u8; SAMPLE_MIN_BYTES as usize + 8192];
    let mut same_samples = original.clone();
    // Outside the start, middle and end sampling windows.
    same_samples[16 * 1024] = 9;
    let mut different_sample = original.clone();
    different_sample[0] = 8;
    let scan = Scan {
        files: vec![
            write(dir, "a", &original),
            write(dir, "b", &original),
            write(dir, "c", &same_samples),
            write(dir, "d", &different_sample),
        ],
        ..Default::default()
    };
    let baseline = plan_full_hash_bounded(&scan, &MemoryBackend, &|| false, 1);
    for workers in [1, 4] {
        let filtered = plan_bounded(&scan, &MemoryBackend, &|| false, workers);
        assert_eq!(filtered.groups, vec![vec![0, 1]]);
        assert_eq!(filtered.groups, baseline.groups);
        assert_eq!(filtered.hash_errors, 0);
    }
}

#[test]
fn plan_hints_mix_with_fresh_files_and_reject_changed_identities() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let data = vec![7; 64 * 1024];
    let scan = Scan {
        files: vec![
            write(sandbox.path(), "a", &data),
            write(sandbox.path(), "b", &data),
            write(sandbox.path(), "c", &data),
        ],
        ..Default::default()
    };
    let hints = [Some(*blake3::hash(&data).as_bytes()), None, None];
    let planned = plan_bounded_with_hints(&scan, &MemoryBackend, &|| false, 2, None, &hints);
    assert_eq!(planned.groups, vec![vec![0, 1, 2]]);
    let partial = plan_bounded_with_hints(&scan, &MemoryBackend, &|| false, 2, None, &hints[..1]);
    assert_eq!(partial.groups, planned.groups);
    fs::write(&scan.files[0].path, vec![8; data.len() + 1]).unwrap();
    let changed = plan_bounded_with_hints(&scan, &MemoryBackend, &|| false, 2, None, &hints);
    assert_eq!(changed.groups, vec![vec![1, 2]]);
}

#[test]
fn hint_provider_only_reads_group_candidates_and_rejects_bad_lengths() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let data = b"same content";
    let scan = Scan {
        files: vec![
            write(sandbox.path(), "a", data),
            write(sandbox.path(), "b", data),
            write(sandbox.path(), "singleton", b"unique"),
        ],
        ..Default::default()
    };
    let expected = plan_bounded(&scan, &MemoryBackend, &|| false, 1);
    let planned =
        plan_bounded_with_hint_provider(&scan, &MemoryBackend, &|| false, 1, None, &|indices| {
            assert_eq!(indices, &[0, 1]);
            Some(vec![Some(*blake3::hash(data).as_bytes()); 2])
        });
    assert_eq!(planned.groups, expected.groups);
    let invalid =
        plan_bounded_with_hint_provider(&scan, &MemoryBackend, &|| false, 1, None, &|_| {
            Some(vec![Some([0; 32])])
        });
    assert_eq!(invalid.groups, expected.groups);
}

#[cfg(unix)]
#[test]
fn small_files_bypass_content_cache_without_changing_groups() {
    struct NoCache;
    impl ContentHashCache for NoCache {
        fn load_content_hash(&self, _: &FileFingerprint) -> io::Result<Option<[u8; 32]>> {
            panic!("small files must bypass the cache")
        }
        fn store_content_hash(&self, _: &FileFingerprint, _: [u8; 32]) -> io::Result<()> {
            panic!("small files must bypass the cache")
        }
    }

    let sandbox = sandbox::Sandbox::new().unwrap();
    let data = vec![7; CACHE_MIN_BYTES as usize - 1];
    let scan = Scan {
        files: vec![
            write(sandbox.path(), "a", &data),
            write(sandbox.path(), "b", &data),
        ],
        ..Default::default()
    };
    let plain = plan_bounded(&scan, &MemoryBackend, &|| false, 1);
    let cached = plan_bounded_cached(&scan, &MemoryBackend, &|| false, 1, Some(&NoCache));
    assert_eq!(plain.groups, vec![vec![0, 1]]);
    assert_eq!(cached.groups, plain.groups);
    assert_eq!(cached.cache_errors, 0);
}

#[cfg(unix)]
#[test]
fn fresh_file_can_match_a_cached_file_in_a_size_group() {
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Cache(Mutex<HashMap<FileFingerprint, [u8; 32]>>);
    impl ContentHashCache for Cache {
        fn load_content_hash(&self, key: &FileFingerprint) -> io::Result<Option<[u8; 32]>> {
            Ok(self.0.lock().unwrap().get(key).copied())
        }
        fn store_content_hash(&self, key: &FileFingerprint, digest: [u8; 32]) -> io::Result<()> {
            self.0.lock().unwrap().insert(*key, digest);
            Ok(())
        }
    }

    let sandbox = sandbox::Sandbox::new().unwrap();
    let data = vec![7u8; SAMPLE_MIN_BYTES as usize + 8192];
    let mut scan = Scan {
        files: vec![
            write(sandbox.path(), "a", &data),
            write(sandbox.path(), "b", &data),
        ],
        ..Default::default()
    };
    let cache = Cache::default();
    assert_eq!(
        plan_bounded_cached(&scan, &MemoryBackend, &|| false, 1, Some(&cache)).groups,
        vec![vec![0, 1]]
    );
    scan.files.push(write(sandbox.path(), "c", &data));
    let result = plan_bounded_cached(&scan, &MemoryBackend, &|| false, 1, Some(&cache));
    assert_eq!(result.groups, vec![vec![0, 1, 2]]);
    assert_eq!(result.cache_errors, 0);
}

// Hard links share an inode; only a backend that reports file identity can
// prove that, and the portable test backend has none off Unix.
#[cfg(unix)]
#[test]
fn hard_links_are_not_planned_twice() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let dir = sandbox.path();
    let data = vec![3u8; 2048];
    let a = dir.join("a");
    let b = dir.join("b");
    let c = dir.join("c");
    fs::write(&a, &data).unwrap();
    fs::hard_link(&a, &b).unwrap();
    fs::write(&c, &data).unwrap();
    let entry = |path: std::path::PathBuf| FileEntry {
        stamp: MemoryBackend.stamp(&fs::symlink_metadata(&path).unwrap()),
        path,
    };
    let scan = Scan {
        files: vec![entry(a), entry(b), entry(c)],
        ..Default::default()
    };
    let planned = plan(&scan, &MemoryBackend, &|| false);
    assert_eq!(planned.groups, vec![vec![0, 2]]);
}

#[test]
fn cancellation_stops_bounded_hashing() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let dir = sandbox.path();
    let data = vec![1u8; 1024];
    let files: Vec<FileEntry> = (0..8)
        .map(|i| write(dir, &format!("f{i}"), &data))
        .collect();
    let scan = Scan {
        files,
        ..Default::default()
    };
    let planned = plan_bounded(&scan, &MemoryBackend, &|| true, 4);
    assert!(planned.groups.is_empty());
}

/// Counts the per-file stats a real scan would perform.
#[cfg(unix)]
#[derive(Default)]
struct CountingBackend {
    stats: std::sync::atomic::AtomicUsize,
}

#[cfg(unix)]
impl CountingBackend {
    fn stats(&self) -> usize {
        self.stats.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(unix)]
impl FilesystemBackend for CountingBackend {
    fn capabilities(&self, path: &std::path::Path) -> io::Result<Capabilities> {
        MemoryBackend.capabilities(path)
    }
    fn stamp(&self, metadata: &std::fs::Metadata) -> FileStamp {
        MemoryBackend.stamp(metadata)
    }
    fn stamp_path(&self, path: &std::path::Path) -> io::Result<FileStamp> {
        self.stats
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        MemoryBackend.stamp_path(path)
    }
}

#[derive(Default)]
struct MemoryTree {
    trusted: std::sync::atomic::AtomicBool,
    fail_after_visit: std::sync::atomic::AtomicBool,
    fail_record: std::sync::atomic::AtomicBool,
    fail_flush: std::sync::atomic::AtomicBool,
    entries: std::sync::Mutex<std::collections::BTreeMap<PathBuf, TreeEntry>>,
    dirty: std::sync::Mutex<std::collections::BTreeSet<PathBuf>>,
}

impl TreeCache for MemoryTree {
    fn invalidate(&self) {
        self.trusted
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn trusted(&self) -> bool {
        self.trusted.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn lookup(&self, path: &Path) -> io::Result<Option<TreeEntry>> {
        if !self.trusted() || self.dirty.lock().unwrap().contains(path) {
            return Ok(None);
        }
        Ok(self.entries.lock().unwrap().get(path).cloned())
    }

    fn has_dirty_below(&self, path: &Path) -> io::Result<bool> {
        Ok(self
            .dirty
            .lock()
            .unwrap()
            .iter()
            .any(|candidate| candidate.starts_with(path)))
    }

    fn record(&self, path: &Path, entry: &TreeEntry) -> io::Result<()> {
        if self.fail_record.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(io::Error::other("injected tree write failure"));
        }
        self.entries
            .lock()
            .unwrap()
            .insert(path.to_path_buf(), entry.clone());
        self.dirty.lock().unwrap().remove(path);
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        if self.fail_flush.load(std::sync::atomic::Ordering::Relaxed) {
            Err(io::Error::other("injected tree flush failure"))
        } else {
            Ok(())
        }
    }

    fn forget_subtree(&self, path: &Path) -> io::Result<u64> {
        let mut entries = self.entries.lock().unwrap();
        let before = entries.len();
        entries.retain(|candidate, _| !candidate.starts_with(path));
        Ok((before - entries.len()) as u64)
    }

    fn visit_subtree(
        &self,
        path: &Path,
        visit: &mut dyn FnMut(PathBuf, &TreeEntry) -> bool,
    ) -> io::Result<bool> {
        let entries = self.entries.lock().unwrap();
        for (candidate, entry) in entries.iter() {
            if candidate == path || !candidate.starts_with(path) {
                continue;
            }
            if !visit(candidate.clone(), entry) {
                return Ok(false);
            }
            if self
                .fail_after_visit
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                return Err(io::Error::other("injected tree read failure"));
            }
        }
        Ok(true)
    }
}

#[test]
fn incomplete_tree_recording_loses_trust() {
    use std::sync::atomic::Ordering;
    let sandbox = sandbox::Sandbox::new().unwrap();
    let root = fs::canonicalize(sandbox.path()).unwrap();
    fs::write(root.join("file"), b"content").unwrap();
    for failure in 0..3 {
        let tree = MemoryTree::default();
        tree.trusted.store(true, Ordering::Relaxed);
        match failure {
            0 => tree.fail_record.store(true, Ordering::Relaxed),
            1 => tree.fail_flush.store(true, Ordering::Relaxed),
            _ => {}
        }
        let scan = scan_with_tree(
            std::slice::from_ref(&root),
            &[],
            0,
            &MemoryBackend,
            &|| failure == 2,
            Some(&tree),
        );
        assert!(
            !tree.trusted(),
            "failure {failure} must invalidate the tree"
        );
        if failure != 2 {
            assert_eq!(scan.files.len(), 1);
        }
        tree.fail_record.store(false, Ordering::Relaxed);
        tree.fail_flush.store(false, Ordering::Relaxed);
        let rebuilt = scan_with_tree(
            std::slice::from_ref(&root),
            &[],
            0,
            &MemoryBackend,
            &|| false,
            Some(&tree),
        );
        let plain = scan_with_tree(
            std::slice::from_ref(&root),
            &[],
            0,
            &MemoryBackend,
            &|| false,
            None,
        );
        assert_eq!(rebuilt.files, plain.files);
    }
}

#[test]
fn cached_tree_applies_current_exclusions_to_descendants() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let root = fs::canonicalize(sandbox.path()).unwrap();
    for dir in ["omit/deep", "target/deep", "keep"] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("file"), b"content").unwrap();
    }
    let tree = MemoryTree::default();
    let roots = [root.clone()];
    let _ = scan_with_tree(&roots, &[], 0, &MemoryBackend, &|| false, Some(&tree));
    // Simulate older entries recorded under a different protection policy.
    for path in ["target", "target/deep", "target/deep/file"] {
        let path = root.join(path);
        let metadata = fs::symlink_metadata(&path).unwrap();
        let stamp = MemoryBackend.stamp(&metadata);
        let entry = if metadata.is_dir() {
            TreeEntry::directory(stamp)
        } else {
            TreeEntry::file(stamp)
        };
        tree.record(&path, &entry).unwrap();
    }
    tree.trusted
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let excludes = [OsString::from("omit")];
    let cached = scan_with_tree(&roots, &excludes, 0, &MemoryBackend, &|| false, Some(&tree));
    let fresh = scan_with_tree(&roots, &excludes, 0, &MemoryBackend, &|| false, None);
    assert_eq!(cached.files, fresh.files);
    assert_eq!(cached.directories, fresh.directories);
    assert_eq!(cached.regular_files, fresh.regular_files);
    assert_eq!(cached.logical_bytes, fresh.logical_bytes);
}

// Cached entries are only usable when their stamp carries a file identity.
#[cfg(unix)]
#[test]
fn failed_tree_stream_rolls_back_partial_observations() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let root = fs::canonicalize(sandbox.path()).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/file"), b"content").unwrap();
    let tree = MemoryTree::default();
    let _ = scan_with_tree(
        std::slice::from_ref(&root),
        &[],
        0,
        &MemoryBackend,
        &|| false,
        Some(&tree),
    );
    tree.fail_after_visit
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let mut scan = Scan::default();
    let mut visited = HashSet::new();
    assert!(visit_cached(&tree, &root, &[], 0, &mut scan, &mut visited).is_err());
    assert!(scan.files.is_empty() && visited.is_empty());
    assert_eq!(
        (scan.directories, scan.regular_files, scan.logical_bytes),
        (0, 0, 0)
    );
}

// A trusted tree is only consulted when stamps carry a file identity.
#[cfg(unix)]
#[test]
fn trusted_tree_skips_unchanged_stats_and_matches_a_full_scan() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    // The scanner canonicalizes roots; macOS temporary paths can begin
    // with /var, which is a symlink to /private/var.
    let canonical = fs::canonicalize(sandbox.path()).unwrap();
    let dir = canonical.as_path();
    fs::create_dir_all(dir.join("sub").join("deep")).unwrap();
    fs::write(dir.join("a"), vec![1u8; 100]).unwrap();
    fs::write(dir.join("sub").join("b"), vec![2u8; 200]).unwrap();
    fs::write(dir.join("sub").join("deep").join("c"), vec![3u8; 300]).unwrap();
    let roots = vec![dir.to_path_buf()];
    let tree = MemoryTree::default();
    let backend = CountingBackend::default();

    let full = scan_with_tree(&roots, &[], 10, &backend, &|| false, Some(&tree));
    assert_eq!(full.files.len(), 3);
    assert_eq!(backend.stats(), 3);

    // Untrusted entries are never consulted.
    let untrusted = scan_with_tree(&roots, &[], 10, &backend, &|| false, Some(&tree));
    assert_eq!(untrusted.files, full.files);
    assert_eq!(backend.stats(), 6);

    // Trusted and unchanged: no file is statted again.
    tree.trusted
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let cached = scan_with_tree(&roots, &[], 10, &backend, &|| false, Some(&tree));
    assert_eq!(cached.files, full.files);
    assert_eq!(backend.stats(), 6);

    // A changed subtree is invalidated together with its ancestors, so
    // new entries are found while untouched files stay cached.
    fs::write(dir.join("sub").join("new"), vec![4u8; 400]).unwrap();
    tree.forget_subtree(&dir.join("sub")).unwrap();
    for path in [dir.join("sub"), dir.to_path_buf()] {
        tree.dirty.lock().unwrap().insert(path);
    }
    let changed = scan_with_tree(&roots, &[], 10, &backend, &|| false, Some(&tree));
    assert_eq!(changed.files.len(), 4);
    assert_eq!(backend.stats(), 6 + 3);
    assert!(
        changed
            .files
            .iter()
            .any(|file| file.path.ends_with("sub/new"))
    );
}
