//! Append-only run journal and recovery of runs that never finished.
//!
//! The journal is a JSONL file with one [`JournalRecord`] per line, appended in
//! order. A run appends a [`JournalPhase::Started`] record before it touches
//! files and a [`JournalPhase::Finished`] record after it. A start record
//! without a following end record tells the next run that its predecessor was
//! interrupted or crashed.
//!
//! Mutation-capable backends also append one [`JournalPhase::Operation`] record
//! before and after each target they change. Run-level recovery and
//! per-operation recovery are kept apart: an unfinished run says only that the
//! process stopped, while an operation whose start has no matching end names
//! the file that may be half-changed. Recovery never modifies those files; it
//! reports them so a human or a later run can verify them.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use veliqo_domain::{JournalAction, JournalOperation, JournalOutcome, JournalPhase, JournalRecord};

/// Bounds memory when reading a damaged or unexpectedly large journal.
const MAX_JOURNAL_BYTES: u64 = 16 * 1024 * 1024;

/// Milliseconds since the Unix epoch, or 0 if the clock is set before it.
pub fn now_unix_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

/// Platform-default journal path, next to the incompressible-file cache.
pub fn default_journal_path() -> Option<PathBuf> {
    super::default_cache_path().map(|path| path.with_file_name("runs.jsonl"))
}

/// What reading the journal found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JournalScan {
    /// Journal records successfully decoded during the scan.
    pub records: Vec<JournalRecord>,
    /// Lines that were not valid journal records, such as a truncated write.
    pub corrupt_lines: u64,
}

/// One run summarized from the journal.
///
/// A run without an end record was interrupted or crashed (or its end record
/// was lost); it says nothing about the safety of the files it touched. The
/// operation counts are informational, not a recovery verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    /// Started unix, in milliseconds.
    pub started_unix_ms: u128,
    /// Finished unix, in milliseconds.
    pub finished_unix_ms: Option<u128>,
    /// Whether cancellation interrupted the run.
    pub interrupted: bool,
    /// Estimated change in free space; other volume activity can affect it.
    pub freed_estimated_bytes: u64,
    /// Number of operations with a start record.
    pub operations_started: u64,
    /// Number of operations with a terminal outcome.
    pub operations_settled: u64,
    /// Optional allocation observation for the run.
    pub allocation: Option<veliqo_domain::JournalAllocation>,
}

impl RunSummary {
    /// Whether the journal contains the end record of this run.
    pub fn is_complete(&self) -> bool {
        self.finished_unix_ms.is_some()
    }

    /// Recorded duration, or `None` for a run that never ended.
    pub fn duration_ms(&self) -> Option<u128> {
        self.finished_unix_ms
            .map(|finished| finished.saturating_sub(self.started_unix_ms))
    }
}

// Settlements must describe the same intent as their start record. A target
// can be reused by another run while an earlier operation is still open.
fn same_operation(started: &JournalOperation, settled: &JournalOperation) -> bool {
    started.action == settled.action
        && started.target == settled.target
        && started.source == settled.source
        && started.bytes == settled.bytes
        && started.identity == settled.identity
        && started.content_hash == settled.content_hash
}

impl JournalScan {
    /// Runs in journal order, pairing each start record with the next end
    /// record. Records are paired in order, so interleaved concurrent runs are
    /// only approximated. Operations outside a run are not attributed.
    pub fn runs(&self) -> Vec<RunSummary> {
        let mut summary = RunSummaries::default();
        for record in &self.records {
            summary.observe(record);
        }
        summary.runs
    }
}

#[derive(Default)]
struct RunSummaries {
    runs: Vec<RunSummary>,
    open: Option<usize>,
}

impl RunSummaries {
    fn observe(&mut self, record: &JournalRecord) {
        let runs = &mut self.runs;
        let open = &mut self.open;
        match record.phase {
            JournalPhase::Started => {
                runs.push(RunSummary {
                    started_unix_ms: record.timestamp_unix_ms,
                    finished_unix_ms: None,
                    interrupted: false,
                    freed_estimated_bytes: 0,
                    operations_started: 0,
                    operations_settled: 0,
                    allocation: None,
                });
                *open = Some(runs.len() - 1);
            }
            JournalPhase::Finished => {
                if let Some(index) = open.take()
                    && let Some(run) = runs.get_mut(index)
                {
                    run.finished_unix_ms = Some(record.timestamp_unix_ms);
                    run.interrupted = record.interrupted;
                    run.freed_estimated_bytes = record.freed_estimated_bytes;
                    run.allocation = record.allocation.clone();
                }
            }
            JournalPhase::Operation => {
                let Some(run) = open.and_then(|index| runs.get_mut(index)) else {
                    return;
                };
                match record.operation.as_ref().map(|operation| operation.outcome) {
                    Some(JournalOutcome::Started) => run.operations_started += 1,
                    Some(JournalOutcome::Completed | JournalOutcome::Failed) => {
                        run.operations_settled += 1;
                    }
                    None => {}
                }
            }
        }
    }
}

impl JournalScan {
    /// The start record of the last run that never finished.
    ///
    /// Records are paired in order, so a journal shared by concurrent runs can
    /// only approximate which run did not finish. Operation records never
    /// count as a run end.
    pub fn unfinished(&self) -> Option<&JournalRecord> {
        let mut pending = None;
        for record in &self.records {
            match record.phase {
                JournalPhase::Started => pending = Some(record),
                JournalPhase::Finished => pending = None,
                JournalPhase::Operation => {}
            }
        }
        pending
    }

    /// Operations that were started but never completed or failed.
    ///
    /// Starts and ends are paired by their full recorded intent, so an
    /// interrupted operation is reported even when later operations finished.
    pub fn in_flight(&self) -> Vec<&JournalOperation> {
        let mut open: Vec<&JournalOperation> = Vec::new();
        for operation in self
            .records
            .iter()
            .filter_map(|record| record.operation.as_ref())
        {
            match operation.outcome {
                JournalOutcome::Started => open.push(operation),
                JournalOutcome::Completed | JournalOutcome::Failed => {
                    let settled = open
                        .iter()
                        .rposition(|pending| same_operation(pending, operation));
                    if let Some(position) = settled {
                        open.remove(position);
                    }
                }
            }
        }
        open
    }
}

/// What a journal says about interrupted work, without changing any file.
///
/// `unfinished_run` is run-level interruption detection: the process that
/// wrote the start record never wrote its end. `in_flight` is actual
/// per-operation recovery information: these targets may be half-changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Run record without a matching completion record, if any.
    pub unfinished_run: Option<JournalRecord>,
    /// Operations without a settled outcome.
    pub in_flight: Vec<JournalOperation>,
    /// Number of journal lines that could not be parsed.
    pub corrupt_lines: u64,
}

impl Recovery {
    /// Reads the journal and summarizes interrupted work.
    pub fn inspect(journal: &impl RunJournal) -> io::Result<Self> {
        journal.recovery()
    }

    fn from_scan(scan: JournalScan) -> Self {
        Self {
            unfinished_run: scan.unfinished().cloned(),
            in_flight: scan.in_flight().into_iter().cloned().collect(),
            corrupt_lines: scan.corrupt_lines,
        }
    }

    fn observe(&mut self, record: &JournalRecord) {
        match record.phase {
            JournalPhase::Started => self.unfinished_run = Some(record.clone()),
            JournalPhase::Finished => self.unfinished_run = None,
            JournalPhase::Operation => {}
        }
        if let Some(operation) = &record.operation {
            match operation.outcome {
                JournalOutcome::Started => self.in_flight.push(operation.clone()),
                JournalOutcome::Completed | JournalOutcome::Failed => {
                    if let Some(position) = self
                        .in_flight
                        .iter()
                        .rposition(|pending| same_operation(pending, operation))
                    {
                        self.in_flight.remove(position);
                    }
                }
            }
        }
    }

    /// Whether the journal reports no interrupted work.
    pub fn is_clean(&self) -> bool {
        self.unfinished_run.is_none() && self.in_flight.is_empty() && self.corrupt_lines == 0
    }

    fn action(action: JournalAction) -> &'static str {
        match action {
            JournalAction::Deduplicate => "deduplication",
            JournalAction::Compress => "compression",
            JournalAction::Decompress => "decompression",
        }
    }
}

impl fmt::Display for Recovery {
    /// One line per finding. Each line is a warning, not an instruction to
    /// delete or rewrite the named file.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(record) = &self.unfinished_run {
            writeln!(
                formatter,
                "a previous run from {} did not finish; review the files it touched",
                record.timestamp_unix_ms
            )?;
        }
        for operation in &self.in_flight {
            writeln!(
                formatter,
                "{} of {} was interrupted before it settled; verify the file before using it",
                Self::action(operation.action),
                operation.target
            )?;
        }
        if self.corrupt_lines > 0 {
            writeln!(
                formatter,
                "{} journal lines were unreadable",
                self.corrupt_lines
            )?;
        }
        Ok(())
    }
}

/// Reads the recorded runs of a journal, oldest first.
pub fn history(journal: &impl RunJournal) -> io::Result<Vec<RunSummary>> {
    journal.summaries()
}

/// Prints [`Recovery`] findings to standard error, never failing the caller.
pub fn warn_unfinished(journal: &impl RunJournal) {
    match Recovery::inspect(journal) {
        Ok(recovery) => {
            for warning in recovery.to_string().lines() {
                eprintln!("warning: {warning}");
            }
        }
        Err(error) => eprintln!("warning: cannot read the run journal: {error}"),
    }
}

/// Typed persistence contract for the run journal.
pub trait RunJournal {
    /// Appends one record.
    fn record(&self, record: &JournalRecord) -> io::Result<()>;
    /// Reads every record, reporting corrupted lines separately.
    fn scan(&self) -> io::Result<JournalScan>;
    /// Summarize interrupted operations without requiring a full record list.
    fn recovery(&self) -> io::Result<Recovery> {
        Ok(Recovery::from_scan(self.scan()?))
    }
    /// Summarize runs in journal order.
    fn summaries(&self) -> io::Result<Vec<RunSummary>> {
        Ok(self.scan()?.runs())
    }
    /// The start record of a run that never finished.
    fn unfinished(&self) -> io::Result<Option<JournalRecord>> {
        Ok(self.scan()?.unfinished().cloned())
    }
}

/// Opt-in fault injection for [`JsonlJournal`], used by tests to simulate
/// interrupted writes (partial record) and failed synchronization.
///
/// Each fault triggers at most once per journal instance, so one test can
/// arm it for a single record.
#[derive(Debug, Default)]
pub struct FaultConfig {
    partial_record: bool,
    failed_sync: bool,
    used_partial: std::sync::atomic::AtomicBool,
    used_sync: std::sync::atomic::AtomicBool,
}

impl Clone for FaultConfig {
    fn clone(&self) -> Self {
        Self {
            partial_record: self.partial_record,
            failed_sync: self.failed_sync,
            used_partial: std::sync::atomic::AtomicBool::new(
                self.used_partial.load(std::sync::atomic::Ordering::Relaxed),
            ),
            used_sync: std::sync::atomic::AtomicBool::new(
                self.used_sync.load(std::sync::atomic::Ordering::Relaxed),
            ),
        }
    }
}

impl FaultConfig {
    /// Configure whether the fault injector simulates a partial journal record.
    pub fn partial_record(self, enabled: bool) -> Self {
        Self {
            partial_record: enabled,
            ..self
        }
    }

    /// Configure whether the fault injector simulates a sync failure.
    pub fn failed_sync(self, enabled: bool) -> Self {
        Self {
            failed_sync: enabled,
            ..self
        }
    }
}

/// A [`RunJournal`] stored as one JSON object per line.
#[derive(Clone, Debug)]
pub struct JsonlJournal {
    path: Option<PathBuf>,
    faults: FaultConfig,
}

impl JsonlJournal {
    /// Stream the journal without retaining its entire history. Only requested
    /// paths in the cooldown window are returned. Invalid records fail closed.
    pub fn recent_mutations(
        &self,
        targets: &std::collections::HashSet<String>,
        now_ms: u128,
        cooldown_seconds: u64,
    ) -> io::Result<std::collections::HashMap<String, u128>> {
        let mut recent = std::collections::HashMap::<String, u128>::new();
        let Some(path) = &self.path else {
            return Ok(recent);
        };
        let file = match open_read(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(recent),
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "journal is not a regular file",
            ));
        }
        const MAX_RECORD_BYTES: u64 = 1024 * 1024;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            let count =
                Read::take(&mut reader, MAX_RECORD_BYTES + 1).read_until(b'\n', &mut line)?;
            if count == 0 {
                break;
            }
            if count as u64 > MAX_RECORD_BYTES || line.last() != Some(&b'\n') {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "oversized or incomplete journal record",
                ));
            }
            if blank(&line) {
                continue;
            }
            let record: JournalRecord = serde_json::from_slice(&line)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if record.schema_version != veliqo_domain::SCHEMA_VERSION {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported journal schema",
                ));
            }
            if now_ms.saturating_sub(record.timestamp_unix_ms)
                >= u128::from(cooldown_seconds) * 1000
            {
                continue;
            }
            if let Some(operation) = record.operation
                && matches!(
                    operation.outcome,
                    JournalOutcome::Started | JournalOutcome::Completed
                )
                && targets.contains(&operation.target)
            {
                recent
                    .entry(operation.target)
                    .and_modify(|time| *time = (*time).max(record.timestamp_unix_ms))
                    .or_insert(record.timestamp_unix_ms);
            }
        }
        Ok(recent)
    }

    /// A journal at `path`, or one that keeps nothing when it is `None`.
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            faults: FaultConfig::default(),
        }
    }

    /// A journal at `path` with fault injection enabled.
    pub fn with_faults(mut self, partial_record: bool, failed_sync: bool) -> Self {
        self.faults = FaultConfig {
            partial_record,
            failed_sync,
            ..FaultConfig::default()
        };
        self
    }

    /// The journal at the platform-default location.
    pub fn platform_default() -> Self {
        Self::new(default_journal_path())
    }

    /// Resolve a journal for a mutation-capable run. An absent location must
    /// never silently disable recovery records.
    pub fn required_default() -> io::Result<Self> {
        default_journal_path()
            .map(|path| Self::new(Some(path)))
            .ok_or_else(|| io::Error::other("journal location unavailable"))
    }
}

impl RunJournal for JsonlJournal {
    fn record(&self, record: &JournalRecord) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut line = serde_json::to_vec(record)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        line.push(b'\n');
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Whether the journal file already existed decides if its parent
        // directory must be synced after this append (a new directory
        // entry is not durable until the directory is).
        let existed_before = fs::symlink_metadata(path).is_ok();
        if self.faults.partial_record
            && !self
                .faults
                .used_partial
                .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            // Simulate an interrupted write: only part of the line reaches
            // the file, so the journal has a truncated, unreadable record.
            let mut file = open_append(path)?;
            let _guard = lock_file(&file, true)?;
            let cut = line.len() / 2;
            if cut > 0 {
                file.write_all(&line[..cut])?;
            }
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "simulated interrupted write (disk full)",
            ));
        }
        let mut file = open_append(path)?;
        // Serialize writers (threads and processes) so two appends can
        // never interleave within a line: the lock is held across the
        // torn-line check, the write and the sync.
        let _guard = lock_file(&file, true)?;
        terminate_torn_line(&mut file)?;
        file.write_all(&line)?;
        if self.faults.failed_sync
            && !self
                .faults
                .used_sync
                .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            // The record reached the file, but the synchronization failed,
            // so its durability is not established.
            return Err(io::Error::other("simulated failed synchronization"));
        }
        file.sync_data()?;
        if !existed_before {
            sync_parent_directory(path)?;
        }
        Ok(())
    }

    fn scan(&self) -> io::Result<JournalScan> {
        let Some(path) = &self.path else {
            return Ok(JournalScan::default());
        };
        let file = match open_read(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(JournalScan::default());
            }
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "journal is not a regular file",
            ));
        }
        // Shared lock: never observe a half-appended line from a writer
        // that holds the exclusive lock.
        let read_file = file.try_clone()?;
        let _guard = lock_file(&file, false)?;
        read_scan(read_file)
    }

    fn recovery(&self) -> io::Result<Recovery> {
        let mut recovery = Recovery::default();
        recovery.corrupt_lines = visit_records(self.path.as_deref(), |record| {
            recovery.observe(record);
        })?;
        Ok(recovery)
    }

    fn summaries(&self) -> io::Result<Vec<RunSummary>> {
        let mut summary = RunSummaries::default();
        visit_records(self.path.as_deref(), |record| summary.observe(record))?;
        Ok(summary.runs)
    }
}

/// A line with no content: every byte is whitespace, including the ASCII
/// control characters that `str::trim` and `u8::is_ascii_whitespace` disagree
/// on (vertical tab). Both readers must classify blank lines identically.
fn blank(line: &[u8]) -> bool {
    line.iter()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c))
}

/// Stream long journals while bounding memory for each individual record.
fn visit_records(path: Option<&Path>, mut visit: impl FnMut(&JournalRecord)) -> io::Result<u64> {
    let Some(path) = path else { return Ok(0) };
    let file = match open_read(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "journal is not a regular file",
        ));
    }
    const MAX_RECORD_BYTES: u64 = 1024 * 1024;
    // Keep a shared lock while streaming, just as the collected scan does.
    // Otherwise a concurrent writer can expose a partial record to recovery.
    let read_file = file.try_clone()?;
    let _guard = lock_file(&file, false)?;
    let mut reader = BufReader::new(read_file);
    let mut line = Vec::new();
    let mut corrupt = 0u64;
    loop {
        line.clear();
        let count = Read::take(&mut reader, MAX_RECORD_BYTES + 1).read_until(b'\n', &mut line)?;
        if count == 0 {
            break;
        }
        if count as u64 > MAX_RECORD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "journal record exceeds size limit",
            ));
        }
        if blank(&line) {
            continue;
        }
        match serde_json::from_slice::<JournalRecord>(&line) {
            Ok(record) if record.schema_version == veliqo_domain::SCHEMA_VERSION => visit(&record),
            _ => corrupt = corrupt.saturating_add(1),
        }
    }
    Ok(corrupt)
}

/// Advisory lock on an open journal file, released on drop. Serializes
/// writers across threads and processes so concurrent appends cannot
/// interleave within a record. No-op on non-Unix targets, where the
/// platform file locking differs and no flock is available here.
#[cfg(unix)]
type LockFd = std::os::unix::io::RawFd;

/// The guard must be dropped before the locked file is closed (it is
/// declared after the file at every call site, so drop order ensures
/// this); closing the descriptor would release the lock regardless.
struct FileLock {
    #[cfg(unix)]
    fd: LockFd,
    #[cfg(windows)]
    handle: std::os::windows::io::RawHandle,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // Best effort: closing the descriptor releases the lock too.
            // SAFETY: self.fd is an open descriptor owned by this guard, and
            // LOCK_UN has no other preconditions.
            let _ = unsafe { libc::flock(self.fd, libc::LOCK_UN) };
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
            // The handle remains open until this guard is dropped. Unlock the
            // same one-byte range acquired by lock_file.
            // SAFETY: OVERLAPPED is a plain C struct; zero is a valid value.
            let mut overlapped = unsafe { std::mem::zeroed() };
            // SAFETY: the handle is open for this guard's lifetime and the
            // overlapped range matches the one acquired by lock_file.
            let _ = unsafe { UnlockFileEx(self.handle, 0, 1, 0, &mut overlapped) };
        }
    }
}

fn lock_file(file: &File, exclusive: bool) -> io::Result<FileLock> {
    #[cfg(unix)]
    let fd = {
        use std::os::unix::io::AsRawFd;
        let operation = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        };
        loop {
            // SAFETY: as_raw_fd borrows a live descriptor from file for the
            // duration of the call, and operation is LOCK_SH or LOCK_EX.
            let rc = unsafe { libc::flock(file.as_raw_fd(), operation) };
            if rc == 0 {
                break file.as_raw_fd();
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    };
    #[cfg(windows)]
    let handle = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LockFileEx};
        let handle = file.as_raw_handle();
        let mut overlapped = unsafe { std::mem::zeroed() };
        let flags = if exclusive {
            LOCKFILE_EXCLUSIVE_LOCK
        } else {
            0
        };
        // The synchronous file handle remains open while the guard is held.
        if unsafe { LockFileEx(handle, flags, 0, 1, 0, &mut overlapped) } == 0 {
            return Err(io::Error::last_os_error());
        }
        handle
    };
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, exclusive);
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file locking is unavailable",
        ));
    }
    Ok(FileLock {
        #[cfg(unix)]
        fd,
        #[cfg(windows)]
        handle,
    })
}

/// Syncs a directory so a newly created entry in it is durable.
pub(crate) fn sync_directory(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let file = File::open(dir)?;
        file.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

fn sync_parent_directory(path: &Path) -> io::Result<()> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => sync_directory(parent),
        _ => sync_directory(Path::new(".")),
    }
}

fn open_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    // Readable so a torn final line can be detected (see
    // `terminate_torn_line`); appends still always land at the end.
    options.create(true).append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    options.open(path)
}

/// A torn (interrupted) write leaves a final line without its newline.
/// Terminate such a fragment so the next record starts on its own line
/// and stays readable instead of being glued to the fragment and lost.
fn terminate_torn_line(file: &mut File) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    if file.metadata()?.len() == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    if last[0] != b'\n' {
        file.write_all(b"\n")?;
    }
    Ok(())
}

fn open_read(path: &Path) -> io::Result<File> {
    // Windows cannot open a directory as a file, so reject it before opening
    // to report the same invalid-data error on every platform.
    if fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "journal is not a regular file",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    options.open(path)
}

fn read_scan(file: File) -> io::Result<JournalScan> {
    let mut scan = JournalScan::default();
    let mut reader = BufReader::new(file.take(MAX_JOURNAL_BYTES + 1));
    let mut line = String::new();
    let mut total = 0u64;
    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > MAX_JOURNAL_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "journal exceeds size limit",
            ));
        }
        if blank(line.as_bytes()) {
            continue;
        }
        match serde_json::from_str::<JournalRecord>(line.trim()) {
            Ok(record) if record.schema_version == veliqo_domain::SCHEMA_VERSION => {
                scan.records.push(record);
            }
            // Foreign schema versions and corrupted or truncated lines are
            // counted, not trusted, and never fatal.
            Ok(_) | Err(_) => scan.corrupt_lines += 1,
        }
    }
    Ok(scan)
}

#[cfg(test)]
#[path = "journal_tests.rs"]
mod tests;
