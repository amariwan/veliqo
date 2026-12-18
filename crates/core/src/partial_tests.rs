use super::*;

#[test]
fn chunk_bound_respects_minimum_and_limit() {
    let min = u64::from(Params::default().min_size);
    assert_eq!(chunk_bound(0, 100), 0);
    assert_eq!(chunk_bound(min, 100), 1);
    assert_eq!(chunk_bound(min + 1, 100), 2);
    assert_eq!(chunk_bound(u64::MAX, 7), 7);
    assert_eq!(chunk_bound(min, 0), 0);
}

#[test]
fn small_files_bypass_cache_without_weakening_identity_keys() {
    use veliqo_domain::filesystem::FileId;
    let mut stamp = FileStamp {
        id: Some(FileId { volume: 1, file: 2 }),
        length: CACHE_MIN_BYTES - 1,
        modified: Some(SystemTime::UNIX_EPOCH),
        change: Some((1, 0)),
    };
    assert!(cache_key(&stamp).is_none());
    stamp.length = CACHE_MIN_BYTES;
    assert_eq!(cache_key(&stamp), FileFingerprint::from_stamp(&stamp));
    assert!(cache_key(&stamp).is_some());
    stamp.change = None;
    assert!(cache_key(&stamp).is_none());
}

#[test]
fn only_allocated_unshared_aligned_interiors_are_profitable() {
    let ranges = [DedupeRange {
        source_offset: 4096,
        target_offset: 0,
        length: 6 * 4096,
    }];
    let extents = [
        StorageExtent {
            offset: 0,
            length: 8192,
            shared: true,
        },
        StorageExtent {
            offset: 8192,
            length: 4096,
            shared: false,
        },
        // A hole follows the first unshared extent.
        StorageExtent {
            offset: 16384,
            length: 8192,
            shared: false,
        },
    ];
    assert_eq!(
        unshared_ranges(&ranges, &extents, 4096, 8),
        vec![
            DedupeRange {
                source_offset: 12288,
                target_offset: 8192,
                length: 4096
            },
            DedupeRange {
                source_offset: 20480,
                target_offset: 16384,
                length: 8192
            },
        ]
    );
}

#[test]
fn assigned_intervals_are_removed_with_source_offsets_preserved() {
    let range = DedupeRange {
        source_offset: 8192,
        target_offset: 0,
        length: 24576,
    };
    let occupied = BTreeMap::from([(4096, 8192), (16384, 20480)]);
    assert_eq!(
        without_overlap(&[range], &occupied),
        vec![
            DedupeRange {
                source_offset: 8192,
                target_offset: 0,
                length: 4096
            },
            DedupeRange {
                source_offset: 16384,
                target_offset: 8192,
                length: 8192
            },
            DedupeRange {
                source_offset: 28672,
                target_offset: 20480,
                length: 4096
            },
        ]
    );
}

#[test]
fn version_affinity_requires_the_same_directory_and_extension() {
    use std::path::Path;
    assert_eq!(
        version_affinity(Path::new("/a/report-v2.txt"), Path::new("/a/report-v3.txt")),
        (true, 1)
    );
    assert_eq!(
        version_affinity(
            Path::new("/a/report (2).txt"),
            Path::new("/a/report_v4.txt")
        ),
        (true, 2)
    );
    assert!(!version_affinity(Path::new("/a/report-v2.txt"), Path::new("/b/report-v3.txt")).0);
}

#[test]
fn alignment_requires_matching_residues_and_bounds() {
    let range = DedupeRange {
        source_offset: 10,
        target_offset: 4106,
        length: 10_000,
    };
    assert_eq!(
        align(range, 4096),
        Some(DedupeRange {
            source_offset: 4096,
            target_offset: 8192,
            length: 4096,
        })
    );
    assert_eq!(
        align(
            DedupeRange {
                target_offset: 4107,
                ..range
            },
            4096
        ),
        None
    );
    assert_eq!(align(range, 0), None);
    assert_eq!(align(DedupeRange { length: 5, ..range }, 4096), None);
}

#[test]
fn adjacent_chunks_are_coalesced_before_alignment() {
    let mut ranges = RangeSet::default();
    for offset in [0, 2048, 4096] {
        ranges.push(
            DedupeRange {
                source_offset: offset,
                target_offset: offset,
                length: 2048,
            },
            16,
        );
    }
    assert_eq!(ranges.ranges.len(), 1);
    assert_eq!(
        align(ranges.ranges[0], 4096).map(|range| range.length),
        Some(4096)
    );
}

#[test]
fn normalization_merges_adjacent_and_drops_overlaps() {
    let ranges = vec![
        DedupeRange {
            source_offset: 4096,
            target_offset: 0,
            length: 4096,
        },
        DedupeRange {
            source_offset: 8192,
            target_offset: 4096,
            length: 4096,
        },
        // Overlaps the previous target interval.
        DedupeRange {
            source_offset: 0,
            target_offset: 2048,
            length: 4096,
        },
    ];
    let normalized = normalize(ranges, 4096, 16);
    assert_eq!(
        normalized,
        vec![DedupeRange {
            source_offset: 4096,
            target_offset: 0,
            length: 8192,
        }]
    );
}

#[test]
fn cached_chunks_must_cover_the_file_exactly() {
    let limits = Limits::default();
    let good = vec![
        ChunkFingerprint {
            offset: 0,
            length: 2048,
            hash: [1; 32],
        },
        ChunkFingerprint {
            offset: 2048,
            length: 100,
            hash: [2; 32],
        },
    ];
    assert!(valid_cached(&good, 2148, &limits));
    assert!(!valid_cached(&good, 2149, &limits));
    assert!(!valid_cached(&good[1..], 2148, &limits));
    let mut overlap = good.clone();
    overlap[1].offset = 1024;
    assert!(!valid_cached(&overlap, 2148, &limits));
    let mut zero = good.clone();
    zero[0].hash = [0; 32];
    assert!(!valid_cached(&zero, 2148, &limits));
    let mut oversized = good.clone();
    oversized[1].length = Params::default().max_size + 1;
    assert!(!valid_cached(&oversized, 2149, &limits));
}

#[test]
fn decision_gates_unprofitable_candidates() {
    let entry = FileEntry {
        path: "/work/big.bin".into(),
        stamp: veliqo_domain::filesystem::FileStamp {
            id: Some(veliqo_domain::filesystem::FileId { volume: 1, file: 2 }),
            length: 1024 * 1024,
            modified: None,
            change: None,
        },
    };
    let small = assess_source(
        &entry,
        &[DedupeRange {
            source_offset: 0,
            target_offset: 0,
            length: 1024,
        }],
        WorkloadClass::Unknown,
        Resources::default(),
    );
    assert!(!small.accepted);
    let large = assess_source(
        &entry,
        &[DedupeRange {
            source_offset: 0,
            target_offset: 0,
            length: 512 * 1024,
        }],
        WorkloadClass::Unknown,
        Resources::default(),
    );
    assert!(large.accepted);
    let sparse = assess_source(
        &FileEntry {
            stamp: veliqo_domain::filesystem::FileStamp {
                length: 1024 * 1024 * 1024,
                ..entry.stamp.clone()
            },
            ..entry.clone()
        },
        &[DedupeRange {
            source_offset: 0,
            target_offset: 0,
            length: 512 * 1024,
        }],
        WorkloadClass::Unknown,
        Resources::default(),
    );
    assert!(!sparse.accepted);
    let busy = assess_source(
        &entry,
        &[DedupeRange {
            source_offset: 0,
            target_offset: 0,
            length: 512 * 1024,
        }],
        WorkloadClass::Unknown,
        Resources {
            cpu_headroom_percent: 0,
            ..Resources::default()
        },
    );
    assert!(!busy.accepted);
}

#[test]
fn fragmentation_signal_grows_with_small_ranges() {
    assert_eq!(fragmentation_percent(0, 0), 100);
    assert_eq!(fragmentation_percent(64 * 1024, 1), 0);
    assert!(fragmentation_percent(8 * 1024, 4) > 50);
}

#[test]
fn resource_samples_defer_work_under_pressure() {
    let mut sample = veliqo_domain::ResourceSnapshot {
        parallelism: Some(4),
        load_average: Some(2.0),
        ..Default::default()
    };
    assert_eq!(Resources::from_snapshot(&sample).cpu_headroom_percent, 50);
    sample.low_power_mode = Some(true);
    assert_eq!(Resources::from_snapshot(&sample).cpu_headroom_percent, 0);
    sample.low_power_mode = None;
    sample.load_average = Some(f64::NAN);
    assert_eq!(Resources::from_snapshot(&sample).cpu_headroom_percent, 100);
}
