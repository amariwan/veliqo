//! Reproducible performance harness with resource metrics.
//!
//! Run with `cargo run --release -p veliqo-core --example bench_metrics`.
//! Everything is configurable through environment variables:
//!
//! - `VELIQO_BENCH_BYTES`: total payload for the planning scenario (default 64 MiB;
//!   the harness is designed for 1 MiB through 10 GiB)
//! - `VELIQO_BENCH_FILES`: number of files in the planning scenario (default 16)
//! - `VELIQO_BENCH_TREE_ENTRIES`: synthetic entries for the scan scenario
//!   (default 10_000; up to 1_000_000)
//! - `VELIQO_BENCH_WORKERS`: hashing workers (default: adaptive)
//!
//! Metrics: wall time, throughput, CPU time, peak RSS and filesystem I/O. The
//! dataset is generated deterministically, so runs are comparable.

use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
use veliqo_core::portable::{Scan, adaptive_workers, plan_bounded, plan_full_hash_bounded, scan};
use veliqo_domain::ResourceSnapshot;
use veliqo_domain::filesystem::{Capabilities, FileStamp, FilesystemBackend, Support};

#[path = "../test_support/sandbox.rs"]
mod sandbox;
use sandbox::Sandbox;

fn bytes_from_env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

fn workers_from_env(candidates: usize) -> usize {
    let requested = std::env::var("VELIQO_BENCH_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok());
    let snapshot = ResourceSnapshot {
        parallelism: std::thread::available_parallelism().ok().map(|n| n.get()),
        ..Default::default()
    };
    adaptive_workers(requested, &snapshot, candidates)
}

#[derive(Debug, Default)]
struct Metrics {
    wall: Duration,
    cpu_time: Option<Duration>,
    process_peak_rss_bytes: Option<u64>,
    read_operations: Option<u64>,
    write_operations: Option<u64>,
}

#[derive(Debug, Default)]
struct Snapshot {
    cpu_time: Option<Duration>,
    process_peak_rss_bytes: Option<u64>,
    read_operations: Option<u64>,
    write_operations: Option<u64>,
}

impl Metrics {
    fn throughput(&self, bytes: u64) -> f64 {
        let secs = self.wall.as_secs_f64();
        if secs <= 0.0 {
            0.0
        } else {
            bytes as f64 / secs
        }
    }

    fn cpu_utilization(&self) -> Option<f64> {
        let wall = self.wall.as_secs_f64();
        self.cpu_time
            .filter(|_| wall > 0.0)
            .map(|cpu| cpu.as_secs_f64() / wall * 100.0)
    }

    fn print(&self, label: &str, bytes: u64) {
        let cpu = self.cpu_utilization().map(|value| format!("{value:.0}%"));
        let peak = self
            .process_peak_rss_bytes
            .map(|bytes| format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0)));
        println!(
            "{label}: wall={:.3}s throughput={:.1} MiB/s cpu={cpu:?} process_peak_rss={peak:?} block_ops={:?}/{:?}",
            self.wall.as_secs_f64(),
            self.throughput(bytes) / (1024.0 * 1024.0),
            self.read_operations,
            self.write_operations,
        );
    }
}

#[cfg(unix)]
fn timeval(value: libc::timeval) -> io::Result<Duration> {
    let seconds = u64::try_from(value.tv_sec).map_err(io::Error::other)?;
    let micros = u64::try_from(value.tv_usec).map_err(io::Error::other)?;
    if micros >= 1_000_000 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid timeval",
        ));
    }
    Ok(Duration::from_secs(seconds) + Duration::from_micros(micros))
}

#[cfg(unix)]
fn snapshot() -> io::Result<Snapshot> {
    // SAFETY: rusage is a plain C struct of integers; all-zero is a valid
    // initial value and getrusage overwrites it on success.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: usage points to a live, properly aligned rusage, and
    // RUSAGE_SELF is a valid argument.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let peak = u64::try_from(usage.ru_maxrss).map_err(io::Error::other)?;
    #[cfg(not(target_os = "macos"))]
    let peak = peak.saturating_mul(1024);
    Ok(Snapshot {
        cpu_time: Some(timeval(usage.ru_utime)? + timeval(usage.ru_stime)?),
        process_peak_rss_bytes: Some(peak),
        read_operations: Some(u64::try_from(usage.ru_inblock).map_err(io::Error::other)?),
        write_operations: Some(u64::try_from(usage.ru_oublock).map_err(io::Error::other)?),
    })
}

#[cfg(not(unix))]
fn snapshot() -> io::Result<Snapshot> {
    Ok(Snapshot::default())
}

fn metrics_between(wall: Duration, before: &Snapshot, after: &Snapshot) -> Metrics {
    Metrics {
        wall,
        cpu_time: after
            .cpu_time
            .zip(before.cpu_time)
            .and_then(|(a, b)| a.checked_sub(b)),
        process_peak_rss_bytes: after.process_peak_rss_bytes,
        read_operations: after
            .read_operations
            .zip(before.read_operations)
            .and_then(|(a, b)| a.checked_sub(b)),
        write_operations: after
            .write_operations
            .zip(before.write_operations)
            .and_then(|(a, b)| a.checked_sub(b)),
    }
}

fn measure<T>(work: impl FnOnce() -> T) -> io::Result<(T, Metrics)> {
    let before = snapshot()?;
    let start = Instant::now();
    let value = work();
    let wall = start.elapsed();
    let after = snapshot()?;
    Ok((value, metrics_between(wall, &before, &after)))
}

/// Deterministic xorshift payload.
fn payload(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 0xff) as u8
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
struct BenchBackend;

impl FilesystemBackend for BenchBackend {
    fn capabilities(&self, _: &Path) -> io::Result<Capabilities> {
        Ok(Capabilities {
            filesystem: "bench".into(),
            deduplication: Support::Unsupported,
            compression: Support::Unsupported,
        })
    }

    fn stamp(&self, metadata: &fs::Metadata) -> FileStamp {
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

fn planning_scenario(total_bytes: u64, files: u64) -> (Sandbox, Scan) {
    let dir = Sandbox::new().expect("create planning benchmark directory");
    let per_file = (total_bytes / files.max(1)).max(1) as usize;
    // Two contents so half the files form duplicate groups.
    let a = payload(0x5eed, per_file);
    let b = payload(0xc0ffee, per_file);
    let mut entries = Vec::with_capacity(files as usize);
    for index in 0..files {
        let path = dir.path().join(format!("file-{index}.bin"));
        fs::write(&path, if index % 2 == 0 { &a } else { &b }).unwrap();
        entries.push(veliqo_core::portable::FileEntry {
            stamp: BenchBackend.stamp(&fs::symlink_metadata(&path).unwrap()),
            path,
        });
    }
    (
        dir,
        Scan {
            files: entries,
            ..Default::default()
        },
    )
}

fn mixed_scenario() -> io::Result<(Sandbox, Scan)> {
    let dir = Sandbox::new()?;
    let mut files = Vec::new();
    for index in 0..32_u64 {
        // Four duplicate pairs; remaining files have distinct content.
        let seed = if index < 8 { index % 4 } else { index } * 2 + 1;
        let path = dir.path().join(format!("mixed-{index}.bin"));
        fs::write(&path, payload(seed, 1024 * 1024))?;
        files.push(veliqo_core::portable::FileEntry {
            stamp: BenchBackend.stamp(&fs::symlink_metadata(&path)?),
            path,
        });
    }
    Ok((
        dir,
        Scan {
            files,
            ..Default::default()
        },
    ))
}

fn compare_candidate_filter() -> io::Result<()> {
    let (_dir, scan) = mixed_scenario()?;
    let workers = workers_from_env(scan.files.len());
    let bytes = 32 * 1024 * 1024;
    // Alternate order to reduce systematic warm-cache bias. Cache state is not controlled.
    for round in 0..4 {
        let full = || measure(|| plan_full_hash_bounded(&scan, &BenchBackend, &|| false, workers));
        let filtered = || measure(|| plan_bounded(&scan, &BenchBackend, &|| false, workers));
        let ((baseline, full_metrics), (candidate, filtered_metrics)) = if round % 2 == 0 {
            (full()?, filtered()?)
        } else {
            let filtered_result = filtered()?;
            (full()?, filtered_result)
        };
        if baseline.groups != candidate.groups || baseline.hash_errors != candidate.hash_errors {
            return Err(io::Error::other(
                "candidate filter differs from full hashing",
            ));
        }
        full_metrics.print(&format!("mixed full round {round}"), bytes);
        filtered_metrics.print(&format!("mixed filtered round {round}"), bytes);
    }
    Ok(())
}

fn tree_scenario(entries: u64) -> Sandbox {
    let root = Sandbox::new().expect("create tree benchmark directory");
    // 100 files per directory keeps directory sizes realistic.
    let mut dir = root.path().to_path_buf();
    for index in 0..entries {
        if index % 100 == 0 {
            dir = root.path().join(format!("dir-{}", index / 100));
            fs::create_dir(&dir).unwrap();
        }
        let path = dir.join(format!("file-{index}"));
        let file = fs::File::create(&path).unwrap();
        file.set_len(64 * 1024).unwrap();
    }
    root
}

fn main() -> io::Result<()> {
    if std::env::args().any(|arg| arg == "--compare-filter") {
        return compare_candidate_filter();
    }
    let total_bytes = bytes_from_env("VELIQO_BENCH_BYTES", 64 * 1024 * 1024);
    let files = bytes_from_env("VELIQO_BENCH_FILES", 16);
    let tree_entries = bytes_from_env("VELIQO_BENCH_TREE_ENTRIES", 10_000);

    println!(
        "dataset: bytes={total_bytes} files={files} tree_entries={tree_entries} workers={}",
        workers_from_env(files as usize)
    );

    let (_dir, planning_scan) = planning_scenario(total_bytes, files);
    let workers = workers_from_env(planning_scan.files.len());
    let (plan, metrics) =
        measure(|| plan_bounded(&planning_scan, &BenchBackend, &|| false, workers))?;
    metrics.print("planning", total_bytes);
    println!(
        "  groups={} hashed_files={} workers={workers}",
        plan.groups.len(),
        planning_scan.files.len()
    );
    let root = tree_scenario(tree_entries);
    let (result, metrics) = measure(|| {
        scan(&[root.path().to_path_buf()], &[], 1, &BenchBackend, &|| {
            false
        })
    })?;
    metrics.print("scan", result.logical_bytes);
    println!(
        "  entries={} files={} dirs={} rate={:.0} entries/s",
        tree_entries,
        result.regular_files,
        result.directories,
        tree_entries as f64 / metrics.wall.as_secs_f64().max(f64::EPSILON)
    );
    Ok(())
}

#[cfg(test)]
#[path = "bench_metrics_tests.rs"]
mod tests;
