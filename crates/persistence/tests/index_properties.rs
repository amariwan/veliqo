//! Property and concurrency tests for the durable fingerprint index.
//!
//! These use only the public contract: cached data must come back exactly for
//! the same identity and must never leak across identities.

use proptest::prelude::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::fingerprint::{ChunkCache, ChunkFingerprint, ContentHashCache, FileFingerprint};
use veliqo_persistence::{ChunkIndex, IndexConfig};

fn temp_dir(name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-index-prop-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

fn config(name: &str) -> (PathBuf, IndexConfig) {
    let dir = temp_dir(name);
    let config = IndexConfig::new(dir.join("index.sqlite"));
    (dir, config)
}

fn fingerprint(volume: u64, file: u128) -> FileFingerprint {
    FileFingerprint {
        id: FileId { volume, file },
        length: 8192,
        modified: Some((10, 20)),
        change: Some((30, 40)),
    }
}

fn chunks() -> Vec<ChunkFingerprint> {
    vec![
        ChunkFingerprint {
            offset: 0,
            length: 2048,
            hash: [1; 32],
        },
        ChunkFingerprint {
            offset: 2048,
            length: 6144,
            hash: [2; 32],
        },
    ]
}

fn chunk_strategy() -> impl Strategy<Value = ChunkFingerprint> {
    (0u64..1 << 40, 1u32..=1 << 20, any::<[u8; 32]>()).prop_map(|(offset, length, hash)| {
        ChunkFingerprint {
            offset,
            length,
            hash,
        }
    })
}

fn fingerprint_strategy() -> impl Strategy<Value = FileFingerprint> {
    (
        any::<u64>(),
        any::<u128>(),
        any::<u64>(),
        proptest::option::of((any::<i64>(), 0i64..1_000_000_000)),
        proptest::option::of((any::<i64>(), 0i64..1_000_000_000)),
    )
        .prop_map(|(volume, file, length, modified, change)| FileFingerprint {
            id: FileId { volume, file },
            length,
            modified,
            change,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn chunk_lists_round_trip(
        key in fingerprint_strategy(),
        chunks in proptest::collection::vec(chunk_strategy(), 0..48),
    ) {
        let (dir, config) = config("roundtrip");
        {
            let index = ChunkIndex::open(&config, 7).unwrap();
            index.store_chunks(&key, &chunks).unwrap();
        }
        {
            let index = ChunkIndex::open(&config, 7).unwrap();
            prop_assert_eq!(index.load_chunks(&key).unwrap(), Some(chunks));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn any_identity_change_invalidates(key in fingerprint_strategy()) {
        let (dir, config) = config("identity");
        let stored = chunks();
        {
            let index = ChunkIndex::open(&config, 7).unwrap();
            index.store_chunks(&key, &stored).unwrap();
            let variants = [
                FileFingerprint { length: key.length.wrapping_add(1), ..key },
                FileFingerprint {
                    modified: if key.modified.is_some() { None } else { Some((0, 0)) },
                    ..key
                },
                FileFingerprint {
                    change: if key.change.is_some() { None } else { Some((0, 0)) },
                    ..key
                },
                FileFingerprint {
                    id: FileId { volume: key.id.volume.wrapping_add(1), ..key.id },
                    ..key
                },
                FileFingerprint {
                    id: FileId { file: key.id.file.wrapping_add(1), ..key.id },
                    ..key
                },
            ];
            for variant in variants {
                prop_assert_ne!(variant, key);
                prop_assert_eq!(index.load_chunks(&variant).unwrap(), None);
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn two_connections_share_committed_entries() {
    let (dir, config) = config("concurrent");
    let first = ChunkIndex::open(&config, 1).unwrap();
    let second = ChunkIndex::open(&config, 1).unwrap();
    let key = fingerprint(1, 2);
    first.store_chunks(&key, &chunks()).unwrap();
    assert_eq!(second.load_chunks(&key).unwrap(), Some(chunks()));
    second.store_content_hash(&key, [9; 32]).unwrap();
    assert_eq!(first.load_content_hash(&key).unwrap(), Some([9; 32]));
    drop(first);
    drop(second);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pruning_enforces_the_entry_budget() {
    let (dir, mut config) = config("budget");
    config.max_entries = Some(3);
    config.keep_runs = 0;
    let index = ChunkIndex::open(&config, 1).unwrap();
    for file in 0..10 {
        index
            .store_chunks(&fingerprint(1, file), &chunks())
            .unwrap();
    }
    let stats = index.prune().unwrap();
    assert!(stats.remaining <= 3, "{stats:?}");
    assert!(stats.budget_removed >= 7);
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stale_entries_from_earlier_runs_are_removed() {
    let (dir, mut config) = config("stale");
    config.keep_runs = 0;
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        for file in 0..4 {
            index
                .store_chunks(&fingerprint(1, file), &chunks())
                .unwrap();
        }
    }
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        let stats = index.prune().unwrap();
        assert_eq!(stats.stale_removed, 4);
        assert_eq!(stats.remaining, 0);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn chunk_parameter_change_invalidates_only_chunk_rows() {
    let (dir, config) = config("params");
    let key = fingerprint(3, 4);
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index.store_chunks(&key, &chunks()).unwrap();
        index.store_content_hash(&key, [5; 32]).unwrap();
    }
    {
        let index = ChunkIndex::open(&config, 2).unwrap();
        assert_eq!(index.load_chunks(&key).unwrap(), None);
        assert_eq!(index.load_content_hash(&key).unwrap(), Some([5; 32]));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn removed_files_disappear_from_the_index() {
    let (dir, config) = config("remove");
    let index = ChunkIndex::open(&config, 1).unwrap();
    let key = fingerprint(7, 8);
    index.store_chunks(&key, &chunks()).unwrap();
    assert!(index.remove_file(&key).unwrap());
    assert!(!index.remove_file(&key).unwrap());
    assert_eq!(index.load_chunks(&key).unwrap(), None);
    drop(index);
    std::fs::remove_dir_all(dir).unwrap();
}
