use super::*;

#[test]
fn schema_inspection_bounds_metadata_and_handles_unicode() {
    assert_eq!(
        referenced_tables("CREATE TABLE ı (id INTEGER REFERENCES parent(id))"),
        ["parent"]
    );
    let connection = Connection::open_in_memory().unwrap();
    let oversized = format!(
        "CREATE TABLE oversized (value TEXT DEFAULT '{}')",
        "x".repeat(MAX_SCHEMA_TEXT)
    );
    connection.execute_batch(&oversized).unwrap();
    assert!(render_schema(&connection).is_err());

    let connection = Connection::open_in_memory().unwrap();
    for index in 0..=MAX_SCHEMA_OBJECTS {
        connection
            .execute_batch(&format!("CREATE TABLE table_{index} (id INTEGER)"))
            .unwrap();
    }
    assert_eq!(
        render_schema(&connection).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

fn test_directory() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-diagnostics-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

#[test]
fn online_snapshot_is_consistent_and_never_overwrites() {
    let directory = test_directory();
    let source = directory.join("source.sqlite");
    let output = directory.join("copy.sqlite");
    let connection = Connection::open(&source).unwrap();
    connection
        .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE pairs(a INTEGER, b INTEGER);")
        .unwrap();
    let writer = std::thread::spawn(move || {
        let mut connection = connection;
        for value in 0..500 {
            let transaction = connection.transaction().unwrap();
            transaction
                .execute("INSERT INTO pairs VALUES (?1, ?1)", [value])
                .unwrap();
            transaction
                .execute("INSERT INTO pairs VALUES (?1, ?1)", [value])
                .unwrap();
            transaction.commit().unwrap();
        }
    });
    let database = Database::open_read_only(&source).unwrap();
    database.snapshot(&output).unwrap();
    let original = fs::read(&output).unwrap();
    assert!(database.snapshot(&output).is_err());
    assert_eq!(fs::read(&output).unwrap(), original);
    writer.join().unwrap();
    let copy = Connection::open_with_flags(&output, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let (count, mismatch): (i64, i64) = copy
        .query_row(
            "SELECT count(*), coalesce(sum(a != b), 0) FROM pairs",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(count % 2, 0);
    assert_eq!(mismatch, 0);
    drop(copy);
    drop(database);
    fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[test]
fn inspection_refuses_symlink_and_corrupt_database() {
    let directory = test_directory();
    let source = directory.join("source.sqlite");
    let link = directory.join("link.sqlite");
    fs::write(&source, b"not a SQLite database").unwrap();
    std::os::unix::fs::symlink(&source, &link).unwrap();
    assert!(Database::open_read_only(&link).is_err());
    if let Ok(invalid) = Database::open_read_only(&source) {
        assert!(invalid.integrity().is_err());
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn column_parsing_ignores_constraints() {
    let sql = "CREATE TABLE t (a INTEGER NOT NULL, b TEXT, \
                   PRIMARY KEY (a), CHECK (a > 0), FOREIGN KEY (b) REFERENCES other(x))";
    assert_eq!(
        parse_columns(sql),
        vec![
            ("a".to_string(), "INTEGER".to_string()),
            ("b".to_string(), "TEXT".to_string())
        ]
    );
    assert_eq!(referenced_tables(sql), vec!["other".to_string()]);
}

#[test]
fn identifiers_are_quoted() {
    assert_eq!(quote_identifier("plain"), "\"plain\"");
    assert_eq!(quote_identifier("we\"ird"), "\"we\"\"ird\"");
}
