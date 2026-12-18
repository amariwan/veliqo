//! Read-only database inspection commands.
//!
//! Every command opens the database read-only and prints plain text. Query
//! text comes only from the compile-time registry; no command accepts SQL.

use std::io::{self, Write};
use std::path::PathBuf;
use veliqo::persistence::diagnostics;

/// Location shared by the inspection commands.
#[derive(Debug, Clone, clap::Args)]
pub struct DbLocation {
    /// Index database (defaults to the platform index location)
    #[arg(long)]
    pub index: Option<PathBuf>,
}

/// Subcommands of `veliqo db`.
#[derive(Debug, clap::Subcommand)]
pub enum DbAction {
    /// Print tables, indexes, triggers and views
    Schema(DbLocation),
    /// List tables with columns and live row counts
    Tables(DbLocation),
    /// Print storage, WAL and header statistics
    Stats(DbLocation),
    /// List the registered SQL statements
    Queries,
    /// Print SQLite's query plan for a registered statement
    Explain {
        /// Registered name, for example `index.tree.lookup`
        name: String,
        #[command(flatten)]
        /// Database location options for this command.
        location: DbLocation,
        /// Optional bound values, using `null`, `i:<integer>`, `s:<text>`, or `hex:<bytes>`
        #[arg(long = "param")]
        parameters: Vec<String>,
    },
    /// Profile a registered read query using typed parameters
    Profile {
        /// Registered query name
        name: String,
        #[command(flatten)]
        /// Database location options for this command.
        location: DbLocation,
        /// Bind `null`, `i:<integer>`, `s:<text>`, or `hex:<bytes>`
        #[arg(long = "param")]
        parameters: Vec<String>,
        #[arg(long, default_value_t = 100)]
        /// Number of executions used for profiling.
        iterations: u32,
    },
    /// Run SQLite's consistency check
    Integrity(DbLocation),
    /// Print schema and migration versions
    Migrations(DbLocation),
    /// Create a consistent standalone SQLite copy without replacing a file
    Snapshot {
        #[command(flatten)]
        /// Database location options for this command.
        location: DbLocation,
        #[arg(long)]
        /// Destination for the generated snapshot.
        output: PathBuf,
    },
    /// Write the schema as Markdown with an entity relationship diagram
    ExportSchema {
        #[command(flatten)]
        /// Database location options for this command.
        location: DbLocation,
        /// Write to this file instead of standard output
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

fn database(location: &DbLocation) -> io::Result<diagnostics::Database> {
    let path = location
        .index
        .clone()
        .or_else(veliqo::persistence::default_index_path)
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "no index location; pass --index")
        })?;
    diagnostics::Database::open_read_only(&path)
}

/// Runs one inspection command.
pub fn run(action: DbAction) -> io::Result<()> {
    match action {
        DbAction::Schema(location) => {
            let database = database(&location)?;
            println!("{}", database.path().display());
            for object in database.schema()? {
                if object.kind == "table" {
                    println!("{:<8} {}", object.kind, object.name);
                } else {
                    println!("{:<8} {} on {}", object.kind, object.name, object.table);
                }
            }
        }
        DbAction::Tables(location) => {
            let database = database(&location)?;
            println!("{}", database.path().display());
            for table in database.tables()? {
                println!(
                    "{:<24} {:>10} rows  {}",
                    table.name,
                    table.rows,
                    table.columns.join(", ")
                );
            }
        }
        DbAction::Stats(location) => {
            let database = database(&location)?;
            let stats = database.stats()?;
            println!("path             {}", database.path().display());
            println!("application id   {:#x}", stats.application_id);
            println!("user version     {}", stats.user_version);
            println!("journal mode     {}", stats.journal_mode);
            println!("page size        {}", stats.page_size);
            println!("pages            {}", stats.page_count);
            println!("free pages       {}", stats.free_pages);
            println!("database bytes   {}", stats.database_bytes);
            println!("wal bytes        {}", stats.wal_bytes);
            println!(
                "objects          {} tables, {} indexes, {} triggers, {} views",
                stats.tables, stats.indexes, stats.triggers, stats.views
            );
        }
        DbAction::Queries => {
            for query in diagnostics::registered_queries() {
                println!(
                    "{:<28} {:<8} {}",
                    query.name, query.subsystem, query.description
                );
            }
        }
        DbAction::Explain {
            name,
            location,
            parameters,
        } => {
            let query = diagnostics::registered_queries()
                .iter()
                .find(|query| query.name == name)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("unknown query {name}; see `veliqo db queries`"),
                    )
                })?;
            let database = database(&location)?;
            println!("{}", query.name);
            println!("{}", query.sql.trim());
            let plan = if parameters.is_empty() {
                database.explain(query.id)?
            } else {
                if parameters.len() != query.params {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "parameter count does not match query",
                    ));
                }
                let values = parameters
                    .iter()
                    .map(|value| parse_parameter(value))
                    .collect::<io::Result<Vec<_>>>()?;
                database.explain_with_params(query.id, &values)?
            };
            for line in plan {
                println!("  {line}");
            }
        }
        DbAction::Profile {
            name,
            location,
            parameters,
            iterations,
        } => {
            let query = diagnostics::registered_queries()
                .iter()
                .find(|query| query.name == name)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "unknown registered query")
                })?;
            if parameters.len() != query.params {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "parameter count does not match query",
                ));
            }
            let parameters = parameters
                .iter()
                .map(|value| parse_parameter(value))
                .collect::<io::Result<Vec<_>>>()?;
            let profile = database(&location)?.profile(query.id, &parameters, iterations)?;
            println!(
                "{}: {} executions, {} rows, {} ns total, p50 {:?} us, p95 {:?} us, p99 {:?} us",
                query.name,
                profile.timing.executions,
                profile.rows,
                profile.timing.total_nanos,
                profile.timing.percentile_upper_micros(50),
                profile.timing.percentile_upper_micros(95),
                profile.timing.percentile_upper_micros(99)
            );
            println!(
                "fullscan steps {}, sorts {}, autoindex rows {}, VM steps {}",
                profile.fullscan_steps, profile.sorts, profile.autoindex_rows, profile.vm_steps
            );
        }
        DbAction::Integrity(location) => {
            let database = database(&location)?;
            let messages = database.integrity()?;
            if messages.iter().all(|message| message == "ok") {
                println!("ok");
            } else {
                for message in &messages {
                    println!("{message}");
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "database failed its consistency check",
                ));
            }
        }
        DbAction::Migrations(location) => {
            let database = database(&location)?;
            let (application, version) = database.schema_identity()?;
            println!("application id   {application:#x}");
            println!("schema version   {version}");
            let history =
                veliqo::persistence::sql::migrations::history(application).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "unknown database identity")
                })?;
            for migration in history {
                let status = if migration.version <= version {
                    "applied"
                } else {
                    "pending"
                };
                println!(
                    "{:>3}  {:<8} {}",
                    migration.version, status, migration.description
                );
            }
            if version > history.len() as i64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported future schema",
                ));
            }
        }
        DbAction::Snapshot { location, output } => {
            database(&location)?.snapshot(&output)?;
            println!("{}", output.display());
        }
        DbAction::ExportSchema { location, output } => {
            let database = database(&location)?;
            let rendered = database.export_schema()?;
            match output {
                Some(path) => {
                    let mut file = diagnostics::create_private_file(&path)?;
                    file.write_all(rendered.as_bytes())?;
                    file.sync_all()?;
                }
                None => print!("{rendered}"),
            }
        }
    }
    Ok(())
}

fn parse_parameter(input: &str) -> io::Result<diagnostics::SqlValue> {
    use diagnostics::SqlValue as Value;
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected `null`, `i:<integer>`, `s:<text>`, or `hex:<bytes>`",
        )
    };
    if input.len() > 8196 {
        return Err(invalid());
    }
    if input == "null" {
        Ok(Value::Null)
    } else if let Some(value) = input.strip_prefix("i:") {
        value.parse().map(Value::Integer).map_err(|_| invalid())
    } else if let Some(value) = input.strip_prefix("s:") {
        Ok(Value::Text(value.to_owned()))
    } else if let Some(value) = input.strip_prefix("hex:") {
        if !value.is_ascii() || value.len() % 2 != 0 {
            return Err(invalid());
        }
        let bytes = value
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let text = std::str::from_utf8(pair).map_err(|_| invalid())?;
                u8::from_str_radix(text, 16).map_err(|_| invalid())
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Value::Blob(bytes))
    } else {
        Err(invalid())
    }
}
