//! Cross-platform Veliqo command-line interface.
use clap::{Parser, Subcommand, ValueEnum};
use std::{
    ffi::OsString,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::{Duration, Instant},
};
use veliqo::watch::{WatchEvent, WatchOptions};
use veliqo::{Algorithm, CancellationToken, OptimizeConfig, Optimizer, Profile, RunReport};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliProfile {
    Custom,
    Conservative,
    MaximumPerformance,
    Balanced,
    MaximumSavings,
    Adaptive,
}

impl From<CliProfile> for Profile {
    fn from(value: CliProfile) -> Self {
        match value {
            CliProfile::Custom => Self::Custom,
            CliProfile::Conservative => Self::Conservative,
            CliProfile::MaximumPerformance => Self::MaximumPerformance,
            CliProfile::Balanced => Self::Balanced,
            CliProfile::MaximumSavings => Self::MaximumSavings,
            CliProfile::Adaptive => Self::Adaptive,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliAlgorithm {
    Auto,
    Lzbitmap,
    Lzfse,
    Lzvn,
}
impl From<CliAlgorithm> for Algorithm {
    fn from(value: CliAlgorithm) -> Self {
        match value {
            CliAlgorithm::Auto => Self::Auto,
            CliAlgorithm::Lzbitmap => Self::Lzbitmap,
            CliAlgorithm::Lzfse => Self::Lzfse,
            CliAlgorithm::Lzvn => Self::Lzvn,
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    version,
    about = "Optimize storage using native filesystem capabilities",
    subcommand_negates_reqs = true
)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    /// Directories or files to process
    #[arg(required_unless_present = "history")]
    paths: Vec<PathBuf>,
    /// Print the recorded run history and exit
    #[arg(long)]
    history: bool,
    /// Inspect the journal for interrupted operations in the given paths and exit without modifying anything
    #[arg(long, conflicts_with_all = ["history", "watch", "deoptimize"])]
    recover: bool,
    /// With --recover, apply recovery actions (settle verified-complete
    /// operations, redo unambiguously retryable ones). Blocked findings
    /// and ambiguous artifacts are never touched.
    #[arg(long, requires = "recover")]
    apply: bool,
    /// Continuously optimize changes until interrupted
    #[arg(long, conflicts_with_all = ["history", "deoptimize"])]
    watch: bool,
    /// Full rescan interval in seconds for watch mode (default: 900)
    #[arg(long, requires = "watch")]
    watch_interval: Option<u64>,
    /// Pause watch below this free space (K, M or G suffix; 0 disables)
    #[arg(long, requires = "watch", value_parser = parse_watch_size)]
    watch_min_free: Option<u64>,
    /// Report without modifying files
    #[arg(short = 'n', long)]
    dry_run: bool,
    /// Disable native deduplication
    #[arg(long)]
    no_dedupe: bool,
    /// Also compare and share matching ranges on supported filesystems
    #[arg(long, conflicts_with = "no_dedupe")]
    partial_dedupe: bool,
    /// Disable transparent compression
    #[arg(long)]
    no_compress: bool,
    /// Materialize compressed or shared APFS files into independent plain files
    #[arg(long)]
    deoptimize: bool,
    /// APFS compression algorithm
    #[arg(short, long, value_enum, default_value_t = CliAlgorithm::Auto)]
    algorithm: CliAlgorithm,
    /// Optimization preset; explicit options override preset values
    #[arg(long, value_enum, default_value_t = CliProfile::Custom)]
    profile: CliProfile,
    /// Minimum file size, with optional K, M or G suffix
    #[arg(long, value_parser = parse_size)]
    min_size: Option<u64>,
    /// Minimum compression savings percentage
    #[arg(long)]
    min_saving: Option<f64>,
    /// Skip compression if sampled native reads exceed this slowdown percentage
    #[arg(long)]
    max_read_overhead: Option<f64>,
    /// Seconds to wait after a journaled mutation before compressing again (0 disables)
    #[arg(long)]
    cooldown_seconds: Option<u64>,
    /// Maximum reserved compression payload per run (K, M or G suffix; 0 disables compression)
    #[arg(long, value_parser = parse_watch_size)]
    max_compression_payload: Option<u64>,
    /// Absolute path to smartctl for optional device health checks
    #[arg(long, requires = "endurance_device")]
    smartctl: Option<PathBuf>,
    /// Absolute path to the physical device backing the requested files
    #[arg(long, requires = "smartctl")]
    endurance_device: Option<PathBuf>,
    /// Defer mutations at or above this reported NVMe percentage used (default: 90)
    #[arg(long, requires = "smartctl", value_parser = clap::value_parser!(u8).range(1..=100))]
    max_percentage_used: Option<u8>,
    /// Exclude a file or directory name
    #[arg(short, long)]
    exclude: Vec<OsString>,
    /// Number of worker threads for APFS and hashing
    #[arg(short = 'j', long)]
    threads: Option<usize>,
    /// Maximum memory for hashing buffers (at least 64K)
    #[arg(long, value_parser = parse_size)]
    hash_memory: Option<u64>,
    /// Maximum concurrent hashing reads
    #[arg(long)]
    hash_reads: Option<u64>,
    /// Request durable APFS compression writes
    #[arg(long)]
    durable: bool,
    /// Disable APFS compression and fingerprint caches
    #[arg(long)]
    no_cache: bool,
    /// Fingerprint index location (default: platform cache directory)
    #[arg(long, value_name = "PATH", conflicts_with = "no_cache")]
    index: Option<PathBuf>,
    /// Fingerprint index memory budget in MiB
    #[arg(long, value_name = "MIB", conflicts_with = "no_cache")]
    index_memory: Option<u32>,
    /// Fingerprint index size budget (K, M or G suffix)
    #[arg(long, value_name = "SIZE", value_parser = parse_size, conflicts_with = "no_cache")]
    index_max_bytes: Option<u64>,
    /// Print additional diagnostics
    #[arg(short, long)]
    verbose: bool,
    /// Print a JSON report
    #[arg(long)]
    json: bool,
    /// Load a versioned TOML policy
    #[arg(long)]
    config: Option<PathBuf>,
}
#[derive(Debug, Subcommand)]
enum Command {
    /// Inspect allocated zero ranges without modifying a file
    SparsePlan {
        /// Regular file to inspect
        path: PathBuf,
        /// Maximum bytes to read
        #[arg(long, default_value = "64M", value_parser = parse_size)]
        max_read: u64,
    },
    /// Refresh a persistent, read-only content candidate plan
    ContentPlan {
        /// Directory to index
        root: PathBuf,
        /// SQLite index outside the indexed directory
        #[arg(long)]
        index: PathBuf,
        /// Minimum file size in bytes
        #[arg(long, default_value_t = 1)]
        min_size: u64,
        /// Maximum files in this plan
        #[arg(long, default_value_t = 1_000_000, value_parser = clap::value_parser!(u64).range(1..))]
        max_entries: u64,
        /// Maximum logical plan payload (K, M or G suffix)
        #[arg(long, default_value = "512M", value_parser = parse_size)]
        max_bytes: u64,
        /// Print candidate paths
        #[arg(long)]
        list: bool,
        /// Open the last completed snapshot without checking live files (may be stale)
        #[arg(long)]
        snapshot: bool,
        /// Apply supplied changes to a stored snapshot at this revision
        #[arg(long, conflicts_with = "snapshot")]
        expected_revision: Option<i64>,
        /// Absolute changed path for a snapshot delta, including both sides of renames
        #[arg(long, requires = "expected_revision")]
        changed: Vec<PathBuf>,
        /// Exclude a directory or file name
        #[arg(long)]
        exclude: Vec<OsString>,
    },
    /// Manage the optional background runtime
    Runtime {
        #[command(subcommand)]
        action: RuntimeAction,
    },
    /// Inspect persistence databases (read-only)
    Db {
        #[command(subcommand)]
        action: veliqo_cli::db::DbAction,
    },
}

#[derive(Debug, clap::Args)]
struct RuntimeLocation {
    /// Runtime state directory (defaults to the user cache)
    #[arg(long)]
    state: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum RuntimeAction {
    /// Configure and install the user service
    Enable {
        #[arg(long)]
        config: PathBuf,
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Stop and remove the user service
    Disable {
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Show queue and control state
    Status {
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// List recent jobs and their IDs
    Jobs {
        #[arg(long, default_value_t = 50)]
        limit: u32,
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Pause execution
    Pause {
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Resume execution
    Resume {
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Atomically load a new configuration
    Reload {
        #[arg(long)]
        config: PathBuf,
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Cancel a queued or running job
    Cancel {
        id: i64,
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Request a new discovery pass from the running scheduler
    Schedule {
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Run the configured optimization once
    RunOnce {
        #[command(flatten)]
        location: RuntimeLocation,
    },
    /// Run the scheduler in the foreground
    Run {
        #[command(flatten)]
        location: RuntimeLocation,
    },
}

fn runtime_command(action: RuntimeAction) -> io::Result<()> {
    use veliqo::runtime::Runtime;
    fn instance(location: RuntimeLocation) -> io::Result<Runtime> {
        match location.state {
            Some(path) => {
                let path = if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir()?.join(path)
                };
                Ok(Runtime::new(path))
            }
            None => Runtime::default_location(),
        }
    }
    match action {
        RuntimeAction::Enable { config, location } => {
            let runtime = instance(location)?;
            runtime.reload(&config)?;
            runtime.enable_service()
        }
        RuntimeAction::Disable { location } => instance(location)?.disable_service(),
        RuntimeAction::Status { location } => {
            println!("{:#?}", instance(location)?.status()?);
            Ok(())
        }
        RuntimeAction::Jobs { limit, location } => {
            for job in instance(location)?.jobs(limit)? {
                println!(
                    "{} {:?} attempts={} due={} {} {}",
                    job.id,
                    job.state,
                    job.attempts,
                    job.due,
                    job.path,
                    job.error.as_deref().unwrap_or("")
                );
            }
            Ok(())
        }
        RuntimeAction::Pause { location } => instance(location)?.pause(),
        RuntimeAction::Resume { location } => instance(location)?.resume(),
        RuntimeAction::Reload { config, location } => instance(location)?.reload(&config),
        RuntimeAction::Cancel { id, location } => {
            if instance(location)?.cancel(id)? {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "active job not found",
                ))
            }
        }
        RuntimeAction::Schedule { location } => instance(location)?.schedule(),
        RuntimeAction::RunOnce { location } => {
            for report in instance(location)?.run_once(&CancellationToken::new())? {
                println!("{}", report.to_json());
            }
            Ok(())
        }
        RuntimeAction::Run { location } => instance(location)?.run(&CancellationToken::new()),
    }
}

fn parse_size(s: &str) -> Result<u64, String> {
    let (number, multiplier) = match s.as_bytes().last() {
        Some(b'k' | b'K') => (&s[..s.len() - 1], 1u64 << 10),
        Some(b'm' | b'M') => (&s[..s.len() - 1], 1u64 << 20),
        Some(b'g' | b'G') => (&s[..s.len() - 1], 1u64 << 30),
        _ => (s, 1),
    };
    let value = number
        .parse::<u64>()
        .map_err(|e| e.to_string())?
        .checked_mul(multiplier)
        .ok_or_else(|| "size overflow".to_owned())?;
    if value == 0 {
        return Err("size must be greater than zero".to_owned());
    }
    Ok(value)
}
fn parse_watch_size(s: &str) -> Result<u64, String> {
    if s == "0" { Ok(0) } else { parse_size(s) }
}

#[cfg(unix)]
extern "C" fn interrupt(_: libc::c_int) {
    veliqo::domain::set_interrupted(true);
    // Restore the default action so a second interrupt exits immediately.
    unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
}

#[cfg(windows)]
unsafe extern "system" fn interrupt(control: u32) -> i32 {
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT};
    if matches!(control, CTRL_C_EVENT | CTRL_BREAK_EVENT) && !veliqo::domain::interrupted() {
        veliqo::domain::set_interrupted(true);
        1
    } else {
        0
    }
}

fn with_progress<T>(work: impl FnOnce() -> T) -> T {
    if !io::stderr().is_terminal() {
        return work();
    }
    std::thread::scope(|scope| {
        let (done, wait) = std::sync::mpsc::channel::<()>();
        scope.spawn(move || {
            let start = Instant::now();
            let mut displayed = false;
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                wait.recv_timeout(Duration::from_millis(250))
            {
                eprint!("\roptimizing storage, {:.0?} elapsed", start.elapsed());
                displayed = true;
            }
            if displayed {
                eprint!("\r                                      \r");
            }
        });
        let result = work();
        drop(done);
        result
    })
}

fn write_report(out: &mut impl Write, report: &RunReport) -> io::Result<()> {
    let size = veliqo::domain::size;
    let verb = if report.dry_run { "would have " } else { "" };
    writeln!(
        out,
        "scanned {} files in {} directories, {} logical",
        report.scan.files,
        report.scan.dirs,
        size(report.scan.logical_bytes)
    )?;
    writeln!(
        out,
        "planned {} duplicate files in {} groups or units",
        report.plan.duplicate_files, report.plan.groups_and_singles
    )?;
    writeln!(
        out,
        "{verb}cloned {} files ({}), freeing about {}",
        report.actions.cloned_files,
        size(report.actions.cloned_bytes),
        size(report.actions.dedupe_freed_bytes)
    )?;
    if report.dry_run && report.actions.range_planned_bytes > 0 {
        writeln!(
            out,
            "would share {} of aligned ranges after native comparison",
            size(report.actions.range_planned_bytes)
        )?;
    } else if report.actions.range_shared_files > 0 {
        writeln!(
            out,
            "{verb}shared ranges in {} files ({} logical)",
            report.actions.range_shared_files,
            size(report.actions.range_shared_bytes)
        )?;
    }
    writeln!(
        out,
        "{verb}compressed {} files from {} to {}; {} files ({}) did not compress well enough",
        report.actions.compressed_files,
        size(report.actions.compressed_before_bytes),
        size(report.actions.compressed_after_bytes),
        report.actions.incompressible_files,
        size(report.actions.incompressible_bytes)
    )?;
    if report.actions.deoptimized_files > 0 {
        writeln!(
            out,
            "{verb}materialized {} compressed files from {} to {}",
            report.actions.deoptimized_files,
            size(report.actions.deoptimized_before_bytes),
            size(report.actions.deoptimized_after_bytes)
        )?;
    }
    for skip in &report.skipped {
        writeln!(out, "  skipped {} times: {}", skip.count, skip.message)?;
    }
    if report.warnings.kept_changed_files > 0 {
        writeln!(
            out,
            "warning: {} files changed while being replaced; changed versions are kept as *.veliqo-changed",
            report.warnings.kept_changed_files
        )?;
    }
    if report.warnings.still_shared_files > 0 {
        writeln!(
            out,
            "warning: {} of {} replaced files stay allocated because files outside the given paths share their blocks",
            size(report.warnings.still_shared_bytes),
            report.warnings.still_shared_files
        )?;
    }
    if report.warnings.partial_groups > 0 {
        writeln!(
            out,
            "warning: only some files could be replaced in {} identical groups",
            report.warnings.partial_groups
        )?;
    }
    if !report.dry_run {
        let efficiency = &report.efficiency;
        let display_bytes =
            |value: Option<u64>| value.map(size).unwrap_or_else(|| "unavailable".into());
        writeln!(
            out,
            "payload submitted {}; process disk writes {}; cooldown skips {}; payload budget skips {}",
            display_bytes(efficiency.submitted_payload_bytes),
            display_bytes(efficiency.process_disk_written_bytes),
            efficiency.cooldown_skips,
            efficiency.payload_budget_skips
        )?;
        if let Some(reason) = &efficiency.scheduling_deferral {
            writeln!(out, "scheduling deferred: {reason}")?;
        }
    }
    writeln!(
        out,
        "estimated space freed {}",
        size(report.space.freed_estimated_bytes)
    )
}

/// UTC timestamp of milliseconds since the Unix epoch, without a date crate.
fn timestamp(unix_ms: u128) -> String {
    let seconds = (unix_ms / 1000) as i64;
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn write_history(out: &mut impl Write, runs: &[veliqo::persistence::RunSummary]) -> io::Result<()> {
    if runs.is_empty() {
        return writeln!(out, "no recorded runs");
    }
    let size = veliqo::domain::size;
    for run in runs {
        match run.finished_unix_ms {
            Some(_) => {
                writeln!(
                    out,
                    "{} ({} ms): ~{} freed, {}/{} operations settled{}",
                    timestamp(run.started_unix_ms),
                    run.duration_ms().unwrap_or_default(),
                    size(run.freed_estimated_bytes),
                    run.operations_settled,
                    run.operations_started,
                    if run.interrupted { ", interrupted" } else { "" }
                )?;
                if let Some(observation) = &run.allocation {
                    writeln!(
                        out,
                        "  volume free bytes for {}: {:?} -> {:?}; submitted payload: {:?}",
                        observation.root,
                        observation.free_before_bytes,
                        observation.free_after_bytes,
                        observation.submitted_payload_bytes
                    )?;
                }
            }
            None => writeln!(
                out,
                "{}: unfinished, {} operations started without a run end",
                timestamp(run.started_unix_ms),
                run.operations_started
            )?,
        }
    }
    Ok(())
}

/// Artifact paths under `roots` (temporary files and kept-changed
/// files), without following symlinks. Roots that are files contribute
/// their parent directory.
#[cfg(target_os = "macos")]
fn sweep_artifact_paths(roots: &[PathBuf]) -> Vec<PathBuf> {
    fn is_artifact(name: &std::ffi::OsStr) -> bool {
        let name = name.to_string_lossy();
        name.starts_with(veliqo::apfs::replace::TMP_MARKER)
            || name.contains(veliqo::apfs::replace::CHANGED_SUFFIX)
    }
    let mut stack: Vec<PathBuf> = Vec::new();
    for root in roots {
        match std::fs::symlink_metadata(root) {
            Ok(meta) if meta.file_type().is_dir() => stack.push(root.clone()),
            Ok(_) => {
                if let Some(parent) = root.parent() {
                    stack.push(parent.to_path_buf());
                }
            }
            Err(_) => {}
        }
    }
    let mut found = Vec::new();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if is_artifact(&entry.file_name()) {
                found.push(entry.path());
            }
        }
    }
    found
}

/// Inspects the platform journal against a fresh scan of `paths` and
/// prints the recovery classification. Read-only by default; with
/// `apply` it also executes recovery actions. Exit 0 = clean, 2 =
/// attention needed.
fn run_recover(paths: &[PathBuf], exclude: &[OsString], apply: bool) -> i32 {
    #[cfg(target_os = "macos")]
    {
        use std::collections::HashSet;
        let open_for_writing = HashSet::new();
        let scan = veliqo::apfs::scan::scan(
            paths,
            &veliqo::apfs::scan::Options {
                exclude,
                open_for_writing: &open_for_writing,
                min_size: 0,
                dry_run: true,
            },
            &veliqo::apfs::scan::ScanStats::default(),
        );
        let journal = veliqo::persistence::JsonlJournal::platform_default();
        // Inspection is read-only by default; --apply additionally
        // executes recovery actions for unambiguously classified
        // findings and settles them in the journal.
        let (report, applied) = if apply {
            let (report, outcome) = veliqo::apfs::recovery::apply_recovery(&scan, &journal);
            (report, Some(outcome))
        } else {
            (veliqo::apfs::recovery::recover(&scan, &journal), None)
        };
        // The scan only lists directories that hold a retained file, so an
        // orphaned temp file beside only small/filtered files would be
        // missed. Sweep the requested roots for artifact names as well
        // (reported only, never deleted; symlinks are not followed).
        let artifacts: Vec<PathBuf> = report
            .artifacts
            .iter()
            .cloned()
            .chain(sweep_artifact_paths(paths))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut attention = false;
        if let Some(error) = &report.journal_error {
            eprintln!("error: cannot read the run journal: {error}");
            attention = true;
        }
        if let Some(run) = &report.unfinished_run {
            println!(
                "warning: a previous run from {} did not finish",
                run.timestamp_unix_ms
            );
        }
        for finding in &report.findings {
            println!("{finding}");
            attention |= finding.action == veliqo::apfs::recovery::Action::Blocked;
        }
        if let Some(outcome) = &applied {
            for target in &outcome.settled_completed {
                println!("settled completed: {target}");
            }
            for target in &outcome.settled_failed {
                println!("settled failed: {target}");
                attention = true;
            }
            for error in &outcome.errors {
                eprintln!("error: {error}");
                attention = true;
            }
        }
        if report.corrupt_lines > 0 {
            println!("{} journal lines were unreadable", report.corrupt_lines);
            attention = true;
        }
        for artifact in &artifacts {
            println!(
                "recovery artifact left in place for review: {}",
                artifact.display()
            );
            attention = true;
        }
        if report.is_clean() && artifacts.is_empty() {
            println!("no interrupted operations found");
        }
        if attention { 2 } else { 0 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (paths, exclude, apply);
        eprintln!("error: recovery inspection is available on macOS only");
        2
    }
}

fn main() {
    let enabled = std::env::var_os("VELIQO_SQL_METRICS").is_some_and(|value| value == "1");
    veliqo::persistence::sql::METRICS.set_enabled(enabled);
    run_main();
    if enabled {
        for stat in veliqo::persistence::sql::METRICS
            .snapshot()
            .into_iter()
            .filter(|s| s.executions > 0)
        {
            eprintln!(
                "sql {} executions={} total_ns={} p95_us={:?}",
                stat.name,
                stat.executions,
                stat.total_nanos,
                stat.percentile_upper_micros(95)
            );
        }
    }
}

fn run_main() {
    let mut args = Args::parse();
    if matches!(&args.command, Some(Command::SparsePlan { .. }))
        && let Some(Command::SparsePlan { path, max_read }) = args.command.take()
    {
        let limits = veliqo::core::sparse::Limits {
            max_read_bytes: max_read,
            ..Default::default()
        };
        match veliqo::core::sparse::plan(&path, &veliqo::system::NativeBackend, limits, &|| false) {
            Ok(plan) => {
                println!(
                    "{} candidate logical bytes in {} ranges; {} bytes read; complete={}; allocated={:?}",
                    plan.candidate_bytes,
                    plan.ranges.len(),
                    plan.read_bytes,
                    plan.complete,
                    plan.allocated_bytes
                );
                for range in plan.ranges {
                    println!("offset={} length={}", range.offset, range.length);
                }
            }
            Err(error) => {
                eprintln!("sparse plan unavailable: {error}");
                std::process::exit(2);
            }
        }
        return;
    }
    if matches!(&args.command, Some(Command::ContentPlan { .. }))
        && let Some(Command::ContentPlan {
            root,
            index,
            min_size,
            max_entries,
            max_bytes,
            list,
            snapshot,
            expected_revision,
            changed,
            exclude,
        }) = args.command.take()
    {
        let result = (|| -> io::Result<()> {
            veliqo::content_plan::validate_index_location(&root, &index)?;
            let mut settings = veliqo::persistence::IndexConfig::new(index);
            settings.max_entries = Some(max_entries);
            settings.max_bytes = Some(max_bytes);
            let store = veliqo::persistence::ChunkIndex::open(
                &settings,
                veliqo::core::chunking::Params::default().fingerprint(),
            )?;
            let options = veliqo::content_plan::Options {
                min_size,
                excludes: exclude,
            };
            let scope = if let Some(revision) = expected_revision {
                let (scope, state) = veliqo::content_plan::apply_snapshot_delta(
                    &store, &root, &options, revision, &changed,
                )?;
                println!(
                    "Updated snapshot, possibly stale: {} files, revision {}",
                    state.members, state.revision
                );
                scope
            } else if snapshot {
                let (scope, state) = veliqo::content_plan::open_snapshot(&store, &root, &options)?;
                println!(
                    "Stored snapshot, possibly stale: {} files, revision {}",
                    state.members, state.revision
                );
                scope
            } else {
                let plan = veliqo::content_plan::refresh(&store, &root, &options)?;
                println!(
                    "{:?}: {} files, {} changed paths, revision {}",
                    plan.kind, plan.state.members, plan.changed_paths, plan.state.revision
                );
                plan.scope
            };
            if list {
                let mut candidates = 0u64;
                store.visit_plan_candidates(scope, |_, _, member| {
                    candidates += 1;
                    println!("{}", member.path.display());
                    Ok(())
                })?;
                println!("{candidates} candidate paths");
            }
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("content plan error: {error}");
            std::process::exit(2);
        }
        return;
    }
    if matches!(&args.command, Some(Command::Db { .. }))
        && let Some(Command::Db { action }) = args.command.take()
    {
        if let Err(error) = veliqo_cli::db::run(action) {
            eprintln!("db error: {error}");
            std::process::exit(2);
        }
        return;
    }
    if let Some(Command::Runtime { action }) = args.command.take() {
        #[cfg(unix)]
        unsafe {
            libc::signal(libc::SIGINT, interrupt as *const () as libc::sighandler_t);
            libc::signal(libc::SIGTERM, interrupt as *const () as libc::sighandler_t);
        }
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(interrupt), 1);
        }
        if let Err(error) = runtime_command(action) {
            eprintln!("runtime error: {error}");
            std::process::exit(2);
        }
        return;
    }
    if args.recover {
        std::process::exit(run_recover(&args.paths, &args.exclude, args.apply));
    }
    if args.history {
        let journal = veliqo::persistence::JsonlJournal::platform_default();
        let result = veliqo::persistence::history(&journal).and_then(|runs| {
            let mut out = io::stdout().lock();
            write_history(&mut out, &runs)
        });
        if let Err(error) = result {
            eprintln!("error reading run history: {error}");
            std::process::exit(2);
        }
        return;
    }
    #[cfg(unix)]
    // The handler only performs a lock-free atomic store.
    unsafe {
        libc::signal(libc::SIGINT, interrupt as *const () as libc::sighandler_t);
    }
    #[cfg(windows)]
    // The handler only updates an atomic flag. The default handler handles a second interrupt.
    if unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(interrupt), 1) }
        == 0
    {
        eprintln!(
            "warning: could not register console interrupt handler: {}",
            std::io::Error::last_os_error()
        );
    }
    let mut config = OptimizeConfig {
        paths: args.paths,
        dry_run: args.dry_run,
        dedupe: !args.no_dedupe,
        partial_dedupe: args.partial_dedupe,
        deoptimize: args.deoptimize,
        algorithm: args.algorithm.into(),
        excludes: args.exclude,
        threads: args.threads,
        durable: args.durable,
        use_cache: !args.no_cache,
        index_path: args.index,
        index_memory_kib: args.index_memory.map(|mib| mib.saturating_mul(1024)),
        index_max_bytes: args.index_max_bytes,
        verbose: args.verbose,
        policy_path: args.config,
        ..OptimizeConfig::default()
    }
    .with_profile(args.profile.into());
    if let Some(seconds) = args.cooldown_seconds {
        config.efficiency.cooldown_seconds = seconds;
    }
    config.efficiency.max_compression_payload_bytes = args.max_compression_payload;
    if let Some(bytes) = args.hash_memory {
        config.efficiency.hash_memory_bytes = bytes;
    }
    if let Some(reads) = args.hash_reads {
        config.efficiency.hash_read_concurrency = reads;
    }
    if let (Some(smartctl), Some(device)) = (args.smartctl, args.endurance_device) {
        config.efficiency.endurance = Some(veliqo::domain::optimization::EndurancePolicy {
            smartctl,
            device,
            max_percentage_used: args.max_percentage_used.unwrap_or(90),
        });
    }
    config.compress &= !args.no_compress;
    if config.deoptimize {
        // Materializing and optimizing the same files in one run would fight
        // over the result, so deoptimization runs alone.
        config.dedupe = false;
        config.compress = false;
    }
    if let Some(size) = args.min_size {
        config.min_size = size;
    }
    if let Some(saving) = args.min_saving {
        config.min_saving_percent = saving;
    }
    if let Some(overhead) = args.max_read_overhead {
        config.max_read_overhead_percent = Some(overhead);
    }
    if args.watch {
        let defaults = WatchOptions::default();
        let options = WatchOptions {
            full_scan_interval: args
                .watch_interval
                .map(Duration::from_secs)
                .unwrap_or(defaults.full_scan_interval),
            min_free_bytes: args.watch_min_free.unwrap_or(defaults.min_free_bytes),
            ..defaults
        };
        let mut out = io::stdout().lock();
        let result = Optimizer::new().watch(
            &config,
            &options,
            &CancellationToken::new(),
            |event| match event {
                WatchEvent::Completed(report) => {
                    if args.json {
                        writeln!(out, "{}", report.to_json())?;
                    } else {
                        write_report(&mut out, &report)?;
                    }
                    out.flush()
                }
                WatchEvent::Paused(reason) => {
                    eprintln!("watch paused: {reason}");
                    Ok(())
                }
                WatchEvent::Resumed => {
                    eprintln!("watch resumed");
                    Ok(())
                }
                WatchEvent::Warning(message) => {
                    eprintln!("watch warning: {message}");
                    Ok(())
                }
            },
        );
        if let Err(error) = result {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
        if veliqo::domain::interrupted() {
            std::process::exit(130);
        }
        return;
    }
    match with_progress(|| Optimizer::new().optimize(&config, &CancellationToken::new())) {
        Ok(report) => {
            if args.json {
                println!("{}", report.to_json());
            } else {
                if let Err(error) = write_report(&mut io::stdout().lock(), &report) {
                    eprintln!("error writing report: {error}");
                    std::process::exit(2);
                }
            }
            if report.interrupted {
                std::process::exit(130);
            }
        }
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(2);
        }
    }
}
