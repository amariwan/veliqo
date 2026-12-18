//! Incremental planning benchmark on a disposable synthetic dataset.
//!
//! Run with `cargo run --release -p veliqo --example bench_incremental`.
//! It measures whole-file planning and partial-content planning with and
//! without the durable fingerprint index, alternating the order and checking
//! that both paths produce the same plan. Real files are read; nothing is
//! mutated. Use a quiet machine: the numbers are wall-clock measurements.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use veliqo::core::{partial, portable as discovery};
use veliqo::domain::filesystem::{DedupeRange, FileStamp, FilesystemBackend, StorageExtent};
use veliqo::domain::fingerprint::{ChunkCache, ChunkFingerprint, FileFingerprint};
use veliqo::persistence::{ChunkIndex, IndexConfig};
use veliqo::system::NativeBackend;

/// A read-only backend that additionally advertises range alignment, so the
/// partial planner can run on any platform. No range is ever shared here.
struct AlignedBackend;

impl FilesystemBackend for AlignedBackend {
    fn capabilities(
        &self,
        path: &Path,
    ) -> std::io::Result<veliqo::domain::filesystem::Capabilities> {
        NativeBackend.capabilities(path)
    }

    fn stamp(&self, metadata: &std::fs::Metadata) -> veliqo::domain::filesystem::FileStamp {
        NativeBackend.stamp(metadata)
    }

    fn stamp_file(&self, file: &std::fs::File) -> std::io::Result<FileStamp> {
        NativeBackend.stamp_file(file)
    }

    fn stamp_path(&self, path: &Path) -> std::io::Result<FileStamp> {
        NativeBackend.stamp_path(path)
    }

    fn stamp_path_with_metadata(
        &self,
        path: &Path,
        metadata: &std::fs::Metadata,
    ) -> std::io::Result<FileStamp> {
        NativeBackend.stamp_path_with_metadata(path, metadata)
    }

    fn open_read(&self, path: &Path) -> std::io::Result<std::fs::File> {
        NativeBackend.open_read(path)
    }

    fn open_read_stamped(&self, path: &Path) -> std::io::Result<(std::fs::File, FileStamp)> {
        NativeBackend.open_read_stamped(path)
    }

    fn is_link(&self, metadata: &std::fs::Metadata) -> bool {
        NativeBackend.is_link(metadata)
    }

    // The fixture is freshly written and never shared by this benchmark.
    // Model its layout so range planning also runs on non-Linux hosts.
    fn storage_extents(&self, file: &std::fs::File) -> std::io::Result<Option<Vec<StorageExtent>>> {
        let length = file.metadata()?.len();
        Ok(Some(if length == 0 {
            Vec::new()
        } else {
            vec![StorageExtent {
                offset: 0,
                length,
                shared: false,
            }]
        }))
    }

    fn dedupe_range_alignment(&self, _path: &Path) -> std::io::Result<Option<u64>> {
        Ok(Some(4096))
    }
}

fn payload(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed | 1;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 0xff) as u8
        })
        .collect()
}

/// Per-document size. Larger files amortize the fixed per-file index cost.
fn document_size() -> usize {
    std::env::var("VELIQO_BENCH_DOC_BYTES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value >= 8192)
        .unwrap_or(512 * 1024)
}

/// A versioned document: a stable body with localized edits.
fn document(seed: u64, version: u64) -> Vec<u8> {
    let mut body = payload(seed, document_size());
    let edit = (version as usize * 977) % (body.len().saturating_sub(2048));
    let replacement = payload(seed ^ 0xabcd ^ version, 1024);
    body[edit..edit + 1024].copy_from_slice(&replacement);
    body
}

fn build_dataset(root: &Path) -> std::io::Result<u64> {
    std::fs::create_dir_all(root)?;
    let mut bytes = 0u64;
    for doc in 0..120u64 {
        for version in 0..2 {
            let content = document(doc, version);
            bytes += content.len() as u64;
            std::fs::write(root.join(format!("doc-{doc}-v{version}.txt")), content)?;
        }
    }
    for source in 0..40u64 {
        let content = payload(0x9000 + source, 48 * 1024);
        bytes += content.len() as u64;
        std::fs::write(root.join(format!("source-{source}.rs")), content)?;
    }
    for pair in 0..4u64 {
        let shared = payload(0x7000 + pair, 2 * 1024 * 1024);
        let mut first = shared.clone();
        first.extend_from_slice(&payload(0x1000 + pair, 512 * 1024));
        let mut second = shared;
        second.extend_from_slice(&payload(0x2000 + pair, 512 * 1024));
        for (name, content) in [("a", first), ("b", second)] {
            bytes += content.len() as u64;
            std::fs::write(root.join(format!("large-{pair}-{name}.bin")), content)?;
        }
    }
    let exact = payload(0x5151, 4 * 1024 * 1024);
    for name in ["exact-a.bin", "exact-b.bin"] {
        bytes += exact.len() as u64;
        std::fs::write(root.join(name), &exact)?;
    }
    Ok(bytes)
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values[values.len() / 2]
}

fn rounds() -> usize {
    std::env::var("VELIQO_BENCH_ROUNDS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| (1..=31).contains(value) && value % 2 == 1)
        .unwrap_or(3)
}

fn partial_signature(plan: &partial::PartialPlan) -> Vec<(usize, usize, Vec<DedupeRange>)> {
    plan.targets
        .iter()
        .map(|target| (target.source, target.target, target.ranges.clone()))
        .collect()
}

// Use the trait's per-file implementation as the comparison for SQL batching.
struct IndividualCache<'a>(&'a dyn ChunkCache);

impl ChunkCache for IndividualCache<'_> {
    fn load_chunks(&self, key: &FileFingerprint) -> std::io::Result<Option<Vec<ChunkFingerprint>>> {
        self.0.load_chunks(key)
    }

    fn load_chunks_bounded(
        &self,
        key: &FileFingerprint,
        limit: usize,
    ) -> std::io::Result<Option<Vec<ChunkFingerprint>>> {
        self.0.load_chunks_bounded(key, limit)
    }

    fn store_chunks(
        &self,
        key: &FileFingerprint,
        chunks: &[ChunkFingerprint],
    ) -> std::io::Result<()> {
        self.0.store_chunks(key, chunks)
    }

    fn mark_seen(&self, keys: &[FileFingerprint]) -> std::io::Result<()> {
        self.0.mark_seen(keys)
    }
}

fn main() -> std::io::Result<()> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(std::io::Error::other)?;
    let root = std::env::temp_dir().join(format!(
        "veliqo-incremental-bench-{}-{}",
        std::process::id(),
        stamp.as_nanos()
    ));
    let data = root.join("data");
    let result = (|| {
        let bytes = build_dataset(&data)?;
        let workers = discovery::available_workers();
        let backend = AlignedBackend;
        let scan = discovery::scan(std::slice::from_ref(&data), &[], 1, &backend, &|| false);
        let index_path = root.join("index.sqlite");
        let mut config = IndexConfig::new(index_path);
        config.memory_kib = 16 * 1024;
        let params = veliqo::core::chunking::Params::default().fingerprint();
        let quiet = || false;
        // The freshly generated fixture represents cold files. Use an
        // explicit clock so the policy does not reject all recent writes.
        let planning_time = SystemTime::now() + Duration::from_secs(31 * 24 * 60 * 60);

        println!(
            "dataset: {} files, {:.1} MiB, workers={workers}",
            scan.files.len(),
            bytes as f64 / (1024.0 * 1024.0)
        );

        // Compare cache query strategies on the same warmed index and plan.
        if std::env::var_os("VELIQO_BENCH_COMPARE_BATCH").is_some() {
            let index = ChunkIndex::open(&config, params)?;
            let individual = IndividualCache(&index);
            let plan = |cache: &dyn ChunkCache| {
                partial::plan_with_options(
                    &scan,
                    &discovery::Plan::default(),
                    &backend,
                    &partial::Options {
                        cache: Some(cache),
                        workers,
                        now: Some(planning_time),
                        ..Default::default()
                    },
                    &quiet,
                )
            };
            let reference = partial_signature(&plan(&index));
            let mut batched = Vec::new();
            let mut singles = Vec::new();
            for round in 0..rounds() {
                let order = if round % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                };
                for batch in order {
                    let cache: &dyn ChunkCache = if batch { &index } else { &individual };
                    let start = Instant::now();
                    let result = plan(cache);
                    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                    assert_eq!(result.cache_misses, 0);
                    assert_eq!(partial_signature(&result), reference);
                    if batch {
                        batched.push(elapsed);
                    } else {
                        singles.push(elapsed);
                    }
                }
            }
            println!(
                "CACHE_COMPARE_JSON={}",
                serde_json::json!({
                    "batched_ms": batched, "individual_ms": singles, "plans_equal": true,
                    "individual_over_batched": median(singles) / median(batched),
                    "rounds": rounds(), "files": scan.files.len()
                })
            );
            return Ok(());
        }

        // A warmed, read-only planning loop for native profilers. Index
        // creation, initial hashing and fixture generation precede the loop.
        if std::env::var_os("VELIQO_BENCH_PROFILE_CACHED").is_some() {
            let index = ChunkIndex::open(&config, params)?;
            let options = partial::Options {
                cache: Some(&index),
                workers,
                now: Some(planning_time),
                ..Default::default()
            };
            let reference = partial::plan_with_options(
                &scan,
                &discovery::Plan::default(),
                &backend,
                &options,
                &quiet,
            );
            let expected = partial_signature(&reference);
            let start = Instant::now();
            for _ in 0..1000 {
                let plan = partial::plan_with_options(
                    &scan,
                    &discovery::Plan::default(),
                    &backend,
                    &options,
                    &quiet,
                );
                assert_eq!(partial_signature(&plan), expected);
                assert_eq!(plan.cache_misses, 0);
            }
            println!("1000 cached partial plans in {:?}", start.elapsed());
            return Ok(());
        }

        // Whole-file planning, alternating the order each round.
        let mut plain_whole = Vec::new();
        let mut cached_whole = Vec::new();
        let mut reference_groups = None;
        for round in 0..rounds() {
            let order = if round % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            };
            for enabled in order {
                let index = if enabled {
                    Some(ChunkIndex::open(&config, params)?)
                } else {
                    None
                };
                let start = Instant::now();
                let plan = if let Some(index) = &index {
                    discovery::plan_bounded_cached(
                        &scan,
                        &backend,
                        &quiet,
                        workers,
                        Some(index as &dyn veliqo::domain::fingerprint::ContentHashCache),
                    )
                } else {
                    discovery::plan_bounded(&scan, &backend, &quiet, workers)
                };
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                match &reference_groups {
                    None => reference_groups = Some(plan.groups.clone()),
                    Some(reference) => assert_eq!(&plan.groups, reference, "cached plan differs"),
                }
                if enabled {
                    cached_whole.push(elapsed);
                } else {
                    plain_whole.push(elapsed);
                }
            }
        }

        // Partial-content planning on the same scan.
        let mut plain_partial = Vec::new();
        let mut cached_partial = Vec::new();
        let mut reference_targets = None;
        let mut hits = 0;
        let mut misses = 0;
        let mut bypasses = 0;
        let mut targets = 0;
        let mut ranges = 0;
        for round in 0..rounds() {
            let order = if round % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            };
            for enabled in order {
                let index = if enabled {
                    Some(ChunkIndex::open(&config, params)?)
                } else {
                    None
                };
                let options = partial::Options {
                    cache: index
                        .as_ref()
                        .map(|index| index as &dyn veliqo::domain::fingerprint::ChunkCache),
                    workers,
                    now: Some(planning_time),
                    ..Default::default()
                };
                let start = Instant::now();
                let plan = partial::plan_with_options(
                    &scan,
                    &discovery::Plan::default(),
                    &backend,
                    &options,
                    &quiet,
                );
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                match &reference_targets {
                    None => reference_targets = Some(partial_signature(&plan)),
                    Some(reference) => assert_eq!(
                        &partial_signature(&plan),
                        reference,
                        "cached partial plan differs"
                    ),
                }
                hits = plan.cache_hits;
                misses = plan.cache_misses;
                bypasses = plan.cache_bypasses;
                targets = plan.targets.len();
                ranges = plan.range_count;
                if enabled {
                    cached_partial.push(elapsed);
                } else {
                    plain_partial.push(elapsed);
                }
            }
        }

        if std::env::var_os("VELIQO_BENCH_JSON").is_some() {
            println!(
                "BENCH_JSON={}",
                serde_json::json!({
                    "files": scan.files.len(), "bytes": bytes, "workers": workers,
                    "whole_plain_ms": plain_whole, "whole_cached_ms": cached_whole,
                    "partial_plain_ms": plain_partial, "partial_cached_ms": cached_partial,
                    "last_partial_hits": hits, "last_partial_misses": misses,
                    "last_partial_bypasses": bypasses,
                    "plans_equal": true, "rounds": rounds(),
                    "partial_targets": targets, "partial_ranges": ranges,
                    "extent_layout_simulated": true,
                    "cold_clock_simulated": true,
                    "cache_open_and_scan_timed": false,
                    "first_cached_round_may_populate_index": true
                })
            );
        }
        let plain = median(plain_whole);
        let cached = median(cached_whole);
        println!(
            "whole-file plan: plain={plain:.1} ms cached={cached:.1} ms speedup={:.2}x",
            plain / cached.max(f64::EPSILON)
        );
        let plain = median(plain_partial);
        let cached = median(cached_partial);
        println!(
            "partial plan:    plain={plain:.1} ms cached={cached:.1} ms speedup={:.2}x (hits={hits} misses={misses})",
            plain / cached.max(f64::EPSILON)
        );
        Ok(())
    })();
    let cleanup = std::fs::remove_dir_all(&root);
    result.and(cleanup)
}
