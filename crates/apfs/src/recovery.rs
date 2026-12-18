//! Crash recovery for interrupted compression, deduplication and
//! materialization.
//!
//! The journal records an operation as started (with the target's
//! identity at that moment) before the mutation and settles it after.
//! If the process died between the two records, the operation may or
//! may not have taken effect. [`recover`] inspects the journal and a
//! fresh scan without mutating anything, and classifies each in-flight
//! operation:
//!
//! - [`Action::Retry`]: the target still has the identity recorded at
//!   operation start, so the operation demonstrably never replaced it;
//!   a later run may redo it.
//! - [`Action::Complete`]: the target's identity changed and it is in
//!   the operation's end state (compressed for compression, a pure
//!   clone for deduplication, plain and unshared for materialization),
//!   so the mutation is already in place and may be settled.
//! - [`Action::Blocked`]: completion cannot be established — the
//!   target is missing, was changed by someone else, is not in the
//!   scanned paths, or the journal record carries no identity. The
//!   target is left exactly as found.
//!
//! Recovery is read-only and idempotent: repeated calls report the
//! same findings. Ambiguous recovery artifacts (orphaned temporary
//! files, files kept by a failed replacement) are reported, never
//! deleted. This distinguishes process-crash recovery, which is what
//! the tests exercise, from power loss: after power loss a journal
//! record that was synced but whose fsync was not may be absent, which
//! is why classification never trusts the absence of a record, only
//! the identity and state of the target itself.

use crate::scan::{File, Scan};
use std::collections::BTreeSet;
use std::path::PathBuf;
use veliqo_domain::{
    JournalAction, JournalIdentity, JournalOperation, JournalOutcome, JournalRecord,
};
use veliqo_persistence::{Recovery, RunJournal};
use veliqo_policy::efficiency::Rates;

/// What recovery could establish about an in-flight operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The operation never took effect; it may be redone.
    Retry,
    /// The target is already in the operation's end state.
    Complete,
    /// The target is missing or changed; completion cannot be established.
    Blocked,
}

impl std::fmt::Display for Action {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Retry => write!(formatter, "retry"),
            Self::Complete => write!(formatter, "complete"),
            Self::Blocked => write!(formatter, "blocked"),
        }
    }
}

/// One in-flight operation with its recovery classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The started operation that has no settlement.
    pub operation: JournalOperation,
    /// Recovery action identified for this journal finding.
    pub action: Action,
    /// Human-readable explanation of the classification.
    pub detail: String,
}

impl std::fmt::Display for Finding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}: {:?} of {} was interrupted; {}",
            self.action, self.operation.action, self.operation.target, self.detail
        )
    }
}

/// The result of inspecting the journal and classifying in-flight work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Findings for the in-flight operations, in journal order.
    pub findings: Vec<Finding>,
    /// The run whose start record has no end record, if any.
    pub unfinished_run: Option<JournalRecord>,
    /// Lines that were not readable records (truncated or foreign).
    pub corrupt_lines: u64,
    /// Ambiguous recovery artifacts in the scanned directories, such as
    /// orphaned temporary files and files kept by a failed replacement.
    /// Reported only; recovery never deletes them.
    pub artifacts: Vec<PathBuf>,
    /// Set when the journal itself could not be read at all. Fail-closed:
    /// with no readable journal, no operation can be classified.
    pub journal_error: Option<String>,
}

impl RecoveryReport {
    /// Whether any finding is blocked by an unestablished completion.
    pub fn has_blocked(&self) -> bool {
        self.findings.iter().any(|f| f.action == Action::Blocked)
    }

    /// Whether recovery found nothing that needs attention.
    pub fn is_clean(&self) -> bool {
        self.journal_error.is_none()
            && self.unfinished_run.is_none()
            && self.corrupt_lines == 0
            && self.artifacts.is_empty()
            && self.findings.is_empty()
    }
}

/// Inspects `journal` against the fresh `scan` and classifies every
/// in-flight operation. Read-only and repeatable.
pub fn recover(scan: &Scan, journal: &impl RunJournal) -> RecoveryReport {
    let recovery = match Recovery::inspect(journal) {
        Ok(recovery) => recovery,
        Err(error) => {
            return RecoveryReport {
                journal_error: Some(error.to_string()),
                ..RecoveryReport::default()
            };
        }
    };
    let findings = recovery
        .in_flight
        .iter()
        .map(|operation| classify(scan, operation))
        .collect();
    RecoveryReport {
        findings,
        unfinished_run: recovery.unfinished_run.clone(),
        corrupt_lines: recovery.corrupt_lines,
        artifacts: collect_artifacts(scan),
        journal_error: None,
    }
}

/// What an [`apply_recovery`] call did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ApplyOutcome {
    /// Targets whose interrupted operation was settled `Completed`.
    pub settled_completed: Vec<String>,
    /// Targets whose interrupted operation was settled `Failed` after a
    /// recovery action was attempted and did not succeed.
    pub settled_failed: Vec<String>,
    /// Failures that stopped or skipped actions. Fail-closed: on the
    /// first journal failure no further actions are attempted.
    pub errors: Vec<String>,
}

const RECOVERY_SETTINGS: crate::compress::Settings = crate::compress::Settings {
    algorithm: crate::compress::Algorithm::Auto,
    dry_run: false,
    min_saving: 0.0,
    durable: true,
    max_read_overhead_percent: None,
};

/// Executes recovery actions for every unambiguously classified
/// in-flight operation, then settles it in the journal:
///
/// - `Complete` findings are re-verified live (identity changed, end
///   state, size/mtime and recorded content hash) and settled
///   `Completed` without touching the file again.
/// - `Retry` findings are re-executed from the recorded identity
///   (re-validated live before any mutation) and settled according to
///   the outcome.
/// - `Blocked` findings are never acted on.
///
/// Idempotent: settled operations leave the in-flight set, so a second
/// call settles nothing. The first journal failure stops all further
/// actions. Ambiguous artifacts are still never deleted.
pub fn apply_recovery(scan: &Scan, journal: &impl RunJournal) -> (RecoveryReport, ApplyOutcome) {
    apply_recovery_with_rates(scan, journal, Rates::default())
}

/// `apply_recovery` with explicit efficiency rates, so tests can pin the cost
/// policy instead of depending on elapsed worker time on the host.
#[doc(hidden)]
pub fn apply_recovery_with_rates(
    scan: &Scan,
    journal: &impl RunJournal,
    rates: Rates,
) -> (RecoveryReport, ApplyOutcome) {
    let report = recover(scan, journal);
    let mut outcome = ApplyOutcome::default();
    if let Some(error) = &report.journal_error {
        outcome
            .errors
            .push(format!("journal unreadable, no actions taken: {error}"));
        return (report, outcome);
    }
    if report.corrupt_lines != 0 {
        outcome.errors.push(format!(
            "journal contains {} unreadable lines, no actions taken",
            report.corrupt_lines
        ));
        return (report, outcome);
    }
    let touched = crate::replace::TouchedDirs::new();
    let settle = |operation: &JournalOperation,
                  settled: JournalOutcome,
                  outcome: &mut ApplyOutcome|
     -> bool {
        let record = JournalRecord::operation(
            veliqo_persistence::now_unix_ms(),
            JournalOperation {
                outcome: settled,
                ..operation.clone()
            },
        );
        match journal.record(&record) {
            Ok(()) => {
                match settled {
                    JournalOutcome::Completed => {
                        outcome.settled_completed.push(operation.target.clone())
                    }
                    _ => outcome.settled_failed.push(operation.target.clone()),
                }
                true
            }
            Err(error) => {
                outcome.errors.push(format!(
                    "settling {} failed, stopping recovery actions: {error}",
                    operation.target
                ));
                false
            }
        }
    };
    for finding in &report.findings {
        match finding.action {
            Action::Blocked => {}
            Action::Complete => match verify_complete_live(scan, &touched, finding) {
                Ok(true) => {
                    if !settle(&finding.operation, JournalOutcome::Completed, &mut outcome) {
                        break;
                    }
                }
                Ok(false) => outcome.errors.push(format!(
                    "complete re-verification failed for {}; left unsettled",
                    finding.operation.target
                )),
                Err(error) => outcome.errors.push(format!(
                    "complete re-verification of {} failed: {error}; left unsettled",
                    finding.operation.target
                )),
            },
            Action::Retry => {
                let result = execute_retry(scan, &touched, &finding.operation, rates);
                if result.as_ref().is_err_and(crate::replace::is_uncertain) {
                    outcome.errors.push(format!(
                        "retry of {} requires recovery; journal entry left open",
                        finding.operation.target
                    ));
                    break;
                }
                let settled = if result.is_ok() {
                    JournalOutcome::Completed
                } else {
                    JournalOutcome::Failed
                };
                if let Err(error) = &result {
                    outcome.errors.push(format!(
                        "retry of {} failed: {error}",
                        finding.operation.target
                    ));
                }
                if !settle(&finding.operation, settled, &mut outcome) {
                    break;
                }
            }
        }
    }
    for failure in touched.restore_checked(&scan.dirs) {
        outcome.errors.push(failure.to_string());
    }
    (report, outcome)
}

/// The journal identity of an open file, read live from its descriptor.
fn live_identity(fd: &std::os::fd::OwnedFd) -> std::io::Result<JournalIdentity> {
    use std::os::fd::AsRawFd;
    let raw = fd.as_raw_fd();
    let st = crate::sys::fstat(raw)?;
    Ok(JournalIdentity {
        dev: st.st_dev as u32,
        ino: st.st_ino,
        size: st.st_size.max(0) as u64,
        ctime_sec: crate::sys::ctime_of(&st).sec,
        ctime_nsec: crate::sys::ctime_of(&st).nsec,
        mtime_sec: crate::sys::mtime_of(&st).sec,
        mtime_nsec: crate::sys::mtime_of(&st).nsec,
        generation: crate::sys::gen_count(raw)?,
    })
}

/// Re-verifies a `Complete` classification against the live file:
/// identity must still differ from the recorded one, the end state
/// must hold on the descriptor, and size/mtime/content-hash
/// postconditions must still match.
fn verify_complete_live(
    scan: &Scan,
    touched: &crate::replace::TouchedDirs,
    finding: &Finding,
) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    let operation = &finding.operation;
    let Some(expected) = operation.identity else {
        return Ok(false);
    };
    let Some(target) = resolve_target(scan, &operation.target) else {
        return Ok(false);
    };
    let dir = crate::replace::DirFd::open(&scan.dirs, target.dir, touched)?;
    let fd = dir.open_file(&target.name)?;
    let live = live_identity(&fd)?;
    if live == expected
        || live.size != expected.size
        || live.mtime_sec != expected.mtime_sec
        || live.mtime_nsec != expected.mtime_nsec
    {
        return Ok(false);
    }
    let raw = fd.as_raw_fd();
    let st = crate::sys::fstat(raw)?;
    let compressed = st.st_flags & libc::UF_COMPRESSED != 0;
    let attrs = crate::sys::fd_file_attrs(raw)?;
    let end_state = match operation.action {
        JournalAction::Compress => compressed,
        JournalAction::Decompress => {
            !compressed && attrs.alloc > 0 && attrs.private_size == attrs.alloc
        }
        JournalAction::Deduplicate => attrs.alloc > 0 && attrs.private_size == 0,
    };
    if !end_state {
        return Ok(false);
    }
    let Some(recorded) = &operation.content_hash else {
        return Ok(false);
    };
    {
        let actual = content_hash_of_fd(&fd, live.size)?;
        if &actual != recorded {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Re-executes one `Retry` operation. The recorded identity is
/// re-validated live first; every primitive re-validates again before
/// its swap, so a target changed since classification fails safe.
fn execute_retry(
    scan: &Scan,
    touched: &crate::replace::TouchedDirs,
    operation: &JournalOperation,
    rates: Rates,
) -> std::io::Result<()> {
    let expected = operation.identity.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "retry without a recorded identity",
        )
    })?;
    let target = resolve_target(scan, &operation.target)
        .ok_or_else(crate::replace::changed)?
        .clone();
    let dir = crate::replace::DirFd::open(&scan.dirs, target.dir, touched)?;
    let orig = dir.open_file(&target.name)?;
    if live_identity(&orig)? != expected {
        return Err(crate::replace::changed());
    }
    if operation.action == JournalAction::Deduplicate {
        let actual = content_hash_of_fd(&orig, expected.size)?;
        if operation.content_hash.as_deref() != Some(actual.as_str()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "content changed since the operation started; refusing to redo it",
            ));
        }
        if live_identity(&orig)? != expected {
            return Err(crate::replace::changed());
        }
    }
    drop(orig);
    match operation.action {
        JournalAction::Compress => {
            let submitted = std::sync::atomic::AtomicU64::new(0);
            match crate::compress::prepare_with_policy(
                &dir,
                &target,
                &RECOVERY_SETTINGS,
                rates,
                &submitted,
            )? {
                crate::compress::Outcome::Compressed {
                    prepared: Some(prepared),
                    ..
                } => {
                    verify_recorded_hash(operation, prepared.content_hash)?;
                    let (replaced, _) = prepared.commit(&target, false)?;
                    report_kept(&replaced);
                    Ok(())
                }
                _ => Err(std::io::Error::other(
                    "compression did not produce a replacement during recovery",
                )),
            }
        }
        JournalAction::Decompress => {
            match crate::compress::prepare_materialization(
                &dir,
                &target,
                &RECOVERY_SETTINGS,
                &|| false,
            )? {
                crate::compress::MaterializeOutcome::Materialized {
                    prepared: Some(prepared),
                    ..
                } => {
                    verify_recorded_hash(operation, prepared.content_hash)?;
                    let (replaced, _) = prepared.commit(&target, false)?;
                    report_kept(&replaced);
                    Ok(())
                }
                _ => Err(std::io::Error::other(
                    "materialization did not produce a replacement during recovery",
                )),
            }
        }
        JournalAction::Deduplicate => {
            // Prefer the recorded source, then every same-volume,
            // same-size candidate in scan order. `replace_with_clone`
            // byte-compares clone and target before swapping, so a
            // wrong candidate can never be installed.
            let mut candidates: Vec<&File> = scan
                .files
                .iter()
                .filter(|c| c.dev == target.dev && c.size == target.size && c.ino != target.ino)
                .collect();
            if let Some(source) = &operation.source {
                candidates.sort_by_key(|c| scan.path(c).to_str() != Some(source.as_str()));
            }
            try_dedupe_candidates(candidates, |candidate| {
                let source_dir = crate::replace::DirFd::open(&scan.dirs, candidate.dir, touched)?;
                let source_fd = source_dir.open_file(&candidate.name)?;
                let source_id = crate::replace::Identity::from(candidate);
                let cloned =
                    crate::dedupe::replace_with_clone(&source_fd, source_id, &dir, &target, false)?;
                report_kept(&cloned.replaced);
                Ok(())
            })
        }
    }
}

fn try_dedupe_candidates<T>(
    candidates: impl IntoIterator<Item = T>,
    mut attempt: impl FnMut(T) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut last_error = None;
    for candidate in candidates {
        match attempt(candidate) {
            Ok(()) => return Ok(()),
            // A swap might already have occurred. Trying another source can
            // conceal the uncertainty and mutate the target a second time.
            Err(error) if crate::replace::is_uncertain(&error) => return Err(error),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no deduplication source candidate",
        )
    }))
}

fn verify_recorded_hash(
    operation: &JournalOperation,
    prepared_hash: [u8; 32],
) -> std::io::Result<()> {
    let recorded = operation.content_hash.as_ref().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "journal has no content hash",
        )
    })?;
    {
        let actual: String = prepared_hash.iter().map(|b| format!("{b:02x}")).collect();
        if &actual != recorded {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "content changed since the operation started; refusing to redo it",
            ));
        }
    }
    Ok(())
}

fn report_kept(replaced: &crate::replace::Replaced) {
    if let crate::replace::Replaced::KeptChanged(kept) = replaced {
        eprintln!(
            "warning: a file changed while it was replaced during recovery; the replaced file is kept as {}",
            kept.display()
        );
    }
}

/// The identity a scanned file has in journal terms.
fn journal_identity(f: &File) -> JournalIdentity {
    JournalIdentity {
        dev: f.dev,
        ino: f.ino,
        size: f.size,
        ctime_sec: f.ctime.sec,
        ctime_nsec: f.ctime.nsec,
        mtime_sec: f.mtime.sec,
        mtime_nsec: f.mtime.nsec,
        generation: f.generation,
    }
}

/// The single scanned file a journal target names, if it names one
/// unambiguously (by path, or by a unique file name).
fn resolve_target<'a>(scan: &'a Scan, target: &str) -> Option<&'a File> {
    let by_path = scan
        .files
        .iter()
        .filter(|f| scan.path(f).to_str() == Some(target))
        .collect::<Vec<_>>();
    match by_path.as_slice() {
        [only] => return Some(only),
        [_multiple, ..] => return None,
        [] => {}
    }
    let by_name = scan
        .files
        .iter()
        .filter(|f| &*f.name == std::ffi::OsStr::new(target))
        .collect::<Vec<_>>();
    match by_name.as_slice() {
        [only] => Some(only),
        _ => None,
    }
}

/// Whether `file` is in the state `action` aims to produce.
fn end_state_holds(action: JournalAction, file: &File) -> bool {
    match action {
        JournalAction::Compress => file.is_compressed(),
        JournalAction::Decompress => !file.is_compressed() && !file.may_share_blocks(),
        JournalAction::Deduplicate => file.is_pure_clone(),
    }
}

fn classify(scan: &Scan, operation: &JournalOperation) -> Finding {
    let finding = |action: Action, detail: String| Finding {
        operation: operation.clone(),
        action,
        detail,
    };
    let Some(expected) = operation.identity else {
        return finding(
            Action::Blocked,
            "the journal record carries no file identity, so completion cannot be established"
                .to_string(),
        );
    };
    if operation.content_hash.is_none() {
        return finding(
            Action::Blocked,
            "the journal record carries no content hash".to_string(),
        );
    }
    let Some(target) = resolve_target(scan, &operation.target) else {
        return finding(
            Action::Blocked,
            "target is missing from the scan (deleted, renamed, or outside the scanned paths)"
                .to_string(),
        );
    };
    let current = journal_identity(target);
    if current == expected {
        // A replacement creates a new inode; a descriptor write changes
        // ctime/generation. Equality proves the operation never
        // replaced this file.
        return finding(
            Action::Retry,
            format!(
                "target {} is unchanged since the operation started",
                operation.target
            ),
        );
    }
    if !end_state_holds(operation.action, target) {
        return finding(
            Action::Blocked,
            format!(
                "target {} changed but is not in the operation's end state; it may have been modified concurrently",
                operation.target
            ),
        );
    }
    // Changed identity alone is never proof of success. Completion also
    // requires the operation's postconditions on the new file: the
    // logical size and mtime the replacement was required to preserve,
    // and the BLAKE3 of the content recorded at operation start.
    if target.size != expected.size
        || target.mtime.sec != expected.mtime_sec
        || target.mtime.nsec != expected.mtime_nsec
    {
        return finding(
            Action::Blocked,
            format!(
                "target {} changed size or mtime, which the operation had to preserve",
                operation.target
            ),
        );
    }
    if let Some(recorded) = &operation.content_hash {
        match content_hash_of(scan, target) {
            Ok(actual) if &actual == recorded => {}
            Ok(_) => {
                return finding(
                    Action::Blocked,
                    format!(
                        "target {} content does not match the hash recorded at operation start",
                        operation.target
                    ),
                );
            }
            Err(error) => {
                return finding(
                    Action::Blocked,
                    format!(
                        "target {} content could not be verified: {error}",
                        operation.target
                    ),
                );
            }
        }
    }
    finding(
        Action::Complete,
        format!(
            "target {} is already in the operation's end state and meets its size, mtime and content postconditions",
            operation.target
        ),
    )
}

/// BLAKE3 (hex) of a scanned file's logical content, read through a
/// descriptor-relative open that refuses symlinks.
fn content_hash_of(scan: &Scan, target: &File) -> std::io::Result<String> {
    let touched = crate::replace::TouchedDirs::new();
    let dir = crate::replace::DirFd::open(&scan.dirs, target.dir, &touched)?;
    let fd = dir.open_file(&target.name)?;
    content_hash_of_fd(&fd, target.size)
}

fn content_hash_of_fd(fd: &std::os::fd::OwnedFd, size: u64) -> std::io::Result<String> {
    use std::os::unix::fs::FileExt;
    let file = std::fs::File::from(fd.try_clone()?);
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut offset = 0u64;
    while offset < size {
        let want = ((size - offset) as usize).min(buf.len());
        file.read_exact_at(&mut buf[..want], offset)?;
        hasher.update(&buf[..want]);
        offset += want as u64;
    }
    // A trailing byte beyond the recorded size would mean the content
    // grew; treat that as unverifiable rather than hashing a prefix.
    let mut extra = [0u8; 1];
    match file.read_exact_at(&mut extra, size) {
        Ok(()) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "file is larger than the recorded size",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {}
        Err(error) => return Err(error),
    }
    Ok(hasher
        .finalize()
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Temporary files and kept-changed files in the scanned directories.
/// Listed for a human; never deleted here.
fn collect_artifacts(scan: &Scan) -> Vec<PathBuf> {
    let mut artifacts: BTreeSet<PathBuf> = BTreeSet::new();
    for dir in &scan.dirs {
        let Ok(entries) = std::fs::read_dir(&dir.path) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if name.starts_with(crate::replace::TMP_MARKER)
                || name.contains(crate::replace::CHANGED_SUFFIX)
            {
                artifacts.insert(entry.path());
            }
        }
    }
    artifacts.into_iter().collect()
}

/// Converts a journal identity back to the apfs replacement identity
/// (test helper; the apfs `Identity` carries no device).
#[cfg(test)]
trait IntoOpIdentity {
    fn into_op_identity(self) -> crate::replace::Identity;
}

#[cfg(test)]
impl IntoOpIdentity for JournalIdentity {
    fn into_op_identity(self) -> crate::replace::Identity {
        crate::replace::Identity {
            ino: self.ino,
            ctime: crate::sys::Timespec {
                sec: self.ctime_sec,
                nsec: self.ctime_nsec,
            },
            mtime: crate::sys::Timespec {
                sec: self.mtime_sec,
                nsec: self.mtime_nsec,
            },
            size: self.size,
            generation: self.generation,
        }
    }
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
