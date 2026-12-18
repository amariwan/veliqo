use super::*;
use rusqlite::Connection;

fn temporary_directory() -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-sql-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

#[test]
fn metrics_count_only_while_enabled() {
    let metrics = QueryMetrics::new();
    let id = index::QueryId::TreeLookup;
    metrics.record(id, std::time::Duration::from_nanos(5));
    assert_eq!(metrics.snapshot()[id as usize].executions, 0);
    metrics.set_enabled(true);
    metrics.record(id, std::time::Duration::from_nanos(5));
    metrics.record(id, std::time::Duration::from_nanos(7));
    let stat = metrics.snapshot()[id as usize];
    assert_eq!(stat.executions, 2);
    assert_eq!(stat.total_nanos, 12);
    assert_eq!(stat.name, "index.tree.lookup");
    let value = metrics.timed(index::QueryId::TreeUpsert, || 41);
    assert_eq!(value, 41);
    assert_eq!(
        metrics.snapshot()[index::QueryId::TreeUpsert as usize].executions,
        1
    );
    metrics.reset();
    assert!(metrics.snapshot().iter().all(|stat| stat.executions == 0));
}

#[test]
fn registry_is_dense_and_consistent() {
    assert_eq!(REGISTRY.len(), index::QueryId::COUNT);
    for (position, entry) in REGISTRY.iter().enumerate() {
        assert_eq!(entry.id as usize, position, "{}", entry.name);
        assert!(!entry.sql.trim().is_empty(), "{}", entry.name);
        assert!(!entry.description.is_empty(), "{}", entry.name);
        assert!(entry.name.starts_with(entry.subsystem), "{}", entry.name);
    }
    assert_eq!(index::QueryId::ALL.len(), index::QueryId::COUNT);
}

/// Every registered statement must parse and resolve against the schema a
/// fresh index actually creates. Dynamic statements are validated at their
/// call sites by the property tests.
#[test]
fn every_registered_statement_prepares_against_the_migrated_schema() {
    let dir = temporary_directory();
    let path = dir.join("index.sqlite");
    {
        let index = crate::ChunkIndex::open(&crate::IndexConfig::new(path.clone()), 1).unwrap();
        index.checkpoint().unwrap();
    }
    let connection = Connection::open(&path).unwrap();
    let runtime = Connection::open_in_memory().unwrap();
    runtime.execute_batch(runtime::SCHEMA).unwrap();
    // Runtime queries are resolved against the runtime schema.
    for entry in REGISTRY {
        let db = if entry.subsystem == "runtime" {
            &runtime
        } else {
            &connection
        };
        let statement = db
            .prepare(entry.sql)
            .unwrap_or_else(|error| panic!("{} does not prepare: {error}", entry.name));
        assert_eq!(statement.parameter_count(), entry.params, "{}", entry.name);
        assert_eq!(statement.column_count() > 0, entry.rows, "{}", entry.name);
        if entry.rows {
            let (_, expected) = result_columns::RESULT_COLUMNS
                .iter()
                .find(|(id, _)| *id == entry.id)
                .expect("missing result mapping");
            assert_eq!(
                statement.column_names().collect::<Vec<_>>(),
                *expected,
                "{}",
                entry.name
            );
        }
    }
    for power in 0..=9 {
        let capacity = 1 << power;
        for mark_seen in [false, true] {
            let (sql, actual_capacity) = batch::identity_batch(capacity, mark_seen).unwrap();
            let statement = connection.prepare(sql).unwrap();
            assert_eq!(actual_capacity, capacity);
            assert_eq!(
                statement.parameter_count(),
                capacity * 2 + usize::from(mark_seen)
            );
            if !mark_seen {
                let (_, expected) = result_columns::RESULT_COLUMNS
                    .iter()
                    .find(|(id, _)| *id == index::QueryId::FilesLoadHashesBatch)
                    .unwrap();
                assert_eq!(statement.column_names().collect::<Vec<_>>(), *expected);
            }
        }
    }
    drop(connection);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The exported schema names every live table, so the generated
/// documentation cannot silently drop one.
#[test]
fn schema_export_covers_every_table() {
    let dir = temporary_directory();
    let path = dir.join("index.sqlite");
    {
        let index = crate::ChunkIndex::open(&crate::IndexConfig::new(path.clone()), 1).unwrap();
        index.checkpoint().unwrap();
    }
    let database = crate::diagnostics::Database::open_read_only(&path).unwrap();
    let exported = database.export_schema().unwrap();
    for table in database.tables().unwrap() {
        assert!(
            exported.contains(&format!("`{}`", table.name)),
            "missing {}",
            table.name
        );
    }
    assert!(exported.contains("erDiagram"));
    assert!(database.integrity().unwrap()[0] == "ok");
    drop(database);
    std::fs::remove_dir_all(dir).unwrap();
}
