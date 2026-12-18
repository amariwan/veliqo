//! Streaming, disposable access-profile scalability benchmark.
//! Usage: bench_adaptive [files] [bypass|tinylfu|s3fifo|all] [workers] [workload] [separate|shared]
use rusqlite::{Connection, TransactionBehavior, params};
use std::{io, path::Path, process::Command, sync::Barrier, time::Instant};
use veliqo_domain::{
    access::{AccessKind, AccessObservation},
    filesystem::FileId,
    fingerprint::FileFingerprint,
};
use veliqo_persistence::{AccessCachePolicy, AccessCacheStats, ChunkIndex, IndexConfig};

#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

const BATCH: usize = 1024;
const MAX_FILES: u64 = 1_000_000_000;

fn file(n: u64) -> FileFingerprint {
    FileFingerprint {
        id: FileId {
            volume: 1,
            file: u128::from(n) + 1,
        },
        length: 4096,
        modified: Some((1, 0)),
        change: Some((1, 0)),
    }
}

fn event(n: u64) -> AccessObservation {
    AccessObservation {
        file: file(n),
        at_unix_seconds: 100,
        kind: AccessKind::Read,
        bytes: 64,
    }
}

// Cycle walking a permutation of the next power of two preserves uniqueness.
fn permute(mut n: u64, count: u64) -> u64 {
    let mask = count.next_power_of_two() - 1;
    loop {
        n ^= n >> 16;
        n = n.wrapping_mul(0x9e37_79b9_7f4a_7c15) & mask;
        n ^= n >> 13;
        n = n.wrapping_mul(0xbf58_476d_1ce4_e5b9) & mask;
        n ^= n >> 15;
        if n < count {
            return n;
        }
    }
}

fn available_space(path: &Path) -> io::Result<u64> {
    let output = Command::new("df").args(["-Pk"]).arg(path).output()?;
    if !output.status.success() {
        return Err(io::Error::other("df failed"));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let available = text
        .lines()
        .last()
        .and_then(|line| line.split_whitespace().nth(3))
        .and_then(|n| n.parse::<u64>().ok())
        .ok_or_else(|| io::Error::other("cannot determine available disk space"))?
        .saturating_mul(1024);
    Ok(available)
}

fn check_space(path: &Path, files: u64) -> io::Result<u64> {
    // Conservative allowance includes WAL and temporary space.
    let available = available_space(path)?;
    // Allow substantially more than the measured 74 bytes per row for
    // fragmentation and WAL, and reserve 20% of free space for other work.
    let required = files.saturating_mul(160).saturating_add(1 << 30);
    if available.saturating_sub(available / 5) < required {
        return Err(io::Error::other(format!(
            "insufficient space: {available} available, {required} required"
        )));
    }
    Ok((available / 5).max(1 << 30))
}

fn seed(config: &IndexConfig, count: u64, reserve: u64) -> io::Result<()> {
    // Create the real schema through the API, then populate an equivalent
    // fixture directly so that seeding does not dominate large runs.
    drop(ChunkIndex::open(config, 1)?);
    let mut db = Connection::open(&config.path).map_err(io::Error::other)?;
    db.pragma_update(None, "synchronous", "NORMAL")
        .map_err(io::Error::other)?;
    const INSERT: &str = "INSERT INTO access_profiles
        (volume,file,length,mtime_s,mtime_ns,ctime_s,ctime_ns,first_seen,last_seen,
         last_read,last_write,reads,writes,sequential_reads,random_reads,read_bytes,write_bytes)
        VALUES (1,?1,4096,1,0,1,0,100,100,100,NULL,1,0,0,0,64,0)";
    // Reverse the significant bytes to insert BLOB keys in SQLite order.
    let bytes = (64 - count.leading_zeros()).div_ceil(8);
    let limit = 1_u64 << (bytes * 8);
    for first in (0..limit).step_by(65_536) {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        {
            let mut statement = tx.prepare_cached(INSERT).map_err(io::Error::other)?;
            for ordinal in first..limit.min(first + 65_536) {
                let id = ordinal.swap_bytes() >> (64 - bytes * 8);
                if id == 0 || id > count {
                    continue;
                }
                let key = u128::from(id).to_le_bytes();
                statement
                    .execute(params![key.as_slice()])
                    .map_err(io::Error::other)?;
            }
        }
        tx.commit().map_err(io::Error::other)?;
        let report_interval = if count >= 100_000_000 {
            1 << 28
        } else {
            1 << 24
        };
        if count >= 10_000_000 && first % report_interval == 0 {
            if available_space(&config.path)? < reserve {
                return Err(io::Error::other("disk reserve reached while seeding"));
            }
            eprintln!("fixture key space: {first}/{limit}");
        }
    }
    Ok(())
}

#[cfg(unix)]
fn peak_rss_bytes() -> io::Result<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the supplied rusage on success.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call above initialized usage.
    let rss = unsafe { usage.assume_init() }.ru_maxrss.max(0) as u64;
    Ok(if cfg!(target_os = "macos") {
        rss
    } else {
        rss.saturating_mul(1024)
    })
}

#[cfg(not(unix))]
fn peak_rss_bytes() -> io::Result<u64> {
    Err(io::Error::other("RSS measurement requires Unix"))
}

fn run(indexes: &[&ChunkIndex], count: u64, workload: &str) -> io::Result<()> {
    let barrier = Barrier::new(indexes.len());
    let operations = if workload == "probe" {
        count.min(1_000_000)
    } else {
        count
    };
    std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for (worker, index) in indexes.iter().enumerate() {
            let barrier = &barrier;
            let start = operations * worker as u64 / indexes.len() as u64;
            let end = operations * (worker + 1) as u64 / indexes.len() as u64;
            threads.push(scope.spawn(move || -> io::Result<()> {
                barrier.wait();
                for first in (start..end).step_by(BATCH) {
                    let last = end.min(first + BATCH as u64);
                    // Reserve one worker in four for hot profile updates while
                    // the others read a mixture of hot and random identities.
                    let update_worker = workload == "read-update" && worker % 4 == 0;
                    if update_worker
                        || matches!(workload, "write-unique" | "write-advance" | "write-new")
                    {
                        let events: Vec<_> = (first..last)
                            .map(|id| {
                                let mut observation =
                                    event(if update_worker { id % 128 } else { id });
                                if workload == "write-advance" || update_worker {
                                    observation.at_unix_seconds += 1;
                                }
                                observation
                            })
                            .collect();
                        if index.record_accesses(&events)? != events.len() {
                            return Err(io::Error::other("rejected benchmark write"));
                        }
                    } else {
                        let files: Vec<_> = (first..last)
                            .map(|i| {
                                let id = match workload {
                                    "scan" => i,
                                    "random" | "probe" => permute(i, count),
                                    "mixed" if i % 2 == 0 => permute(i, count),
                                    "mixed" => i % 128,
                                    "read-update" if i % 2 == 0 => permute(i, count),
                                    "read-update" => i % 128,
                                    "scan-hot" if i % 4 == 0 => i,
                                    "scan-hot" => i % 128,
                                    _ => unreachable!(),
                                };
                                file(id)
                            })
                            .collect();
                        let profiles = index.load_access_profiles(&files)?;
                        if profiles.iter().any(Option::is_none) {
                            return Err(io::Error::other("missing benchmark profile"));
                        }
                        std::hint::black_box(profiles);
                    }
                }
                Ok(())
            }));
        }
        for thread in threads {
            thread
                .join()
                .map_err(|_| io::Error::other("benchmark worker panicked"))??;
        }
        Ok(())
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let count = args
        .first()
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(1_000_000_u64);
    let policy = args.get(1).map(String::as_str).unwrap_or("all");
    let workers = args
        .get(2)
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(1_usize);
    let workload = args.get(3).map(String::as_str).unwrap_or("all");
    let mode = args.get(4).map(String::as_str).unwrap_or("separate");
    if args.len() > 5 || !(128..=MAX_FILES).contains(&count) || !(1..=16).contains(&workers) {
        return Err("expected 128..=1000000000 files and 1..=16 workers".into());
    }
    if !matches!(mode, "separate" | "shared") {
        return Err("unknown connection mode".into());
    }
    if workload == "read-update" && workers < 4 {
        return Err("read-update requires at least four workers".into());
    }
    if policy == "all" && matches!(workload, "write-advance" | "write-new" | "read-update") {
        return Err("write-advance, write-new and read-update require one policy per run".into());
    }
    let policies: Vec<_> = match policy {
        "bypass" => vec![AccessCachePolicy::Bypass],
        "tinylfu" => vec![AccessCachePolicy::TinyLfu],
        "s3fifo" => vec![AccessCachePolicy::S3Fifo],
        "all" => vec![
            AccessCachePolicy::Bypass,
            AccessCachePolicy::TinyLfu,
            AccessCachePolicy::S3Fifo,
        ],
        _ => return Err("unknown cache policy".into()),
    };
    let workloads = match workload {
        "all" => vec!["scan", "random", "mixed", "scan-hot", "write-unique"],
        "scan" | "random" | "mixed" | "scan-hot" | "write-unique" | "write-advance"
        | "write-new" | "read-update" | "probe" => vec![workload],
        _ => return Err("unknown workload".into()),
    };
    let sandbox = sandbox::Sandbox::new()?;
    let reserve = check_space(sandbox.path(), count)?;
    let mut config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    config.max_bytes = None;
    config.max_entries = None;
    config.access_cache_policy = AccessCachePolicy::Bypass;
    let start = Instant::now();
    if workload == "write-new" {
        drop(ChunkIndex::open(&config, 1)?);
    } else {
        seed(&config, count, reserve)?;
    }
    println!(
        "fixture for {count} identities: {:.2}s, database {} bytes, peak RSS {} bytes",
        start.elapsed().as_secs_f64(),
        std::fs::metadata(&config.path)?.len(),
        peak_rss_bytes()?
    );
    for policy in policies {
        config.access_cache_policy = policy;
        for workload in &workloads {
            let indexes: Vec<_> = (0..if mode == "shared" { 1 } else { workers })
                .map(|_| ChunkIndex::open(&config, 1))
                .collect::<io::Result<_>>()?;
            let workers_indexes: Vec<_> = (0..workers)
                .map(|i| &indexes[if mode == "shared" { 0 } else { i }])
                .collect();
            let start = Instant::now();
            run(&workers_indexes, count, workload)?;
            let stats = indexes.iter().map(ChunkIndex::access_cache_stats).fold(
                AccessCacheStats::default(),
                |mut a, b| {
                    a.bypassed += b.bypassed;
                    a.hits += b.hits;
                    a.misses += b.misses;
                    a.admissions += b.admissions;
                    a.evictions += b.evictions;
                    a.invalidations += b.invalidations;
                    a.entries += b.entries;
                    a
                },
            );
            let elapsed = start.elapsed().as_secs_f64();
            let operations = if *workload == "probe" {
                count.min(1_000_000)
            } else {
                count
            };
            println!(
                "{policy:?} {workload} workers={workers} mode={mode}: {elapsed:.3}s, {:.0} ops/s, peak RSS {} bytes, {stats:?}",
                operations as f64 / elapsed,
                peak_rss_bytes()?
            );
        }
    }
    Ok(())
}
