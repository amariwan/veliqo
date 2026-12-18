//! Content index benchmark on a disposable synthetic dataset.
//!
//! Run with `cargo run --release -p veliqo --example bench_index`.
//! It measures indexing throughput, incremental rescans at several change
//! rates, lookup latency, storage overhead, peak memory, rebuild and recovery
//! time, and how many content reads the cache avoids. Real files are read;
//! nothing outside the temporary dataset is touched. Use a quiet machine.
//!
//! `VELIQO_BENCH_FILES` (default 4000) and `VELIQO_BENCH_DIRS` (default 400)
//! scale the dataset.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use veliqo::core::portable::{self as discovery, Scan};
use veliqo::domain::filesystem::{Capabilities, FileStamp, FilesystemBackend};
use veliqo::domain::fingerprint::{
    ChunkCache, ContentHashCache, FileFingerprint, TreeCache, TreeEntry,
};
use veliqo::persistence::{Change, ChunkIndex, IndexConfig};
use veliqo::system::NativeBackend;

/// Counts content reads and per-file stats while delegating to the backend.
#[derive(Default)]
struct CountingBackend {
    reads: AtomicU64,
    stats: AtomicUsize,
}

impl CountingBackend {
    fn snapshot(&self) -> (u64, usize) {
        (
            self.reads.load(Ordering::Relaxed),
            self.stats.load(Ordering::Relaxed),
        )
    }
}

impl FilesystemBackend for CountingBackend {
    fn capabilities(&self, path: &Path) -> io::Result<Capabilities> {
        NativeBackend.capabilities(path)
    }

    fn open_read(&self, path: &Path) -> io::Result<fs::File> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        NativeBackend.open_read(path)
    }

    fn stamp(&self, metadata: &fs::Metadata) -> FileStamp {
        NativeBackend.stamp(metadata)
    }

    fn stamp_path(&self, path: &Path) -> io::Result<FileStamp> {
        self.stats.fetch_add(1, Ordering::Relaxed);
        NativeBackend.stamp_path(path)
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

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

struct Dataset {
    files: Vec<PathBuf>,
    bytes: u64,
}

fn build(root: &Path, files: usize, dirs: usize) -> io::Result<Dataset> {
    fs::create_dir_all(root)?;
    let per_dir = files.div_ceil(dirs).max(1);
    let mut paths = Vec::with_capacity(files);
    let mut bytes = 0u64;
    for index in 0..files {
        let dir = root.join(format!("d{:04}", index / per_dir));
        if index % per_dir == 0 {
            fs::create_dir_all(&dir)?;
        }
        // Groups of identical content exercise duplicate detection.
        let content = payload((index / 8) as u64, 8192 + (index % 8) * 512);
        let path = dir.join(format!("f{index:06}.bin"));
        fs::write(&path, &content)?;
        bytes += content.len() as u64;
        paths.push(path);
    }
    Ok(Dataset {
        files: paths,
        bytes,
    })
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values[values.len() / 2]
}

/// Compare discovery alone against an unchanged, explicitly trusted fixture.
/// The fixture has no concurrent writers during these rounds.
fn compare_unchanged_scans(
    roots: &[PathBuf],
    index: &ChunkIndex,
    backend: &impl FilesystemBackend,
) {
    let mut plain_times = Vec::new();
    let mut cached_times = Vec::new();
    for round in 0..7 {
        let run = |cached| {
            let start = Instant::now();
            let scan = if cached {
                discovery::scan_with_tree(roots, &[], 0, backend, &|| false, Some(index))
            } else {
                discovery::scan(roots, &[], 0, backend, &|| false)
            };
            (scan, ms(start))
        };
        let (mut plain, plain_ms, mut cached, cached_ms) = if round % 2 == 0 {
            let (plain, plain_ms) = run(false);
            let (cached, cached_ms) = run(true);
            (plain, plain_ms, cached, cached_ms)
        } else {
            let (cached, cached_ms) = run(true);
            let (plain, plain_ms) = run(false);
            (plain, plain_ms, cached, cached_ms)
        };
        plain.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        cached.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(plain.files, cached.files, "cached discovery differs");
        assert_eq!(plain.directories, cached.directories);
        assert_eq!(plain.unreadable, cached.unreadable);
        plain_times.push(plain_ms);
        cached_times.push(cached_ms);
    }
    let plain = median(plain_times);
    let cached = median(cached_times);
    println!(
        "equivalent scan: plain {plain:.3} ms, trusted {cached:.3} ms, {:.2}x (7 alternating rounds)",
        plain / cached.max(f64::EPSILON)
    );
}

/// Peak resident set of this process, in bytes, where the platform reports it.
fn peak_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: getrusage fills a plain C struct owned by this frame.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            // ru_maxrss is in bytes on macOS.
            return Some(usage.ru_maxrss as u64);
        }
        None
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

struct Run {
    scan_ms: f64,
    plan_ms: f64,
    files: usize,
    stats: usize,
}

impl Run {
    fn total_ms(&self) -> f64 {
        self.scan_ms + self.plan_ms
    }
}

fn run_once(
    roots: &[PathBuf],
    index: &ChunkIndex,
    backend: &CountingBackend,
    workers: usize,
    cached_plan: bool,
) -> Run {
    let tree = index as &dyn TreeCache;
    let (_, stats_before) = backend.snapshot();
    let start = Instant::now();
    let scan = discovery::scan_with_tree(roots, &[], 0, backend, &|| false, Some(tree));
    let scan_ms = ms(start);
    let start = Instant::now();
    if cached_plan {
        let _ = discovery::plan_bounded_cached(
            &scan,
            backend,
            &|| false,
            workers,
            Some(index as &dyn veliqo::domain::fingerprint::ContentHashCache),
        );
    } else {
        let _ = discovery::plan_bounded(&scan, backend, &|| false, workers);
    }
    let plan_ms = ms(start);
    let (_, stats) = backend.snapshot();
    Run {
        scan_ms,
        plan_ms,
        files: scan.files.len(),
        stats: stats - stats_before,
    }
}

fn main() -> io::Result<()> {
    let files = env_usize("VELIQO_BENCH_FILES", 4000);
    let dirs = env_usize("VELIQO_BENCH_DIRS", 400);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let root = std::env::temp_dir().join(format!(
        "veliqo-index-bench-{}-{}",
        std::process::id(),
        stamp.as_nanos()
    ));
    let result = (|| {
        let data = root.join("data");
        let dataset = build(&data, files, dirs)?;
        let roots = vec![data.clone()];
        let workers = discovery::available_workers();
        let backend = CountingBackend::default();
        let index = ChunkIndex::open(&IndexConfig::new(root.join("index.sqlite")), 1)?;
        println!(
            "dataset: {} files, {:.1} MiB, {} workers",
            dataset.files.len(),
            dataset.bytes as f64 / (1024.0 * 1024.0),
            workers
        );

        // Baselines: the same walk without recording, and the same plan
        // without the content cache.
        let walk_only = {
            let start = Instant::now();
            let scan = discovery::scan(&roots, &[], 0, &backend, &|| false);
            let scan_ms = ms(start);
            let start = Instant::now();
            let _ = discovery::plan_bounded(&scan, &backend, &|| false, workers);
            (scan_ms, ms(start), scan.files.len())
        };
        println!(
            "baselines:       walk {:.1} ms, cold plan {:.1} ms ({} files, no index)",
            walk_only.0, walk_only.1, walk_only.2
        );

        // Initial indexing: full walk, tree recording, cold content plan.
        let cold = run_once(&roots, &index, &backend, workers, true);
        println!(
            "initial index:   {:7.1} ms  {:8.0} files/s  {:6.1} MiB/s  (scan {:.1}, plan {:.1})",
            cold.total_ms(),
            cold.files as f64 / (cold.total_ms() / 1000.0),
            dataset.bytes as f64 / (1024.0 * 1024.0) / (cold.total_ms() / 1000.0),
            cold.scan_ms,
            cold.plan_ms
        );
        println!(
            "  scan overhead: {:.1} ms recording ({:.2}x), plan delta {:+.1} ms (cold cache)",
            cold.scan_ms - walk_only.0,
            cold.scan_ms / walk_only.0.max(f64::EPSILON),
            cold.plan_ms - walk_only.1
        );

        // Write throughput of the tree at several batch sizes, on a fresh
        // database each time so inserts are not updates.
        {
            let plain = discovery::scan(&roots, &[], 0, &backend, &|| false);
            let entries: Vec<(PathBuf, TreeEntry)> = plain
                .files
                .iter()
                .map(|file| (file.path.clone(), TreeEntry::file(file.stamp.clone())))
                .collect();
            for (batch, memory_kib) in [
                (1024, 16 * 1024),
                (1024, 64 * 1024),
                (4096, 64 * 1024),
                (16384, 64 * 1024),
            ] {
                let path = root.join(format!("writes-{batch}-{memory_kib}.sqlite"));
                let mut settings = IndexConfig::new(path);
                settings.memory_kib = memory_kib;
                let scratch = ChunkIndex::open(&settings, 1)?;
                let start = Instant::now();
                for chunk in entries.chunks(batch) {
                    scratch.record_many(chunk)?;
                }
                println!(
                    "tree writes:     {:5} rows/batch, {:4} MiB cache  {:7.1} ms  {:6.0} rows/ms",
                    batch,
                    memory_kib / 1024,
                    ms(start),
                    entries.len() as f64 / ms(start).max(f64::EPSILON)
                );
            }
        }

        // Unchanged rescan: the watcher covered an empty interval.
        index.set_tree_trusted(true);
        index.reconcile(&[])?;
        compare_unchanged_scans(&roots, &index, &backend);
        let mut unchanged = Vec::new();
        for _ in 0..5 {
            unchanged.push(run_once(&roots, &index, &backend, workers, true));
        }
        let warm = &unchanged[unchanged.len() / 2];
        let unchanged_scan = median(unchanged.iter().map(|run| run.scan_ms).collect());
        let unchanged_plan = median(unchanged.iter().map(|run| run.plan_ms).collect());
        let baseline_scan = cold.scan_ms;
        let baseline_plan = cold.plan_ms;
        println!(
            "unchanged:       {:7.1} ms  scan {:.2}x faster ({:.1} -> {:.1} ms), \
             plan {:.2}x faster ({:.1} -> {:.1} ms), {} stats",
            unchanged_scan + unchanged_plan,
            baseline_scan / unchanged_scan.max(f64::EPSILON),
            baseline_scan,
            unchanged_scan,
            baseline_plan / unchanged_plan.max(f64::EPSILON),
            baseline_plan,
            unchanged_plan,
            warm.stats
        );

        // Rehash avoided: a cold plan against the warm cache.
        let plain_reads = {
            let scan: Scan = discovery::scan_with_tree(
                &roots,
                &[],
                0,
                &backend,
                &|| false,
                Some(&index as &dyn TreeCache),
            );
            let (before, _) = backend.snapshot();
            let _ = discovery::plan_bounded(&scan, &backend, &|| false, workers);
            let (after, _) = backend.snapshot();
            after - before
        };
        let cached_reads = {
            let scan = discovery::scan_with_tree(
                &roots,
                &[],
                0,
                &backend,
                &|| false,
                Some(&index as &dyn TreeCache),
            );
            let (before, _) = backend.snapshot();
            let _ = discovery::plan_bounded_cached(
                &scan,
                &backend,
                &|| false,
                workers,
                Some(&index as &dyn veliqo::domain::fingerprint::ContentHashCache),
            );
            let (after, _) = backend.snapshot();
            after - before
        };
        println!(
            "content reads:   {plain_reads} without cache -> {cached_reads} with cache ({} avoided)",
            plain_reads.saturating_sub(cached_reads)
        );

        // Modified fractions: rewrite a share of files, declare those paths.
        for percent in [1usize, 5, 10] {
            let count = (dataset.files.len() * percent / 100).max(1);
            let step = dataset.files.len() / count;
            let mut changed = Vec::with_capacity(count);
            for index in (0..dataset.files.len()).step_by(step.max(1)).take(count) {
                let path = &dataset.files[index];
                let content = payload(0xdead ^ index as u64, 8192 + index % 512);
                fs::write(path, content)?;
                changed.push(path.clone());
            }
            let start = Instant::now();
            let outcome = index.reconcile(
                &changed
                    .iter()
                    .cloned()
                    .map(Change::Modified)
                    .collect::<Vec<_>>(),
            )?;
            let reconcile_ms = ms(start);
            let mut runs = Vec::new();
            for _ in 0..3 {
                runs.push(run_once(&roots, &index, &backend, workers, true));
            }
            let scan_ms = median(runs.iter().map(|run| run.scan_ms).collect());
            let plan_ms = median(runs.iter().map(|run| run.plan_ms).collect());
            println!(
                "{percent:2}% modified:   {:7.1} ms  scan {:.2}x faster ({:.1} -> {:.1} ms), \
                 plan {:.1} ms, reconcile {:.2} ms for {} paths ({} rows)",
                scan_ms + plan_ms,
                baseline_scan / scan_ms.max(f64::EPSILON),
                baseline_scan,
                scan_ms,
                plan_ms,
                reconcile_ms,
                changed.len(),
                outcome.forgotten
            );
        }

        // Batched content-hash lookups and retention updates.
        {
            let keys: Vec<FileFingerprint> = dataset
                .files
                .iter()
                .filter_map(|path| {
                    let stamp = backend.stamp_path(path).ok()?;
                    FileFingerprint::from_stamp(&stamp)
                })
                .collect();
            let start = Instant::now();
            let mut hits = 0usize;
            for chunk in keys.chunks(4096) {
                hits += index
                    .load_content_hash_many(chunk)?
                    .iter()
                    .filter(|digest| digest.is_some())
                    .count();
            }
            let batch_ms = ms(start);
            let start = Instant::now();
            for chunk in keys.chunks(512) {
                ChunkCache::mark_seen(&index, chunk)?;
            }
            println!(
                "hash lookups:    {:.2} us/file batched ({} hits), mark_seen {:.1} ms",
                batch_ms * 1000.0 / keys.len() as f64,
                hits,
                ms(start)
            );
        }

        // Optional diagnostics cost per recorded query.
        {
            use veliqo::persistence::sql::{QueryMetrics, index::QueryId};
            let metrics = QueryMetrics::new();
            let id = QueryId::TreeLookup;
            let rounds = 1_000_000u32;
            let start = Instant::now();
            for _ in 0..rounds {
                metrics.record(std::hint::black_box(id), std::time::Duration::from_nanos(1));
            }
            let off = start.elapsed().as_nanos() as f64 / f64::from(rounds);
            metrics.set_enabled(true);
            let start = Instant::now();
            for _ in 0..rounds {
                metrics.record(std::hint::black_box(id), std::time::Duration::from_nanos(1));
            }
            let on = start.elapsed().as_nanos() as f64 / f64::from(rounds);
            let counted = metrics.snapshot()[id as usize].executions;
            assert_eq!(counted, u64::from(rounds), "counter was optimized away");
            println!(
                "diagnostics:     {off:.1} ns/query disabled, {on:.1} ns/query enabled \
                 ({counted} recorded)"
            );
        }

        // Lookup latency over the recorded tree.
        {
            let sample: Vec<&PathBuf> = dataset.files.iter().take(2000).collect();
            let rounds = 20;
            let start = Instant::now();
            let mut hits = 0usize;
            for _ in 0..rounds {
                for path in &sample {
                    if index.lookup(path)?.is_some() {
                        hits += 1;
                    }
                }
            }
            let elapsed = start.elapsed().as_secs_f64();
            println!(
                "lookup:          {:.2} us/entry ({} hits over {} lookups)",
                elapsed * 1e6 / (rounds * sample.len()) as f64,
                hits,
                rounds * sample.len()
            );
        }

        // Storage overhead and peak memory.
        let stats = index.stats()?;
        println!(
            "storage:         {:.2} MiB index for {:.1} MiB data ({:.3}% overhead), \
             {} file rows, {} tree rows",
            stats.database_bytes as f64 / (1024.0 * 1024.0),
            dataset.bytes as f64 / (1024.0 * 1024.0),
            100.0 * stats.database_bytes as f64 / dataset.bytes.max(1) as f64,
            stats.files,
            stats.tree_entries
        );
        if let Some(peak) = peak_memory_bytes() {
            println!(
                "peak memory:     {:.1} MiB",
                peak as f64 / (1024.0 * 1024.0)
            );
        }

        // Rebuild: discard the tree and walk again.
        {
            let discarded = index.discard_tree()?;
            let start = Instant::now();
            let rebuilt = discovery::scan_with_tree(
                &roots,
                &[],
                0,
                &backend,
                &|| false,
                Some(&index as &dyn TreeCache),
            );
            println!(
                "rebuild:         {:.1} ms for {} files ({} tree rows discarded)",
                ms(start),
                rebuilt.files.len(),
                discarded
            );
        }

        // Recovery: damage a copy and measure the automatic rebuild.
        {
            index.checkpoint()?;
            let damaged = root.join("damaged.sqlite");
            fs::copy(root.join("index.sqlite"), &damaged)?;
            let length = fs::metadata(&damaged)?.len();
            let file = fs::OpenOptions::new().write(true).open(&damaged)?;
            file.set_len(length / 2)?;
            drop(file);
            let start = Instant::now();
            let recovered = ChunkIndex::open(&IndexConfig::new(damaged.clone()), 1)?;
            println!(
                "recovery:        {:.1} ms, replacement at {}, damaged copy kept: {}",
                ms(start),
                recovered.path().display(),
                recovered.recovered_from().is_some()
            );
            drop(recovered);
        }

        // The planner's bounded memory: the index never loads the whole tree.
        if let Some(peak) = peak_memory_bytes() {
            println!("peak memory end: {:.1} MiB", gib(peak) * 1024.0);
        }
        drop(index);
        Ok(())
    })();
    let cleanup = fs::remove_dir_all(&root);
    result.and(cleanup)
}
