//! Reproducible SQLite microbenchmarks using only a private temporary directory.
//! Run with cargo run --release --locked -p veliqo-persistence --example bench_sql.
use rusqlite::{Connection, TransactionBehavior, params};
use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};
use veliqo_persistence::{ChunkIndex, IndexConfig, sql::index::QueryId};

const SEED: &str = include_str!("../sql/bench/seed_files.sql");
const WRITE_SCHEMA: &str = include_str!("../sql/bench/writes_schema.sql");
const WRITE: &str = include_str!("../sql/bench/write.sql");
const WAL: &str = include_str!("../sql/bench/wal.sql");

mod support;
use support::Scratch;

fn median(mut measurements: Vec<Duration>) -> Duration {
    measurements.sort_unstable();
    measurements[measurements.len() / 2]
}

fn measure(mut operation: impl FnMut() -> rusqlite::Result<()>) -> rusqlite::Result<Duration> {
    operation()?;
    let mut samples = Vec::with_capacity(7);
    for _ in 0..7 {
        let start = Instant::now();
        operation()?;
        samples.push(start.elapsed());
    }
    Ok(median(samples))
}

fn writes(path: &Path, count: i64, batch: i64) -> rusqlite::Result<Duration> {
    let mut db = Connection::open(path)?;
    db.execute_batch(WAL)?;
    db.execute_batch(WRITE_SCHEMA)?;
    let start = Instant::now();
    for first in (0..count).step_by(batch as usize) {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut insert = tx.prepare_cached(WRITE)?;
            for id in first..count.min(first + batch) {
                insert.execute(params![id, b"payload".as_slice()])?;
            }
        }
        tx.commit()?;
    }
    Ok(start.elapsed())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rows = std::env::args()
        .nth(1)
        .map(|s| s.parse::<i64>())
        .transpose()?
        .unwrap_or(200_000);
    if !(10..=2_000_000).contains(&rows) {
        return Err("rows must be between 10 and 2000000".into());
    }
    let scratch = Scratch::new()?;
    let path = scratch.0.join("index.sqlite");
    let config = IndexConfig::new(path.clone());
    drop(ChunkIndex::open(&config, 1)?);
    let mut db = Connection::open(&path)?;
    {
        let tx = db.transaction()?;
        tx.execute(SEED, [rows])?;
        tx.commit()?;
    }
    let scan = measure(|| {
        black_box(db.execute(QueryId::FilesOpenConfiguredUpdate.sql(), [1])?);
        Ok(())
    })?;
    let iterations = 100_000u32;
    let state = measure(|| {
        let mut stmt = db.prepare_cached(QueryId::FilesChunkParamsState.sql())?;
        for _ in 0..iterations {
            let pair: (i64, i64) = stmt.query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            black_box(pair);
        }
        Ok(())
    })?;
    let uncached = measure(|| {
        for _ in 0..iterations {
            let mut stmt = db.prepare(QueryId::FilesChunkParamsState.sql())?;
            let pair: (i64, i64) = stmt.query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            black_box(pair);
        }
        Ok(())
    })?;
    let cached = measure(|| {
        for _ in 0..iterations {
            let mut stmt = db.prepare_cached(QueryId::FilesChunkParamsState.sql())?;
            let pair: (i64, i64) = stmt.query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            black_box(pair);
        }
        Ok(())
    })?;
    let per_lookup = state.as_secs_f64() / f64::from(iterations);
    println!("SQLite {} | rows {rows} | median of 7", rusqlite::version());
    println!(
        "legacy unchanged UPDATE: {:.3} ms",
        scan.as_secs_f64() * 1e3
    );
    println!(
        "indexed state check: {:.1} ns/op | scan/check {:.1}x",
        per_lookup * 1e9,
        scan.as_secs_f64() / per_lookup
    );
    println!(
        "prepare each: {:.1} ns/op | cached: {:.1} ns/op | held: {:.1} ns/op",
        uncached.as_secs_f64() / f64::from(iterations) * 1e9,
        cached.as_secs_f64() / f64::from(iterations) * 1e9,
        per_lookup * 1e9
    );
    drop(db);
    let individual = writes(&scratch.0.join("individual.sqlite"), 2048, 1)?;
    let batched = writes(&scratch.0.join("batched.sqlite"), 2048, 512)?;
    println!(
        "2048 WAL/FULL writes: individual {:.1} ms | batches of 512 {:.1} ms | {:.1}x",
        individual.as_secs_f64() * 1e3,
        batched.as_secs_f64() * 1e3,
        individual.as_secs_f64() / batched.as_secs_f64()
    );
    Ok(())
}
