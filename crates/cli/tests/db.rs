//! The `db` diagnostics commands run read-only against a real index.
use std::path::Path;
use std::process::Command;
use veliqo::persistence::{ChunkIndex, IndexConfig};

fn temp_dir(name: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "veliqo-cli-db-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => panic!("cannot create test directory: {error}"),
        }
    }
}

fn run(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_veliqo"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn inspection_commands_report_an_index_read_only() {
    let dir = temp_dir("inspect");
    let index_path = dir.join("index.sqlite");
    {
        let index = ChunkIndex::open(&IndexConfig::new(index_path.clone()), 1).unwrap();
        index.checkpoint().unwrap();
    }
    let before = std::fs::read(&index_path).unwrap();
    let path = index_path.to_str().unwrap();

    let (code, out, _) = run(&["db", "stats", "--index", path]);
    assert_eq!(code, 0);
    assert!(out.contains("application id   0x56454c51"), "{out}");
    assert!(out.contains("journal mode     wal"), "{out}");

    let (code, out, _) = run(&["db", "tables", "--index", path]);
    assert_eq!(code, 0);
    assert!(out.contains("files"), "{out}");
    assert!(
        out.contains("columns") || out.contains("volume, file"),
        "{out}"
    );

    let (code, out, _) = run(&["db", "schema", "--index", path]);
    assert_eq!(code, 0);
    assert!(out.contains("table    files"), "{out}");

    let (code, out, _) = run(&["db", "integrity", "--index", path]);
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "ok");

    let (code, out, _) = run(&["db", "migrations", "--index", path]);
    assert_eq!(code, 0);
    assert!(out.contains("application id"), "{out}");
    assert!(out.contains("schema version"), "{out}");

    // Every registered statement has a name and can be explained.
    let (code, out, _) = run(&["db", "queries"]);
    assert_eq!(code, 0);
    assert!(out.contains("index.tree.lookup"), "{out}");
    let (code, out, _) = run(&["db", "explain", "index.tree.lookup", "--index", path]);
    assert_eq!(code, 0);
    assert!(out.contains("SEARCH tree"), "{out}");

    // Unknown queries are rejected without touching the database.
    let (code, _, err) = run(&["db", "explain", "no.such.query", "--index", path]);
    assert_eq!(code, 2);
    assert!(err.contains("unknown query"), "{err}");

    // A missing database is an error, not an empty success.
    let (code, _, err) = run(&[
        "db",
        "stats",
        "--index",
        dir.join("absent.sqlite").to_str().unwrap(),
    ]);
    assert_eq!(code, 2);
    assert!(err.contains("no database"), "{err}");

    // Read-only: the file is byte-identical after every command.
    assert_eq!(std::fs::read(&index_path).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn schema_export_is_markdown_with_a_diagram() {
    let dir = temp_dir("export");
    let index_path = dir.join("index.sqlite");
    {
        let index = ChunkIndex::open(&IndexConfig::new(index_path.clone()), 1).unwrap();
        index.checkpoint().unwrap();
    }
    let (code, out, _) = run(&[
        "db",
        "export-schema",
        "--index",
        index_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    assert!(out.starts_with("# Persistence schema"), "{out}");
    assert!(out.contains("```mermaid"), "{out}");
    assert!(out.contains("erDiagram"), "{out}");
    assert!(out.contains("files"), "{out}");
    assert!(Path::new(&index_path).exists());
    let before = std::fs::read(&index_path).unwrap();
    let (code, _, _) = run(&[
        "db",
        "export-schema",
        "--index",
        index_path.to_str().unwrap(),
        "--output",
        index_path.to_str().unwrap(),
    ]);
    assert_ne!(code, 0);
    assert_eq!(std::fs::read(&index_path).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn profiling_and_snapshots_are_bounded_and_read_only() {
    let dir = temp_dir("profile");
    let source = dir.join("index.sqlite");
    let output = dir.join("snapshot.sqlite");
    {
        let index = ChunkIndex::open(&IndexConfig::new(source.clone()), 1).unwrap();
        index.checkpoint().unwrap();
    }
    let source = source.to_str().unwrap();
    let output = output.to_str().unwrap();
    let (code, out, err) = run(&[
        "db",
        "profile",
        "index.tree.lookup",
        "--index",
        source,
        "--param",
        "hex:01",
        "--iterations",
        "10",
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("10 executions"), "{out}");
    assert!(out.contains("fullscan steps"), "{out}");
    let (code, _, _) = run(&[
        "db",
        "profile",
        "index.files.open_configured_update_2",
        "--index",
        source,
    ]);
    assert_ne!(code, 0);
    let (code, _, err) = run(&[
        "db",
        "explain",
        "index.tree.lookup",
        "--index",
        source,
        "--param",
        "hex:01",
    ]);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = run(&["db", "snapshot", "--index", source, "--output", output]);
    assert_eq!(code, 0, "{err}");
    let original = std::fs::read(output).unwrap();
    let (code, _, _) = run(&["db", "snapshot", "--index", source, "--output", output]);
    assert_ne!(code, 0);
    assert_eq!(std::fs::read(output).unwrap(), original);
    let (code, out, err) = run(&["db", "integrity", "--index", output]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "ok");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Subcommand dispatch must not consume a command it does not handle: the
/// `db` branch previously took any `Command` out of the option, so `runtime`
/// fell through to the optimizer path and failed without paths.
#[test]
fn runtime_subcommands_dispatch_without_paths() {
    let dir = temp_dir("runtime");
    let state = dir.join("state");
    let state = state.to_str().unwrap();

    let (code, out, err) = run(&["runtime", "status", "--state", state]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("paused: false"), "{out}");

    let (code, _, err) = run(&["runtime", "pause", "--state", state]);
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run(&["runtime", "status", "--state", state]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("paused: true"), "{out}");

    let (code, _, err) = run(&["runtime", "resume", "--state", state]);
    assert_eq!(code, 0, "{err}");
    std::fs::remove_dir_all(dir).unwrap();
}
