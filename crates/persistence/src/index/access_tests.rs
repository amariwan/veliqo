use super::*;
use crate::index::IndexConfig;
use proptest::prelude::*;
use veliqo_domain::access::AccessKind;

fn file() -> FileFingerprint {
    FileFingerprint {
        id: FileId {
            volume: 8,
            file: u128::MAX - 1,
        },
        length: 4096,
        modified: Some((10, 11)),
        change: Some((12, 13)),
    }
}

#[test]
fn same_time_read_matches_domain_observation() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let mut config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    config.access_cache_policy = crate::index::AccessCachePolicy::Bypass;
    let index = ChunkIndex::open(&config, 1).unwrap();
    let event = AccessObservation {
        file: file(),
        at_unix_seconds: 100,
        kind: AccessKind::Read,
        bytes: 42,
    };
    let mut expected = None;
    for observation in [
        event,
        event,
        AccessObservation {
            bytes: u64::MAX,
            ..event
        },
        AccessObservation { bytes: 0, ..event },
        AccessObservation {
            kind: AccessKind::RandomRead,
            ..event
        },
        AccessObservation {
            at_unix_seconds: 101,
            ..event
        },
        AccessObservation {
            at_unix_seconds: 99,
            ..event
        },
        AccessObservation {
            file: FileFingerprint {
                length: 1,
                ..file()
            },
            ..event
        },
    ] {
        let updated = AccessProfile::observe(expected, observation);
        assert_eq!(
            index.record_accesses(&[observation]).unwrap(),
            usize::from(updated.is_some())
        );
        if let Some(profile) = updated {
            expected = Some(profile);
        }
        assert_eq!(
            index.load_access_profiles(&[observation.file]).unwrap()[0],
            expected.filter(|p| p.file == observation.file)
        );
    }
}

#[test]
fn simple_read_batch_falls_back_for_missing_and_changed_profiles() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let mut config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    config.access_cache_policy = crate::index::AccessCachePolicy::Bypass;
    let index = ChunkIndex::open(&config, 1).unwrap();
    let events: Vec<_> = (0..32_u128)
        .rev()
        .map(|id| AccessObservation {
            file: FileFingerprint {
                id: FileId {
                    volume: 8,
                    file: id,
                },
                ..file()
            },
            at_unix_seconds: 100,
            kind: AccessKind::Read,
            bytes: u64::MAX,
        })
        .collect();
    let mut expected = Vec::new();
    for (i, event) in events.iter().copied().enumerate() {
        let seed = AccessObservation {
            file: FileFingerprint {
                length: 1,
                ..event.file
            },
            ..event
        };
        let previous = match i {
            0 => None,
            1 => {
                index.record_accesses(&[seed]).unwrap();
                AccessProfile::observe(None, seed)
            }
            _ => {
                index.record_accesses(&[event]).unwrap();
                AccessProfile::observe(None, event)
            }
        };
        expected.push(AccessProfile::observe(previous, event));
    }
    assert_eq!(index.record_accesses(&events).unwrap(), events.len());
    let files: Vec<_> = events.iter().map(|event| event.file).collect();
    assert_eq!(index.load_access_profiles(&files).unwrap(), expected);
}

#[test]
fn read_update_bindings_follow_each_fingerprint_and_event() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let mut config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    config.access_cache_policy = crate::index::AccessCachePolicy::Bypass;
    let index = ChunkIndex::open(&config, 1).unwrap();
    let seeds: Vec<_> = (0..64_u64)
        .map(|id| {
            let group = id / 8;
            AccessObservation {
                file: FileFingerprint {
                    id: FileId {
                        volume: 8 + group / 4,
                        file: u128::from(id),
                    },
                    length: 4096 + group,
                    modified: Some((10 + group as i64, group as i64)),
                    change: Some((20 + group as i64, group as i64)),
                },
                at_unix_seconds: 100 + group as i64,
                kind: AccessKind::Read,
                bytes: 42 + group,
            }
        })
        .collect();
    assert_eq!(index.record_accesses(&seeds).unwrap(), seeds.len());
    let events: Vec<_> = seeds
        .iter()
        .map(|seed| AccessObservation {
            at_unix_seconds: seed.at_unix_seconds + (seed.file.length % 2) as i64,
            bytes: seed.bytes * 2,
            ..*seed
        })
        .collect();
    assert_eq!(index.record_accesses(&events).unwrap(), events.len());
    let expected: Vec<_> = seeds
        .iter()
        .zip(&events)
        .map(|(seed, event)| AccessProfile::observe(AccessProfile::observe(None, *seed), *event))
        .collect();
    let files: Vec<_> = events.iter().map(|event| event.file).collect();
    assert_eq!(index.load_access_profiles(&files).unwrap(), expected);
}

#[test]
fn advancing_read_batches_match_domain_at_window_boundaries() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let mut config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    config.access_cache_policy = crate::index::AccessCachePolicy::Bypass;
    let index = ChunkIndex::open(&config, 1).unwrap();
    let files: Vec<_> = (0..32_u128)
        .map(|id| FileFingerprint {
            id: FileId {
                volume: 8,
                file: id,
            },
            ..file()
        })
        .collect();
    let mut expected = vec![None; files.len()];
    for timestamp in [100, 101, 101, 99, 2_592_100, 2_592_101] {
        let events: Vec<_> = files
            .iter()
            .copied()
            .map(|file| AccessObservation {
                file,
                at_unix_seconds: timestamp,
                kind: AccessKind::Read,
                bytes: u64::MAX,
            })
            .collect();
        let mut accepted = 0;
        for (previous, event) in expected.iter_mut().zip(&events) {
            if let Some(profile) = AccessProfile::observe(*previous, *event) {
                *previous = Some(profile);
                accepted += 1;
            }
        }
        assert_eq!(index.record_accesses(&events).unwrap(), accepted);
        assert_eq!(index.load_access_profiles(&files).unwrap(), expected);
    }
}

#[test]
fn multi_tile_reads_observe_one_committed_batch() {
    use crate::index::AccessCachePolicy;
    let sandbox = sandbox::Sandbox::new().unwrap();
    let mut config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    config.access_cache_policy = AccessCachePolicy::Bypass;
    let reader = ChunkIndex::open(&config, 1).unwrap();
    let writer = ChunkIndex::open(&config, 1).unwrap();
    let files: Vec<_> = (0..128_u128)
        .map(|id| FileFingerprint {
            id: FileId {
                volume: 8,
                file: id,
            },
            ..file()
        })
        .collect();
    let events: Vec<_> = files
        .iter()
        .copied()
        .map(|file| AccessObservation {
            file,
            at_unix_seconds: 100,
            kind: AccessKind::Read,
            bytes: 42,
        })
        .collect();
    writer.record_accesses(&events).unwrap();
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let task = scope.spawn(|| {
            start.wait();
            for _ in 0..30 {
                writer.record_accesses(&events).unwrap();
            }
        });
        start.wait();
        for _ in 0..30 {
            let profiles = reader.load_access_profiles(&files).unwrap();
            let count = profiles[0].unwrap().reads;
            assert!(
                profiles
                    .iter()
                    .all(|profile| profile.unwrap().reads == count)
            );
        }
        task.join().unwrap();
    });
}

#[test]
fn poisoned_cache_fails_closed_without_committing() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let other = ChunkIndex::open(&config, 1).unwrap();
    let event = AccessObservation {
        file: file(),
        at_unix_seconds: 100,
        kind: AccessKind::Read,
        bytes: 42,
    };
    index.record_accesses(&[event]).unwrap();
    std::thread::scope(|scope| {
        let task = scope.spawn(|| {
            let _guard = index.access_cache.lock().unwrap();
            panic!("injected cache failure");
        });
        assert!(task.join().is_err());
    });
    assert!(index.record_accesses(&[event]).is_err());
    assert!(index.load_access_profiles(&[file()]).is_err());
    assert_eq!(
        other.load_access_profiles(&[file()]).unwrap()[0]
            .unwrap()
            .reads,
        1
    );
}

#[test]
fn policies_preserve_commits_across_rollback_and_external_writes() {
    use crate::index::AccessCachePolicy;
    for policy in [
        AccessCachePolicy::Bypass,
        AccessCachePolicy::TinyLfu,
        AccessCachePolicy::S3Fifo,
    ] {
        let sandbox = sandbox::Sandbox::new().unwrap();
        let mut config = IndexConfig::new(sandbox.path().join("index.sqlite"));
        config.access_cache_policy = policy;
        let index = ChunkIndex::open(&config, 1).unwrap();
        let other = ChunkIndex::open(&config, 1).unwrap();
        let event = AccessObservation {
            file: file(),
            at_unix_seconds: 100,
            kind: AccessKind::Read,
            bytes: 42,
        };
        for _ in 0..5 {
            index.record_accesses(&[event]).unwrap();
        }
        if policy != AccessCachePolicy::Bypass {
            assert!(index.access_cache_stats().hits > 0);
        }
        index.lock().execute_batch("CREATE TEMP TRIGGER fail_profile BEFORE UPDATE ON access_profiles BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
        assert!(index.record_accesses(&[event]).is_err());
        index
            .lock()
            .execute_batch("DROP TRIGGER fail_profile;")
            .unwrap();
        assert_eq!(
            index.load_access_profiles(&[file()]).unwrap()[0]
                .unwrap()
                .reads,
            5
        );
        other.record_accesses(&[event]).unwrap();
        assert_eq!(
            index.load_access_profiles(&[file()]).unwrap()[0]
                .unwrap()
                .reads,
            6
        );
        index.record_accesses(&[event]).unwrap();
        assert_eq!(
            other.load_access_profiles(&[file()]).unwrap()[0]
                .unwrap()
                .reads,
            7
        );
        let changed = FileFingerprint {
            length: 1,
            ..file()
        };
        assert!(index.load_access_profiles(&[changed]).unwrap()[0].is_none());
    }
}

#[test]
fn snapshot_directory_handles_colliding_identities() {
    let mut table = SnapshotTable::new(32);
    for i in 0..32_u128 {
        // These identities have the same mixed input in SnapshotTable::start.
        let high = i << 64;
        let low = (i as u64).rotate_left(23) as u128;
        let event = AccessObservation {
            file: FileFingerprint {
                id: FileId {
                    volume: 8,
                    file: high | low,
                },
                ..file()
            },
            at_unix_seconds: 100,
            kind: AccessKind::Read,
            bytes: 1,
        };
        table.insert(AccessProfile::observe(None, event).unwrap());
    }
    for i in 0..32_u128 {
        let id = FileId {
            volume: 8,
            file: (i << 64) | (i as u64).rotate_left(23) as u128,
        };
        assert_eq!(table.get(id).unwrap().file.id, id);
    }
    assert!(table.get(FileId { volume: 9, file: 0 }).is_none());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn coalescing_matches_ordered_observations(
        samples in prop::collection::vec((0_u8..8, 0_u8..4, 0_i64..100, 0_u64..1000, 0_u8..4), 1..160)
    ) {
        let sandbox = sandbox::Sandbox::new().unwrap();
        let index = ChunkIndex::open(&IndexConfig::new(sandbox.path().join("index.sqlite")), 1).unwrap();
        let mut expected = HashMap::<FileId, AccessProfile>::new();
        let mut events = Vec::new();
        let mut accepted = 0;
        for (id, revision, time, bytes, kind) in samples {
            let file = FileFingerprint {
                id: FileId { volume: 8, file: u128::from(id) },
                length: u64::from(revision), ..file()
            };
            let event = AccessObservation {
                file, at_unix_seconds: time, bytes,
                kind: match kind {
                    0 => AccessKind::Read, 1 => AccessKind::SequentialRead,
                    2 => AccessKind::RandomRead, _ => AccessKind::Write,
                },
            };
            if let Some(profile) = AccessProfile::observe(expected.get(&file.id).copied(), event) {
                expected.insert(file.id, profile);
                accepted += 1;
            }
            events.push(event);
        }
        prop_assert_eq!(index.record_accesses(&events).unwrap(), accepted);
        let profiles: Vec<_> = expected.values().copied().collect();
        let keys: Vec<_> = profiles.iter().map(|p| p.file).collect();
        let loaded = index.load_access_profiles(&keys).unwrap();
        prop_assert_eq!(loaded, profiles.into_iter().map(Some).collect::<Vec<_>>());
    }
}

#[test]
fn snapshots_detect_local_external_and_volume_changes() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let other = ChunkIndex::open(&config, 1).unwrap();
    index.observe_volume(8, "first", sandbox.path()).unwrap();
    let event = AccessObservation {
        file: file(),
        at_unix_seconds: 100,
        kind: AccessKind::Read,
        bytes: 42,
    };
    index.record_volume_accesses(8, "first", &[event]).unwrap();
    let snapshot = index.access_snapshot(&[file()]).unwrap();
    assert!(snapshot.is_current(&index).unwrap());
    assert!(!snapshot.is_current(&other).unwrap());
    assert_eq!(snapshot.get(&file()).unwrap().reads, 1);
    assert!(
        snapshot
            .get(&FileFingerprint {
                length: 1,
                ..file()
            })
            .is_none()
    );
    other.record_volume_accesses(8, "first", &[event]).unwrap();
    assert!(!snapshot.is_current(&index).unwrap());
    let snapshot = index.access_snapshot(&[file()]).unwrap();
    index.record_volume_accesses(8, "first", &[event]).unwrap();
    assert!(!snapshot.is_current(&index).unwrap());
    other.observe_volume(8, "second", sandbox.path()).unwrap();
    assert!(index.record_volume_accesses(8, "first", &[event]).is_err());
    assert!(
        index
            .access_snapshot(&[file()])
            .unwrap()
            .get(&file())
            .is_none()
    );
    assert!(
        index
            .access_snapshot(&vec![file(); MAX_ACCESS_SNAPSHOT + 1])
            .is_err()
    );
}

#[test]
fn concurrent_connections_do_not_lose_updates() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    let indexes: Vec<_> = (0..4)
        .map(|_| ChunkIndex::open(&config, 1).unwrap())
        .collect();
    indexes[0]
        .observe_volume(8, "first", sandbox.path())
        .unwrap();
    let event = AccessObservation {
        file: file(),
        at_unix_seconds: 100,
        kind: AccessKind::Read,
        bytes: 1,
    };
    let barrier = std::sync::Barrier::new(indexes.len());
    std::thread::scope(|scope| {
        for index in &indexes {
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                for _ in 0..25 {
                    assert_eq!(
                        index
                            .record_volume_accesses(8, "first", &[event; 32])
                            .unwrap(),
                        32
                    );
                }
            });
        }
    });
    let profile = indexes[0].load_access_profiles(&[file()]).unwrap()[0].unwrap();
    assert_eq!((profile.reads, profile.read_bytes), (3200, 3200));
}

#[test]
fn profiles_survive_restart_and_invalidate_on_change_or_volume_reuse() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    let event = AccessObservation {
        file: file(),
        at_unix_seconds: 100,
        kind: AccessKind::RandomRead,
        bytes: 42,
    };
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index.observe_volume(8, "volume-a", sandbox.path()).unwrap();
        assert_eq!(
            index
                .record_accesses(&[
                    event,
                    AccessObservation {
                        at_unix_seconds: 101,
                        kind: AccessKind::Write,
                        ..event
                    }
                ])
                .unwrap(),
            2
        );
        assert_eq!(
            index
                .record_accesses(&[
                    event,
                    AccessObservation {
                        at_unix_seconds: i64::MAX,
                        ..event
                    }
                ])
                .unwrap(),
            0
        );
        assert!(index.record_accesses(&vec![event; BATCH_ROWS + 1]).is_err());
    }
    let index = ChunkIndex::open(&config, 1).unwrap();
    let profile = index.load_access_profiles(&[file()]).unwrap()[0].unwrap();
    assert_eq!(
        (profile.reads, profile.writes, profile.random_reads),
        (1, 1, 1)
    );
    assert!(
        index
            .load_access_profiles(&[FileFingerprint {
                length: 1,
                ..file()
            }])
            .unwrap()[0]
            .is_none()
    );
    assert!(index.observe_volume(8, "volume-b", sandbox.path()).unwrap());
    assert!(index.load_access_profiles(&[file()]).unwrap()[0].is_none());
}

#[test]
fn migrates_version_three_index_without_losing_hashes() {
    use veliqo_domain::fingerprint::ContentHashCache;
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index.store_content_hash(&file(), [7; 32]).unwrap();
    }
    let connection = Connection::open(&config.path).unwrap();
    super::super::remove_retention_schema(&connection).unwrap();
    connection
        .execute_batch("DROP TABLE access_profiles; PRAGMA user_version=3;")
        .unwrap();
    drop(connection);
    let index = ChunkIndex::open(&config, 1).unwrap();
    assert_eq!(index.load_content_hash(&file()).unwrap(), Some([7; 32]));
    assert!(index.load_access_profiles(&[file()]).unwrap()[0].is_none());
}
