//! Read-only database inspection for diagnostics.
//!
//! Every command here opens the database read-only, without following links,
//! and never executes caller-supplied SQL. Query text comes only from the
//! compile-time registry in [`crate::sql`].

use crate::sql::{QueryDef, QueryMetrics, QueryStat, REGISTRY, index::QueryId};
pub use rusqlite::types::Value as SqlValue;
use rusqlite::{
    Connection, OpenFlags, StatementStatus,
    backup::{Backup, StepResult},
    limits::Limit,
    types::ValueRef,
};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const MAX_SCHEMA_OBJECTS: usize = 1024;
const MAX_SCHEMA_TEXT: usize = 64 * 1024;
const MAX_SCHEMA_BYTES: usize = 4 * 1024 * 1024;
const MAX_IDENTIFIER_BYTES: usize = 1024;
const MAX_COLUMNS: usize = 1024;
const MAX_TOTAL_COLUMNS: usize = 8192;

fn bounded_text(
    row: &rusqlite::Row<'_>,
    index: usize,
    limit: usize,
) -> rusqlite::Result<Option<String>> {
    match row.get_ref(index)? {
        ValueRef::Null => Ok(None),
        ValueRef::Text(bytes) if bytes.len() <= limit => std::str::from_utf8(bytes)
            .map(|text| Some(text.to_owned()))
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            }),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

fn bounded_identifier(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<String> {
    bounded_text(row, index, MAX_IDENTIFIER_BYTES)?.ok_or(rusqlite::Error::InvalidQuery)
}

fn metadata_limit() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "database metadata exceeds diagnostic limits",
    )
}

/// A read-only handle on an existing database.
pub struct Database {
    connection: Connection,
    path: PathBuf,
}

/// One schema object as SQLite records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaObject {
    /// SQLite object type, such as `table` or `index`.
    pub kind: String,
    /// SQLite schema object name.
    pub name: String,
    /// Table associated with the schema object.
    pub table: String,
}

/// One user table with its live row count and columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    /// Name of the user table.
    pub name: String,
    /// Number of rows in the table.
    pub rows: i64,
    /// Column descriptions from SQLite schema inspection.
    pub columns: Vec<String>,
}

/// Storage and header facts about a database.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatabaseStats {
    /// SQLite application identifier stored in the database header.
    pub application_id: i64,
    /// SQLite user version stored in the database header.
    pub user_version: i64,
    /// Current SQLite journal mode.
    pub journal_mode: String,
    /// Database page size in bytes.
    pub page_size: i64,
    /// Total number of database pages.
    pub page_count: i64,
    /// Number of pages on the freelist.
    pub free_pages: i64,
    /// Database, in bytes.
    pub database_bytes: u64,
    /// Wal, in bytes.
    pub wal_bytes: u64,
    /// Number of database tables.
    pub tables: i64,
    /// Number of database indexes.
    pub indexes: i64,
    /// Number of database triggers.
    pub triggers: i64,
    /// Number of database views.
    pub views: i64,
}

/// Measurements from a bounded run of one registered read-only statement.
#[derive(Debug)]
pub struct QueryProfile {
    /// Execution timing and count for the profiled query.
    pub timing: QueryStat,
    /// Number of rows returned by the query.
    pub rows: u64,
    /// SQLite full table scan step count.
    pub fullscan_steps: u64,
    /// Number of SQLite sort operations.
    pub sorts: u64,
    /// Number of rows inserted into automatic indexes.
    pub autoindex_rows: u64,
    /// SQLite virtual machine instruction count.
    pub vm_steps: u64,
}

fn open_error(path: &Path, error: rusqlite::Error) -> io::Error {
    io::Error::other(format!("cannot open {}: {error}", path.display()))
}

impl Database {
    /// Return the database identity and version without scanning its tables.
    pub fn schema_identity(&self) -> io::Result<(i64, i64)> {
        Ok((
            self.header_value("application_id")?,
            self.header_value("user_version")?,
        ))
    }

    /// Opens an existing database read-only.
    ///
    /// The parent is resolved because macOS exposes temporary directories
    /// through `/var -> /private/var`, but the final component is opened
    /// without following a link and must already exist.
    pub fn open_read_only(path: &Path) -> io::Result<Self> {
        if !path.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no database at {}", path.display()),
            ));
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "database has no name"))?;
        let resolved = std::fs::canonicalize(parent)?.join(name);
        let connection = Connection::open_with_flags(
            &resolved,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|error| open_error(&resolved, error))?;
        // Bound SQLite values before they can be copied into Rust allocations.
        for (limit, value) in [
            (Limit::SQLITE_LIMIT_LENGTH, 1024 * 1024),
            (Limit::SQLITE_LIMIT_SQL_LENGTH, 1024 * 1024),
        ] {
            connection
                .set_limit(limit, value)
                .map_err(|error| io::Error::other(error.to_string()))?;
        }
        connection
            .pragma_update(None, "query_only", true)
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Self {
            connection,
            path: resolved,
        })
    }

    /// Return the path associated with this value.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Create a consistent, standalone copy using SQLite's online backup API.
    /// Publication is atomic and never replaces an existing destination.
    pub fn snapshot(&self, output: &Path) -> io::Result<()> {
        let name = output.file_name().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "snapshot needs a filename")
        })?;
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent = fs::canonicalize(parent)?;
        let temporary = SnapshotDirectory::create(&parent)?;
        let file = temporary.0.join("snapshot.sqlite");
        create_private_file(&file)?;
        let mut destination = Connection::open_with_flags(
            &file,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        {
            let backup = Backup::new(&self.connection, &mut destination)
                .map_err(|error| io::Error::other(error.to_string()))?;
            let start = Instant::now();
            loop {
                match backup
                    .step(128)
                    .map_err(|error| io::Error::other(error.to_string()))?
                {
                    StepResult::Done => break,
                    StepResult::More => std::thread::yield_now(),
                    StepResult::Busy | StepResult::Locked => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    _ => return Err(io::Error::other("unexpected SQLite backup result")),
                }
                if start.elapsed() > Duration::from_secs(60) {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "SQLite backup timed out",
                    ));
                }
            }
        }
        let check: String = destination
            .query_row(
                crate::sql::statements::FILES_OPEN_CONFIGURED_PRAGMA_4,
                [],
                |row| row.get(0),
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
        if check != "ok" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("snapshot check failed: {check}"),
            ));
        }
        // A snapshot must be self-contained: leaving it in WAL mode makes a
        // later read-only open depend on creating sidecar files.
        let mode: String = destination
            .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))
            .map_err(|error| io::Error::other(error.to_string()))?;
        if !mode.eq_ignore_ascii_case("delete") {
            return Err(io::Error::other(format!(
                "snapshot journal mode remained {mode}"
            )));
        }
        destination
            .close()
            .map_err(|(_, error)| io::Error::other(error.to_string()))?;
        // Windows flush needs write access, so a read-only handle cannot sync.
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file)?
            .sync_all()?;
        fs::hard_link(&file, parent.join(name))?;
        // The link is already visible if syncing the directory fails.
        #[cfg(unix)]
        File::open(&parent)?.sync_all()?;
        Ok(())
    }

    fn header_value(&self, pragma: &str) -> io::Result<i64> {
        self.connection
            .pragma_query_value(None, pragma, |row| row.get(0))
            .map_err(|error| io::Error::other(error.to_string()))
    }

    /// Every schema object, ordered by kind and name.
    pub fn schema(&self) -> io::Result<Vec<SchemaObject>> {
        let mut statement = self
            .connection
            .prepare(crate::sql::statements::INSPECT_SCHEMA_SELECT)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok(SchemaObject {
                    kind: bounded_identifier(row, 0)?,
                    name: bounded_identifier(row, 1)?,
                    table: bounded_identifier(row, 2)?,
                })
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        let mut objects = Vec::new();
        for row in rows {
            if objects.len() >= MAX_SCHEMA_OBJECTS {
                return Err(metadata_limit());
            }
            objects.push(row.map_err(|error| io::Error::other(error.to_string()))?);
        }
        Ok(objects)
    }

    /// User tables with their live row counts and column names.
    pub fn tables(&self) -> io::Result<Vec<TableInfo>> {
        let mut statement = self
            .connection
            .prepare(crate::sql::statements::INSPECT_TABLES_SELECT)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let names: Vec<String> = statement
            .query_map([], |row| bounded_identifier(row, 0))
            .map_err(|error| io::Error::other(error.to_string()))?
            .take(MAX_SCHEMA_OBJECTS + 1)
            .collect::<Result<_, _>>()
            .map_err(|error| io::Error::other(error.to_string()))?;
        if names.len() > MAX_SCHEMA_OBJECTS {
            return Err(metadata_limit());
        }
        let mut tables = Vec::with_capacity(names.len());
        let mut total_columns = 0;
        for name in names {
            let quoted = quote_identifier(&name);
            let rows: i64 = self
                .connection
                .query_row(
                    &format!(
                        include_str!("../sql/diagnostics/templates/count.sql"),
                        identifier = quoted
                    ),
                    [],
                    |row| row.get(0),
                )
                .map_err(|error| io::Error::other(error.to_string()))?;
            let mut columns = self
                .connection
                .prepare(crate::sql::statements::INSPECT_TABLE_COLUMNS)
                .map_err(|error| io::Error::other(error.to_string()))?;
            let columns: Vec<String> = columns
                .query_map([&name], |row| bounded_identifier(row, 0))
                .map_err(|error| io::Error::other(error.to_string()))?
                .take(MAX_COLUMNS + 1)
                .collect::<Result<_, _>>()
                .map_err(|error| io::Error::other(error.to_string()))?;
            if columns.len() > MAX_COLUMNS {
                return Err(metadata_limit());
            }
            total_columns += columns.len();
            if total_columns > MAX_TOTAL_COLUMNS {
                return Err(metadata_limit());
            }
            tables.push(TableInfo {
                name,
                rows,
                columns,
            });
        }
        Ok(tables)
    }

    /// Storage and header facts, without loading table contents.
    pub fn stats(&self) -> io::Result<DatabaseStats> {
        let page_size = self.header_value("page_size")?;
        let page_count = self.header_value("page_count")?;
        let free_pages = self.header_value("freelist_count")?;
        let journal_mode: String = self
            .connection
            .query_row(crate::sql::statements::INSPECT_STATS_PRAGMA, [], |row| {
                row.get(0)
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        let count = |kind: &str| -> io::Result<i64> {
            self.connection
                .query_row(
                    crate::sql::statements::INSPECT_STATS_SELECT,
                    [kind],
                    |row| row.get(0),
                )
                .map_err(|error| io::Error::other(error.to_string()))
        };
        let mut wal = self.path.as_os_str().to_os_string();
        wal.push("-wal");
        let wal = PathBuf::from(wal);
        Ok(DatabaseStats {
            application_id: self.header_value("application_id")?,
            user_version: self.header_value("user_version")?,
            journal_mode,
            page_size,
            page_count,
            free_pages,
            database_bytes: (page_count.max(0) as u64) * (page_size.max(0) as u64),
            wal_bytes: std::fs::metadata(&wal).map(|meta| meta.len()).unwrap_or(0),
            tables: count("table")?,
            indexes: count("index")?,
            triggers: count("trigger")?,
            views: count("view")?,
        })
    }

    /// SQLite's own consistency check, read-only.
    pub fn integrity(&self) -> io::Result<Vec<String>> {
        let mut statement = self
            .connection
            .prepare(crate::sql::statements::INSPECT_INTEGRITY_CHECK)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| io::Error::other(error.to_string()))?;
        let mut messages = Vec::new();
        for row in rows {
            messages.push(row.map_err(|error| io::Error::other(error.to_string()))?);
        }
        Ok(messages)
    }

    /// The query plan SQLite would use for a registered statement.
    pub fn explain(&self, id: crate::sql::index::QueryId) -> io::Result<Vec<String>> {
        self.explain_with_params(id, &vec![SqlValue::Null; id.def().params])
    }

    /// Explain a registered statement using its actual bound values.
    pub fn explain_with_params(
        &self,
        id: QueryId,
        parameters: &[SqlValue],
    ) -> io::Result<Vec<String>> {
        let query = id.def();
        if !is_explainable(query.sql) || parameters.len() != query.params {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "statement cannot be explained",
            ));
        }
        let mut statement = self
            .connection
            .prepare(&format!(
                include_str!("../sql/diagnostics/templates/explain.sql"),
                statement = query.sql
            ))
            .map_err(|error| io::Error::other(format!("{}: {error}", query.name)))?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(parameters), |row| {
                row.get::<_, String>(3)
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        let mut lines = Vec::new();
        for row in rows {
            lines.push(row.map_err(|error| io::Error::other(error.to_string()))?);
        }
        Ok(lines)
    }

    /// Profile only registered read-only statements. Results are consumed and
    /// discarded without materializing their values.
    pub fn profile(
        &self,
        id: QueryId,
        parameters: &[SqlValue],
        iterations: u32,
    ) -> io::Result<QueryProfile> {
        let query = id.def();
        let is_select = first_keyword(query.sql).is_some_and(|word| {
            word.eq_ignore_ascii_case("SELECT") || word.eq_ignore_ascii_case("WITH")
        });
        if !is_select
            || !query.rows
            || iterations == 0
            || iterations > 1_000
            || parameters.len() != query.params
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a registered read query, matching parameters, and 1..=1000 iterations",
            ));
        }
        let mut statement = self
            .connection
            .prepare_cached(query.sql)
            .map_err(|error| io::Error::other(error.to_string()))?;
        if !statement.readonly() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "query is not read-only",
            ));
        }
        let metrics = QueryMetrics::new();
        metrics.set_enabled(true);
        let mut profile = QueryProfile {
            timing: metrics.snapshot()[id as usize],
            rows: 0,
            fullscan_steps: 0,
            sorts: 0,
            autoindex_rows: 0,
            vm_steps: 0,
        };
        for _ in 0..iterations {
            let result = metrics.timed(id, || -> rusqlite::Result<u64> {
                let mut rows = statement.query(rusqlite::params_from_iter(parameters.iter()))?;
                let mut count = 0;
                while rows.next()?.is_some() {
                    count += 1;
                    if profile.rows + count > 100_000 {
                        return Err(rusqlite::Error::InvalidQuery);
                    }
                }
                Ok(count)
            });
            profile.rows += result.map_err(|error| {
                io::Error::other(format!("profile failed or exceeded 100000 rows: {error}"))
            })?;
            let status = |kind| statement.reset_status(kind).max(0) as u64;
            profile.fullscan_steps += status(StatementStatus::FullscanStep);
            profile.sorts += status(StatementStatus::Sort);
            profile.autoindex_rows += status(StatementStatus::AutoIndex);
            profile.vm_steps += status(StatementStatus::VmStep);
        }
        profile.timing = metrics.snapshot()[id as usize];
        Ok(profile)
    }

    /// The schema as Markdown with an entity relationship diagram.
    pub fn export_schema(&self) -> io::Result<String> {
        render_schema(&self.connection)
    }
}

/// Create a new private file without following or replacing an existing path.
pub fn create_private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

struct SnapshotDirectory(PathBuf);

impl SnapshotDirectory {
    fn create(parent: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let path = parent.join(format!(
                ".veliqo-snapshot-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot create snapshot directory",
        ))
    }
}

impl Drop for SnapshotDirectory {
    fn drop(&mut self) {
        for name in [
            "snapshot.sqlite",
            "snapshot.sqlite-journal",
            "snapshot.sqlite-wal",
            "snapshot.sqlite-shm",
        ] {
            if let Err(error) = fs::remove_file(self.0.join(name))
                && error.kind() != io::ErrorKind::NotFound
            {
                eprintln!("cannot remove snapshot temporary file: {error}");
            }
        }
        if let Err(error) = fs::remove_dir(&self.0) {
            eprintln!("cannot remove snapshot temporary directory: {error}");
        }
    }
}

fn is_explainable(sql: &str) -> bool {
    first_keyword(sql).is_some_and(|word| {
        ["SELECT", "WITH", "INSERT", "UPDATE", "DELETE"]
            .iter()
            .any(|keyword| word.eq_ignore_ascii_case(keyword))
    })
}

fn first_keyword(mut sql: &str) -> Option<&str> {
    loop {
        sql = sql.trim_start();
        if let Some(comment) = sql.strip_prefix("--") {
            sql = comment.split_once('\n')?.1;
        } else {
            return sql.split_whitespace().next();
        }
    }
}

fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Renders the live schema as Markdown with a Mermaid relationship diagram.
pub fn render_schema(connection: &Connection) -> io::Result<String> {
    let mut statement = connection
        .prepare(crate::sql::statements::INSPECT_RENDER_SCHEMA_SELECT)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                bounded_identifier(row, 0)?,
                bounded_identifier(row, 1)?,
                bounded_identifier(row, 2)?,
                bounded_text(row, 3, MAX_SCHEMA_TEXT)?,
            ))
        })
        .map_err(|error| io::Error::other(error.to_string()))?;
    let mut objects = Vec::new();
    let mut total_bytes = 0;
    for row in rows {
        if objects.len() >= MAX_SCHEMA_OBJECTS {
            return Err(metadata_limit());
        }
        let object = row.map_err(|error| io::Error::other(error.to_string()))?;
        total_bytes += object.0.len()
            + object.1.len()
            + object.2.len()
            + object.3.as_ref().map_or(0, String::len);
        if total_bytes > MAX_SCHEMA_BYTES {
            return Err(metadata_limit());
        }
        objects.push(object);
    }

    let mut out = String::new();
    out.push_str("# Persistence schema\n\n");
    out.push_str("<!-- Generated by `veliqo db export-schema`. Do not edit by hand. -->\n\n");
    out.push_str("```mermaid\nerDiagram\n");
    for (kind, name, _, sql) in &objects {
        if kind != "table" {
            continue;
        }
        let Some(sql) = sql else { continue };
        let columns = parse_columns(sql);
        out.push_str(&format!("  {} {{\n", sanitize_entity(name)));
        for (column, column_type) in columns {
            out.push_str(&format!("    {column_type} {column}\n"));
        }
        out.push_str("  }\n");
        for referenced in referenced_tables(sql) {
            out.push_str(&format!(
                "  {} }}o--|| {} : references\n",
                sanitize_entity(name),
                sanitize_entity(&referenced)
            ));
        }
    }
    out.push_str("```\n\n");

    for kind in ["table", "index", "trigger", "view"] {
        let named: Vec<&(String, String, String, Option<String>)> =
            objects.iter().filter(|object| object.0 == kind).collect();
        if named.is_empty() {
            continue;
        }
        out.push_str(&format!("## {}\n\n", plural(kind)));
        for (_, name, table, sql) in named {
            out.push_str(&format!("- `{name}`"));
            if kind != "table" && table != name {
                out.push_str(&format!(" on `{table}`"));
            }
            out.push('\n');
            if let Some(sql) = sql
                && kind == "table"
            {
                out.push_str("\n```sql\n");
                out.push_str(sql.trim());
                out.push_str("\n```\n\n");
            }
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
    }
    Ok(out.trim_end().to_string() + "\n")
}

fn plural(kind: &str) -> &'static str {
    match kind {
        "table" => "Tables",
        "index" => "Indexes",
        "trigger" => "Triggers",
        "view" => "Views",
        _ => "Objects",
    }
}

/// Mermaid entity names allow identifiers only.
fn sanitize_entity(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Splits a `CREATE TABLE` body into top-level comma-separated definitions.
fn table_body(sql: &str) -> Option<&str> {
    let start = sql.find('(')?;
    let end = sql.rfind(')')?;
    (start < end).then(|| &sql[start + 1..end])
}

fn split_definitions(body: &str) -> Vec<&str> {
    let mut definitions = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (position, character) in body.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                definitions.push(body[start..position].trim());
                start = position + 1;
            }
            _ => {}
        }
    }
    let tail = body[start..].trim();
    if !tail.is_empty() {
        definitions.push(tail);
    }
    definitions
}

fn parse_columns(sql: &str) -> Vec<(String, String)> {
    let Some(body) = table_body(sql) else {
        return Vec::new();
    };
    split_definitions(body)
        .into_iter()
        .filter(|definition| {
            let upper = definition.to_uppercase();
            !upper.starts_with("PRIMARY KEY")
                && !upper.starts_with("UNIQUE")
                && !upper.starts_with("CHECK")
                && !upper.starts_with("FOREIGN KEY")
                && !upper.starts_with("CONSTRAINT")
        })
        .filter_map(|definition| {
            let mut words = definition.split_whitespace();
            let column = words.next()?.trim_matches('"').to_string();
            let kind = words
                .next()
                .map(|word| {
                    word.chars()
                        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect::<String>()
                        .to_uppercase()
                })
                .filter(|word| !word.is_empty())
                .unwrap_or_else(|| "ANY".into());
            Some((column, kind))
        })
        .collect()
}

fn referenced_tables(sql: &str) -> Vec<String> {
    let mut found = Vec::new();
    // ASCII folding preserves byte offsets even when identifiers contain Unicode.
    let upper = sql.to_ascii_uppercase();
    let mut rest = 0usize;
    while let Some(offset) = upper[rest..].find("REFERENCES") {
        let after = rest + offset + "REFERENCES".len();
        let name: String = sql[after..]
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() && !found.contains(&name) {
            found.push(name);
        }
        rest = after;
    }
    found
}

/// The registry of every statement this crate owns.
pub fn registered_queries() -> &'static [QueryDef] {
    REGISTRY
}

#[cfg(test)]
#[path = "diagnostics_tests.rs"]
mod tests;
