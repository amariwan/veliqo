use super::super::access::sandbox;
use super::*;
use crate::index::IndexConfig;
use proptest::prelude::*;
use veliqo_domain::filesystem::Capabilities;

fn run() -> PerformanceRun {
    PerformanceRun {
        observed_unix_seconds: 10,
        capabilities: Capabilities::read_only("test"),
        architecture: "test".into(),
        predictions: PredictionSummary {
            hot: 2,
            confidence_sum: 120,
            ..Default::default()
        },
        logical_bytes: 4096,
        elapsed_ms: 10,
        estimated_freed_bytes: 1024,
        cloned_files: 0,
        range_shared_files: 0,
        compressed_files: 1,
        compressed_before_bytes: 4096,
        compressed_after_bytes: 3072,
        incompressible_files: 0,
        deoptimized_files: 0,
    }
}

proptest! {
    #[test]
    fn binary_round_trip(numbers in prop::array::uniform6(any::<u64>()),
        name in "[a-zA-Z0-9_]{0,128}") {
        let mut sample = run();
        sample.capabilities.filesystem = name.clone();
        sample.architecture = name;
        sample.logical_bytes = numbers[0];
        sample.elapsed_ms = numbers[1];
        sample.estimated_freed_bytes = numbers[2];
        sample.predictions.hot = numbers[3];
        sample.predictions.confidence_sum = numbers[4];
        sample.deoptimized_files = numbers[5];
        let encoded = sample.to_binary().unwrap();
        prop_assert!(encoded.len() <= codec::MAX_BYTES);
        prop_assert_eq!(PerformanceRun::from_binary(&encoded).unwrap(), sample);
    }
}

#[test]
fn corrupted_and_oversized_payloads_are_rejected() {
    let encoded = run().to_binary().unwrap();
    for offset in 0..encoded.len() {
        let mut damaged = encoded.clone();
        damaged[offset] ^= 0x80;
        assert!(PerformanceRun::from_binary(&damaged).is_err());
        assert!(PerformanceRun::from_binary(&encoded[..offset]).is_err());
    }
    assert!(PerformanceRun::from_binary(&vec![0; codec::MAX_BYTES + 1]).is_err());
    let mut oversized = run();
    oversized.architecture = "x".repeat(129);
    assert!(oversized.to_binary().is_err());
    let mut bad_enum = encoded;
    bad_enum[1] = 255;
    let end = bad_enum.len() - 16;
    let digest = blake3::hash(&bad_enum[..end]);
    bad_enum[end..].copy_from_slice(&digest.as_bytes()[..16]);
    assert!(PerformanceRun::from_binary(&bad_enum).is_err());
}

#[test]
fn migrates_legacy_runs_without_loading_oversized_payloads() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    {
        let index = ChunkIndex::open(&config, 1).unwrap();
        index.observe_volume(7, "first", sandbox.path()).unwrap();
    }
    let connection = rusqlite::Connection::open(&config.path).unwrap();
    super::super::remove_retention_schema(&connection).unwrap();
    connection
        .execute_batch("DROP TABLE performance_runs;")
        .unwrap();
    connection.execute_batch(LEGACY_TABLES).unwrap();
    let root = path_bytes(&std::fs::canonicalize(sandbox.path()).unwrap());
    let json = serde_json::to_string(&run()).unwrap();
    connection
        .execute(
            "INSERT INTO performance_runs(volume,root,observed,payload) VALUES(7,?1,10,?2)",
            params![root, json],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO performance_runs(volume,root,observed,payload) VALUES(7,?1,10,?2)",
            params![root, "x".repeat(16385)],
        )
        .unwrap();
    connection.execute_batch("PRAGMA user_version=6;").unwrap();
    drop(connection);
    let index = ChunkIndex::open(&config, 1).unwrap();
    assert_eq!(
        index
            .latest_performance(7, "first", sandbox.path())
            .unwrap(),
        Some(run())
    );
    index
        .record_performance(7, "first", sandbox.path(), &run())
        .unwrap();
    let formats: Vec<i64> = {
        let connection = index.lock();
        let mut statement = connection
            .prepare("SELECT format FROM performance_runs ORDER BY id")
            .unwrap();
        statement
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(formats, [0, 1]);
}

#[test]
fn performance_snapshots_invalidate_and_corruption_is_detected() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    let other = ChunkIndex::open(&config, 1).unwrap();
    index.observe_volume(7, "first", sandbox.path()).unwrap();
    index
        .record_performance(7, "first", sandbox.path(), &run())
        .unwrap();
    let root = std::fs::canonicalize(sandbox.path()).unwrap();
    let snapshot = index.performance_snapshot().unwrap().unwrap();
    assert!(snapshot.is_current(&index).unwrap());
    assert!(!snapshot.is_current(&other).unwrap());
    assert_eq!(snapshot.candidates(&root)[0].run, run());
    other
        .record_performance(7, "first", sandbox.path(), &run())
        .unwrap();
    assert!(!snapshot.is_current(&index).unwrap());
    index
        .lock()
        .execute("UPDATE performance_runs SET elapsed_ms=123", [])
        .unwrap();
    assert!(index.latest_performance(7, "first", &root).is_err());
    assert!(index.performance_snapshot().is_err());
}

#[test]
fn global_retention_is_bounded_after_amortized_pruning() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    index.observe_volume(7, "first", sandbox.path()).unwrap();
    let payload = run().to_binary().unwrap();
    {
        let mut connection = index.lock();
        let tx = connection.transaction().unwrap();
        {
            let mut insert = tx.prepare(
                    "INSERT INTO performance_runs(volume,root,observed,format,elapsed_ms,freed_bytes,payload)
                     VALUES(7,?1,10,1,10,1024,?2)"
                ).unwrap();
            for n in 0_u32..16383 {
                insert
                    .execute(params![n.to_le_bytes().as_slice(), payload])
                    .unwrap();
            }
        }
        tx.commit().unwrap();
    }
    for n in 0..65 {
        let root = sandbox.path().join(format!("root-{n}"));
        std::fs::create_dir(&root).unwrap();
        index.record_performance(7, "first", &root, &run()).unwrap();
    }
    let count: i64 = index
        .lock()
        .query_row("SELECT count(*) FROM performance_runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 16384);
    assert!(index.performance_snapshot().unwrap().is_none());
}

#[test]
fn scoped_results_are_bounded_and_invalidated_on_volume_reuse() {
    let sandbox = sandbox::Sandbox::new().unwrap();
    let config = IndexConfig::new(sandbox.path().join("index.sqlite"));
    let index = ChunkIndex::open(&config, 1).unwrap();
    index.observe_volume(7, "first", sandbox.path()).unwrap();
    for i in 0..20 {
        let mut sample = run();
        sample.elapsed_ms = i;
        index
            .record_performance(7, "first", sandbox.path(), &sample)
            .unwrap();
    }
    let latest = index
        .latest_performance(7, "first", sandbox.path())
        .unwrap()
        .unwrap();
    assert_eq!(latest.elapsed_ms, 19);
    assert_eq!(latest.predictions.hot, 2);
    let count: u64 = index
        .lock()
        .query_row("SELECT count(*) FROM performance_runs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 16);
    index.observe_volume(7, "second", sandbox.path()).unwrap();
    assert!(
        index
            .latest_performance(7, "second", sandbox.path())
            .unwrap()
            .is_none()
    );
    assert!(
        index
            .record_performance(7, "first", sandbox.path(), &run())
            .is_err()
    );
}
