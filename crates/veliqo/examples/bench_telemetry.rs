//! Reproducible, disposable telemetry benchmark. No user files are accessed.
//! Run: cargo run --release -p veliqo --example bench_telemetry --locked
use rusqlite::{Connection, TransactionBehavior, params};
use std::{hint::black_box, io, time::Instant};
use veliqo::{
    domain::{
        access::{AccessKind, AccessObservation, PredictionSummary},
        filesystem::{Capabilities, FileId},
        fingerprint::FileFingerprint,
    },
    persistence::{ChunkIndex, IndexConfig, PerformanceRun},
};

#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

fn file(id: usize) -> FileFingerprint {
    FileFingerprint {
        id: FileId {
            volume: 1,
            file: id as u128 + 1,
        },
        length: 4096,
        modified: Some((1, 0)),
        change: Some((1, 0)),
    }
}

fn event(file: FileFingerprint) -> AccessObservation {
    AccessObservation {
        file,
        at_unix_seconds: 100,
        kind: AccessKind::Read,
        bytes: 64,
    }
}

fn stats(label: &str, samples: &mut [u128], operations_per_sample: usize) -> f64 {
    let total: u128 = samples.iter().sum();
    let mean = total as f64 / (samples.len() * operations_per_sample) as f64;
    samples.sort_unstable();
    let percentile =
        |p: usize| samples[(samples.len() - 1) * p / 1000] as f64 / operations_per_sample as f64;
    println!(
        "{label}: mean {mean:.1} ns/op; p50 {:.1}, p95 {:.1}, p99 {:.1}, p99.9 {:.1} ns/op",
        percentile(500),
        percentile(950),
        percentile(990),
        percentile(999)
    );
    mean
}

fn measure(label: &str, operations: usize, samples: usize, mut f: impl FnMut(usize)) -> f64 {
    let mut timings = Vec::with_capacity(samples);
    for sample in 0..samples {
        let start = Instant::now();
        for i in 0..operations {
            f(sample * operations + i);
        }
        timings.push(start.elapsed().as_nanos());
    }
    stats(label, &mut timings, operations)
}

// Conservative reference: one indexed read and one update per event, inside
// the same transaction. Only the two changing counters are fetched.
fn reference_write(
    connection: &mut Connection,
    events: &[AccessObservation],
    advance: bool,
) -> io::Result<()> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    {
        let mut read = tx
            .prepare_cached(veliqo::persistence::sql::benchmark::ACCESS_READ)
            .map_err(io::Error::other)?;
        let update = if advance {
            "UPDATE access_profiles SET reads=?3, read_bytes=?4, last_seen=?5, last_read=?5 WHERE volume=?1 AND file=?2"
        } else {
            veliqo::persistence::sql::benchmark::ACCESS_WRITE
        };
        let mut write = tx.prepare_cached(update).map_err(io::Error::other)?;
        for event in events {
            let key = event.file.id.file.to_le_bytes();
            let (reads, bytes): (u32, i64) = read
                .query_row(
                    params![event.file.id.volume as i64, key.as_slice()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(io::Error::other)?;
            let values = params![
                event.file.id.volume as i64,
                key.as_slice(),
                reads + 1,
                bytes + event.bytes as i64,
                event.at_unix_seconds
            ];
            if advance {
                write.execute(values)
            } else {
                write.execute(params![
                    event.file.id.volume as i64,
                    key.as_slice(),
                    reads + 1,
                    bytes + event.bytes as i64
                ])
            }
            .map_err(io::Error::other)?;
        }
    }
    tx.commit().map_err(io::Error::other)
}

fn writes(dir: &std::path::Path, distinct: usize) -> io::Result<()> {
    const BATCH: usize = 1024;
    const ROUNDS: usize = 32;
    let old_path = dir.join(format!("reference-{distinct}.sqlite"));
    let new_path = dir.join(format!("batched-{distinct}.sqlite"));
    let old_index = ChunkIndex::open(&IndexConfig::new(old_path.clone()), 1)?;
    let new_index = ChunkIndex::open(&IndexConfig::new(new_path), 1)?;
    let files: Vec<_> = (0..distinct).map(file).collect();
    let seed: Vec<_> = files.iter().copied().map(event).collect();
    old_index.record_accesses(&seed)?;
    new_index.record_accesses(&seed)?;
    let events: Vec<_> = (0..BATCH).map(|i| event(files[i % distinct])).collect();
    let mut reference = Connection::open(old_path).map_err(io::Error::other)?;
    reference
        .pragma_update(None, "synchronous", "NORMAL")
        .map_err(io::Error::other)?;
    let mut old_times = Vec::with_capacity(ROUNDS);
    let mut new_times = Vec::with_capacity(ROUNDS);
    for round in 0..ROUNDS {
        // Alternate ordering to reduce systematic warm cache bias.
        let mut old = || -> io::Result<u128> {
            let start = Instant::now();
            reference_write(&mut reference, &events, false)?;
            Ok(start.elapsed().as_nanos())
        };
        let new = || -> io::Result<u128> {
            let start = Instant::now();
            if new_index.record_accesses(&events)? != BATCH {
                return Err(io::Error::other("rejected benchmark events"));
            }
            Ok(start.elapsed().as_nanos())
        };
        if round % 2 == 0 {
            old_times.push(old()?);
            new_times.push(new()?);
        } else {
            new_times.push(new()?);
            old_times.push(old()?);
        }
    }
    for batch in files.chunks(BATCH) {
        if old_index.load_access_profiles(batch)? != new_index.load_access_profiles(batch)? {
            return Err(io::Error::other("write results differ"));
        }
    }
    println!("\nWrites: {distinct} distinct files, {BATCH} events per transaction");
    let old = stats("reference", &mut old_times, BATCH);
    let new = stats("coalesced", &mut new_times, BATCH);
    println!(
        "speedup {:.2}x; cache {:?}",
        old / new,
        new_index.access_cache_stats(),
    );
    Ok(())
}

fn unique_writes(dir: &std::path::Path, advance: bool) -> io::Result<()> {
    const BATCH: usize = 1024;
    const ROUNDS: usize = 32;
    let old_path = dir.join(format!("unique-reference-{advance}.sqlite"));
    let old_index = ChunkIndex::open(&IndexConfig::new(old_path.clone()), 1)?;
    let new_index = ChunkIndex::open(
        &IndexConfig::new(dir.join(format!("unique-batched-{advance}.sqlite"))),
        1,
    )?;
    for round in 0..ROUNDS {
        let seed: Vec<_> = (0..BATCH).map(|i| event(file(round * BATCH + i))).collect();
        old_index.record_accesses(&seed)?;
        new_index.record_accesses(&seed)?;
    }
    let mut reference = Connection::open(old_path).map_err(io::Error::other)?;
    reference
        .pragma_update(None, "synchronous", "NORMAL")
        .map_err(io::Error::other)?;
    let mut old_times = Vec::with_capacity(ROUNDS);
    let mut new_times = Vec::with_capacity(ROUNDS);
    for round in 0..ROUNDS {
        let events: Vec<_> = (0..BATCH)
            .map(|i| AccessObservation {
                at_unix_seconds: if advance { 101 } else { 100 },
                ..event(file(round * BATCH + i))
            })
            .collect();
        let mut old = || -> io::Result<u128> {
            let start = Instant::now();
            reference_write(&mut reference, &events, advance)?;
            Ok(start.elapsed().as_nanos())
        };
        let new = || -> io::Result<u128> {
            let start = Instant::now();
            if new_index.record_accesses(&events)? != BATCH {
                return Err(io::Error::other("rejected unique events"));
            }
            Ok(start.elapsed().as_nanos())
        };
        if round % 2 == 0 {
            old_times.push(old()?);
            new_times.push(new()?);
        } else {
            new_times.push(new()?);
            old_times.push(old()?);
        }
    }
    for round in 0..ROUNDS {
        let files: Vec<_> = (0..BATCH).map(|i| file(round * BATCH + i)).collect();
        if old_index.load_access_profiles(&files)? != new_index.load_access_profiles(&files)? {
            return Err(io::Error::other("unique write results differ"));
        }
    }
    println!(
        "\nWrites: {ROUNDS} disjoint batches of {BATCH} files, {}",
        if advance {
            "advancing timestamps"
        } else {
            "same timestamps"
        }
    );
    let old = stats("reference", &mut old_times, BATCH);
    let new = stats("validated", &mut new_times, BATCH);
    println!(
        "speedup {:.2}x; cache {:?}",
        old / new,
        new_index.access_cache_stats()
    );
    Ok(())
}

fn main() -> io::Result<()> {
    let sandbox = sandbox::Sandbox::new()?;
    let run = PerformanceRun {
        observed_unix_seconds: 100,
        capabilities: Capabilities::read_only("APFS"),
        architecture: std::env::consts::ARCH.into(),
        predictions: PredictionSummary {
            hot: 30,
            warm: 200,
            unknown: 10,
            ..Default::default()
        },
        logical_bytes: 4096,
        elapsed_ms: 10,
        estimated_freed_bytes: 1024,
        cloned_files: 1,
        range_shared_files: 0,
        compressed_files: 1,
        compressed_before_bytes: 4096,
        compressed_after_bytes: 2048,
        incompressible_files: 0,
        deoptimized_files: 0,
    };
    let binary = run.to_binary()?;
    let json = serde_json::to_vec(&run).map_err(io::Error::other)?;
    assert_eq!(PerformanceRun::from_binary(&binary)?, run);
    println!(
        "Payload bytes: binary {}, JSON {}",
        binary.len(),
        json.len()
    );
    measure("binary encode", 256, 512, |_| {
        black_box(black_box(&run).to_binary().unwrap());
    });
    measure("JSON encode", 256, 512, |_| {
        black_box(serde_json::to_vec(black_box(&run)).unwrap());
    });
    measure("binary decode", 256, 512, |_| {
        black_box(PerformanceRun::from_binary(black_box(&binary)).unwrap());
    });
    measure("JSON decode", 256, 512, |_| {
        black_box(serde_json::from_slice::<PerformanceRun>(black_box(&json)).unwrap());
    });

    const FILES: usize = 8192;
    let index = ChunkIndex::open(&IndexConfig::new(sandbox.path().join("lookup.sqlite")), 1)?;
    let files: Vec<_> = (0..FILES).map(file).collect();
    for batch in files.chunks(1024) {
        index.record_accesses(&batch.iter().copied().map(event).collect::<Vec<_>>())?;
    }
    let start = Instant::now();
    let snapshot = index.access_snapshot(&files)?;
    println!("Snapshot build, {FILES} files: {:?}", start.elapsed());
    // Multiplication by an odd number permutes the power-of-two key space.
    let hot = measure("snapshot hit", 128, 1024, |i| {
        black_box(snapshot.get(black_box(&files[(i * 4051) & (FILES - 1)])));
    });
    measure("snapshot fingerprint miss", 128, 1024, |i| {
        let mut key = files[(i * 4051) & (FILES - 1)];
        key.length += 1;
        black_box(snapshot.get(black_box(&key)));
    });
    let sql = measure("SQLite point lookup", 64, 128, |i| {
        let key = &files[(i * 4051) & (FILES - 1)];
        black_box(
            index
                .load_access_profiles(std::slice::from_ref(black_box(key)))
                .unwrap(),
        );
    });
    measure("SQLite tiled lookup (1024 files)", 1, 32, |i| {
        let start = (i * 1024) % FILES;
        black_box(
            index
                .load_access_profiles(black_box(&files[start..start + 1024]))
                .unwrap(),
        );
    });
    println!(
        "point lookup / hot snapshot: {:.2}x (snapshot construction excluded)",
        sql / hot
    );
    writes(sandbox.path(), 8)?;
    writes(sandbox.path(), 1024)?;
    unique_writes(sandbox.path(), false)?;
    unique_writes(sandbox.path(), true)?;
    Ok(())
}
