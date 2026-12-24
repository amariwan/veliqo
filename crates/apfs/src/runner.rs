//! Plans what happens to each file and carries out the plan. Identical files become clones of one
//! copy, and files whose blocks no other file shares are compressed.

use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use veliqo_domain::optimization::EfficiencyOptions;
use veliqo_policy::access::AccessPrediction;
use veliqo_policy::efficiency::{self, Rates};

use crate::compress::{self, Outcome};
use crate::dedupe::{self, ContentGroup, Family};
use crate::replace::{self, Changed, DirFd, Identity, Meta, Replaced, TouchedDirs, Unsupported};
use crate::scan::{File, Scan};
use crate::{format_size as size, interrupted, sys};
use veliqo_domain::report::{ReasonCode, SkipReason};
use veliqo_domain::{
    JournalAction, JournalIdentity, JournalOperation, JournalOutcome, JournalRecord,
};
use veliqo_persistence::{
    FingerprintIndex, IncompressibleCache as Incompressible, IncompressibleKey, RunJournal,
};

/// The skip reason for clones that share their blocks with files outside the scanned paths.
pub use veliqo_domain::SHARED_OUTSIDE;

fn exceeds_shared_threshold(shared: u64, owned: u64) -> bool {
    u128::from(shared) * 10 > u128::from(owned)
}

fn cache_key(f: &File) -> IncompressibleKey {
    IncompressibleKey {
        dev: f.dev,
        ino: f.ino,
        ctime_sec: f.ctime.sec,
        ctime_nsec: f.ctime.nsec,
        size: f.size,
    }
}

/// What a journaled mutation records about its target so recovery can
/// later establish — from identity, content hash and source — whether
/// an interrupted operation took effect.
#[derive(Clone, Default)]
struct OpContext {
    identity: Option<JournalIdentity>,
    source: Option<String>,
    content_hash: Option<String>,
}

impl OpContext {
    fn for_file(f: &File) -> Self {
        Self {
            identity: Some(journal_identity(f)),
            source: None,
            content_hash: None,
        }
    }

    fn with_source(mut self, source: Option<String>) -> Self {
        self.source = source;
        self
    }

    fn with_hash(mut self, hash: [u8; 32]) -> Self {
        self.content_hash = Some(hash.iter().map(|b| format!("{b:02x}")).collect());
        self
    }
}

/// The journal identity of a scanned file: dev/ino plus the
/// ctime/mtime/size/generation a later write would change.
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

/// Classifies an operation error into a typed skip reason, without re-parsing messages.
fn skip_reason(what: &str, error: &io::Error) -> SkipReason {
    if let Some(reason) = error
        .get_ref()
        .and_then(|e| e.downcast_ref::<Unsupported>())
    {
        SkipReason::new(ReasonCode::Unsupported, reason.0)
    } else if error.get_ref().is_some_and(|e| e.is::<Changed>()) {
        SkipReason::new(ReasonCode::ChangedDuringRun, "changed during the run")
    } else {
        SkipReason::new(
            ReasonCode::IoError,
            format!("{what} failed: {}", error.kind()),
        )
    }
}

#[derive(Default)]
/// Counters collected during the operation.
pub struct Stats {
    /// Number of files processed by whole-file cloning.
    pub cloned_files: AtomicU64,
    /// Logical bytes cloned; this is not physical space reclaimed.
    pub cloned_bytes: AtomicU64,
    /// Bytes attributed to completed sharing operations.
    pub dedupe_freed: AtomicU64,
    /// Number of files compressed.
    pub compressed_files: AtomicU64,
    /// Allocated bytes before compression.
    pub compressed_before: AtomicU64,
    /// Allocated bytes after compression.
    pub compressed_after: AtomicU64,
    /// Number of files rejected as incompressible.
    pub incompressible_files: AtomicU64,
    /// Bytes associated with files found incompressible.
    pub incompressible_bytes: AtomicU64,
    /// Number of files materialized from compressed storage.
    pub deoptimized_files: AtomicU64,
    /// Allocated bytes before materialization.
    pub deoptimized_before: AtomicU64,
    /// Allocated bytes after materialization.
    pub deoptimized_after: AtomicU64,
    /// Number of completed work units.
    pub units_done: AtomicU64,
    /// Data payload bytes submitted by the runner.
    pub submitted_payload: AtomicU64,
    /// Optimized logical, in bytes.
    pub optimized_logical_bytes: AtomicU64,
    /// Number of operations deferred by cooldown.
    pub cooldown_skips: AtomicU64,
    /// Number of operations deferred by the payload budget.
    pub payload_budget_skips: AtomicU64,
    /// Skipped items grouped by reason.
    pub skipped: Mutex<HashMap<SkipReason, u64>>,
    /// Replaced files that changed between the last check and the swap, kept next to the new file.
    pub kept_changed: AtomicU64,
    /// Bytes of replaced files that stay allocated because files outside the scanned paths share them.
    pub still_shared: AtomicU64,
    /// Number of files still sharing storage.
    pub still_shared_files: AtomicU64,
    /// Groups of identical files of which only some could be replaced, so that the blocks of the
    /// others stay allocated besides the compressed copy.
    pub partial_groups: AtomicU64,
    /// What the plan read to find identical files.
    pub hashed: dedupe::Hashed,
}

impl Stats {
    /// Bytes freed so far, computed from the run's own counts without querying the file system.
    pub fn freed(&self) -> u64 {
        self.dedupe_freed
            .load(Ordering::Relaxed)
            .saturating_add(self.compressed_before.load(Ordering::Relaxed))
            .saturating_sub(
                self.compressed_after
                    .load(Ordering::Relaxed)
                    .saturating_add(self.still_shared.load(Ordering::Relaxed)),
            )
    }
}

/// Options data used by the runner subsystem.
pub struct Options {
    /// Whether this run only previews operations.
    pub dry_run: bool,
    /// Whether deduplication is requested.
    pub dedupe: bool,
    /// Whether compression is requested.
    pub compress: bool,
    /// Materialize transparently compressed files instead of optimizing them.
    pub decompress: bool,
    /// Minimum eligible file size in bytes.
    pub min_size: u64,
    /// Whether to report detailed progress.
    pub verbose: bool,
    /// Capability or policy for native compression.
    pub compression: compress::Settings,
}

/// Result of finishing an execution or journal operation.
pub struct FinishResult {
    /// Final execution counters.
    pub stats: Stats,
    /// Error saving the cache, if the save failed.
    pub cache_save_error: Option<io::Error>,
}

/// Atomically reserve a conservative payload bound for concurrent workers.
fn reserve_payload(used: &AtomicU64, amount: u64, limit: u64) -> bool {
    reserve_with(
        || used.load(Ordering::Relaxed),
        |current, next| {
            used.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        },
        amount,
        limit,
    )
}

// Keep the reservation algorithm shared with the Loom model.
fn reserve_with(
    mut load: impl FnMut() -> u64,
    mut exchange: impl FnMut(u64, u64) -> bool,
    amount: u64,
    limit: u64,
) -> bool {
    loop {
        let current = load();
        let Some(next) = current.checked_add(amount).filter(|next| *next <= limit) else {
            return false;
        };
        if exchange(current, next) {
            return true;
        }
    }
}

enum CompressionResult {
    Applied,
    Incompressible,
    AccessRejected,
}

/// Coordinates native execution and recovery.
pub struct Runner<'a> {
    scan: &'a Scan,
    opts: &'a Options,
    /// Counters accumulated by execution workers.
    pub stats: Stats,
    touched: TouchedDirs,
    incompressible: Incompressible,
    fingerprints: Option<FingerprintIndex>,
    plan_hints: Option<Vec<Option<[u8; 32]>>>,
    journal: Option<&'a (dyn RunJournal + Sync)>,
    /// Serializes journaled changes and stops new changes after a journal failure.
    journal_failed: Mutex<bool>,
    efficiency: EfficiencyOptions,
    rates: Rates,
    recent: HashMap<String, u128>,
    access_predictions: Vec<AccessPrediction>,
    now_ms: u128,
    reserved_payload: AtomicU64,
}

/// The work of a run: groups of files with the same content, single files to
/// compress, and compressed files to materialize.
#[derive(Debug, Default)]
pub struct Plan {
    /// Content groups proposed for execution.
    pub groups: Vec<ContentGroup>,
    /// Files to compress, with the bytes that only they use.
    pub singles: Vec<(usize, u64)>,
    /// Compressed files to turn back into plain files.
    pub decompressions: Vec<usize>,
    /// Number of duplicate files in the plan.
    pub duplicates: usize,
}

impl Plan {
    /// Count groups, single files and decompressions in the plan.
    pub fn units(&self) -> usize {
        self.groups.len() + self.singles.len() + self.decompressions.len()
    }
}

/// A plan that cannot be executed safely against this scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidPlan {
    /// The requested mutation requires an operation journal.
    JournalRequired,
    /// A proposed content group has no members.
    EmptyGroup {
        #[doc = "Index of the affected group in the plan."]
        group: usize,
    },
    /// A proposed family has no members.
    EmptyFamily {
        #[doc = "Index of the affected group in the plan."]
        group: usize,
        #[doc = "Index of the affected family within its group."]
        family: usize,
    },
    /// A proposed member is outside the scan.
    UnknownFile {
        #[doc = "Index of the affected file or item."]
        index: usize,
    },
    /// A proposed path component is invalid.
    InvalidName {
        #[doc = "Index of the affected file or item."]
        index: usize,
    },
    /// Mandatory protection excludes this file.
    ProtectedFile {
        #[doc = "Index of the affected file or item."]
        index: usize,
    },
    /// The same file appears more than once.
    RepeatedFile {
        #[doc = "Index of the affected file or item."]
        index: usize,
    },
    /// The members cannot safely share the proposed group.
    IncompatibleGroup {
        #[doc = "Index of the affected group in the plan."]
        group: usize,
    },
    /// The proposed family does not meet the planner invariants.
    InvalidFamily {
        #[doc = "Index of the affected group in the plan."]
        group: usize,
        #[doc = "Index of the affected family within its group."]
        family: usize,
    },
}

impl fmt::Display for InvalidPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::JournalRequired => write!(formatter, "a journal is required for mutation"),
            Self::EmptyGroup { group } => write!(formatter, "group {group} is empty"),
            Self::EmptyFamily { group, family } => {
                write!(formatter, "family {family} in group {group} is empty")
            }
            Self::UnknownFile { index } => {
                write!(formatter, "file {index} or its directory is unknown")
            }
            Self::InvalidName { index } => write!(formatter, "file {index} has an invalid name"),
            Self::ProtectedFile { index } => write!(formatter, "file {index} is protected"),
            Self::RepeatedFile { index } => {
                write!(formatter, "file {index} appears more than once")
            }
            Self::IncompatibleGroup { group } => {
                write!(formatter, "group {group} spans volumes or file sizes")
            }
            Self::InvalidFamily { group, family } => {
                write!(
                    formatter,
                    "family {family} in group {group} is not a single clone family"
                )
            }
        }
    }
}

impl std::error::Error for InvalidPlan {}

fn validate_file<'a>(
    scan: &'a Scan,
    index: usize,
    seen: &mut HashSet<(u32, u64)>,
) -> Result<&'a File, InvalidPlan> {
    let file = scan
        .files
        .get(index)
        .ok_or(InvalidPlan::UnknownFile { index })?;
    let dir = scan
        .dirs
        .get(file.dir as usize)
        .ok_or(InvalidPlan::UnknownFile { index })?;
    if dir.dev != file.dev {
        return Err(InvalidPlan::UnknownFile { index });
    }
    replace::cname(&file.name).map_err(|_| InvalidPlan::InvalidName { index })?;
    if veliqo_policy::protection::file(&dir.path.join(&*file.name)) {
        return Err(InvalidPlan::ProtectedFile { index });
    }
    if !seen.insert((file.dev, file.ino)) {
        return Err(InvalidPlan::RepeatedFile { index });
    }
    Ok(file)
}

/// Validate the entire plan before allowing any filesystem mutations.
fn validate_plan(scan: &Scan, plan: &Plan) -> Result<(), InvalidPlan> {
    let mut seen = HashSet::new();
    for (group_index, group) in plan.groups.iter().enumerate() {
        if group.is_empty() {
            return Err(InvalidPlan::EmptyGroup { group: group_index });
        }
        let mut group_key = None;
        for (family_index, family) in group.iter().enumerate() {
            if family.is_empty() {
                return Err(InvalidPlan::EmptyFamily {
                    group: group_index,
                    family: family_index,
                });
            }
            let mut clone_id = None;
            for &index in family {
                let file = validate_file(scan, index, &mut seen)?;
                let key = (file.dev, file.size);
                if group_key.is_some_and(|expected| expected != key) {
                    return Err(InvalidPlan::IncompatibleGroup { group: group_index });
                }
                group_key = Some(key);
                if family.len() > 1 {
                    if !file.is_pure_clone() || clone_id.is_some_and(|id| id != file.clone_id) {
                        return Err(InvalidPlan::InvalidFamily {
                            group: group_index,
                            family: family_index,
                        });
                    }
                    clone_id = Some(file.clone_id);
                }
            }
        }
    }
    for &(index, _) in &plan.singles {
        validate_file(scan, index, &mut seen)?;
    }
    for &index in &plan.decompressions {
        validate_file(scan, index, &mut seen)?;
    }
    Ok(())
}

impl<'a> Runner<'a> {
    /// Create an executor for the scan, options and incompressible-file cache.
    pub fn new(scan: &'a Scan, opts: &'a Options, incompressible: Incompressible) -> Self {
        Runner {
            scan,
            opts,
            stats: Stats::default(),
            touched: TouchedDirs::new(),
            incompressible,
            fingerprints: None,
            plan_hints: None,
            journal: None,
            journal_failed: Mutex::new(false),
            efficiency: EfficiencyOptions::default(),
            rates: Rates::default(),
            recent: HashMap::new(),
            access_predictions: Vec::new(),
            now_ms: 0,
            reserved_payload: AtomicU64::new(0),
        }
    }

    /// Attach the scheduling snapshot and the latest journaled operations.
    pub fn with_efficiency(
        mut self,
        options: EfficiencyOptions,
        resources: &veliqo_domain::ResourceSnapshot,
        recent: HashMap<String, u128>,
        now_ms: u128,
    ) -> Self {
        self.stats
            .hashed
            .set_budget(options.hash_memory_bytes, options.hash_read_concurrency);
        self.efficiency = options;
        self.rates = Rates::for_resources(resources);
        self.recent = recent;
        self.now_ms = now_ms;
        self
    }

    /// Test-only: replace measured cost rates with deterministic values.
    #[cfg(test)]
    pub(crate) fn with_rates(mut self, rates: Rates) -> Self {
        self.rates = rates;
        self
    }

    /// Attach predictions in the same order as the scanned files.
    pub fn with_access_predictions(
        mut self,
        predictions: Vec<AccessPrediction>,
    ) -> io::Result<Self> {
        if predictions.len() != self.scan.files.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "access predictions do not match scan",
            ));
        }
        self.access_predictions = predictions;
        Ok(self)
    }

    fn is_cooling_down(&self, file: &File) -> bool {
        let path = self.scan.path(file).display().to_string();
        efficiency::cooling_down(
            self.recent.get(&path).copied(),
            self.now_ms,
            self.efficiency.cooldown_seconds,
        )
    }

    fn record_cooldown(&self) {
        self.stats.cooldown_skips.fetch_add(1, Ordering::Relaxed);
        self.record_skip(SkipReason::new(
            ReasonCode::Cooldown,
            "recent optimization is cooling down",
        ));
    }

    /// Reserve an upper bound before starting a compression attempt. Failed
    /// attempts retain the reservation so concurrent workers cannot overspend.
    fn admit_compression(&self, file: &File) -> bool {
        if self.is_cooling_down(file) {
            self.record_cooldown();
            return false;
        }
        if let Some(limit) = self.efficiency.max_compression_payload_bytes {
            // Each encoded block has at most 1024 bytes of buffer overhead;
            // the offset table and decmpfs header are also submitted.
            let blocks = file.size.div_ceil(compress::BLOCK as u64);
            let reservation = file
                .size
                .saturating_add(blocks.saturating_mul(1028))
                .saturating_add(20);
            let admitted = reserve_payload(&self.reserved_payload, reservation, limit);
            if !admitted {
                self.stats
                    .payload_budget_skips
                    .fetch_add(1, Ordering::Relaxed);
                self.record_skip(SkipReason::new(
                    ReasonCode::PayloadBudget,
                    "compression payload reservation exceeds budget",
                ));
                return false;
            }
        }
        true
    }

    /// Attach an optional index for full hashes used in candidate discovery.
    pub fn with_fingerprints(mut self, fingerprints: FingerprintIndex) -> Self {
        self.fingerprints = Some(fingerprints);
        self
    }

    /// Attach read-only full-hash hints aligned with this scan.
    pub fn with_content_plan_hints(mut self, hints: Vec<Option<[u8; 32]>>) -> Self {
        if hints.len() == self.scan.files.len() {
            self.plan_hints = Some(hints);
        }
        self
    }

    /// Attach the journal used for every native replacement in this run.
    pub fn with_journal(mut self, journal: &'a (dyn RunJournal + Sync)) -> Self {
        self.journal = Some(journal);
        self
    }

    /// Return whether a journal write failed during execution.
    pub fn journal_failed(&self) -> bool {
        *self
            .journal_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Journals `work` as one operation: a start record (with the target's
    /// identity, so recovery can later establish whether the operation
    /// took effect) before it, a settlement record after it. A journal
    /// failure at any point stops all further mutations in this run.
    fn mutate_with_identity<T>(
        &self,
        action: JournalAction,
        target: &Path,
        bytes: u64,
        ctx: OpContext,
        work: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        if self.opts.dry_run {
            return Err(io::Error::other("mutation attempted during dry run"));
        }
        let Some(journal) = self.journal else {
            return Err(io::Error::other("a journal is required for mutation"));
        };
        let mut failed = self
            .journal_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *failed {
            return Err(io::Error::other("journal failed; mutation stopped"));
        }
        let target = target.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "journal target is not UTF-8")
        })?;
        let record = |outcome| {
            JournalRecord::operation(
                veliqo_persistence::now_unix_ms(),
                JournalOperation {
                    action,
                    target: target.into(),
                    source: ctx.source.clone(),
                    bytes,
                    outcome,
                    identity: ctx.identity,
                    content_hash: ctx.content_hash.clone(),
                },
            )
        };
        if let Err(error) = journal.record(&record(JournalOutcome::Started)) {
            *failed = true;
            self.record_skip(SkipReason::new(
                ReasonCode::IoError,
                format!("journal start failed: {error}"),
            ));
            return Err(error);
        }
        let result = work();
        if result.as_ref().is_err_and(replace::is_uncertain) {
            *failed = true;
            self.record_skip(SkipReason::new(
                ReasonCode::IoError,
                "mutation requires recovery; journal entry left open",
            ));
            return result;
        }
        let outcome = if result.is_ok() {
            JournalOutcome::Completed
        } else {
            JournalOutcome::Failed
        };
        if let Err(error) = journal.record(&record(outcome)) {
            *failed = true;
            self.record_skip(SkipReason::new(
                ReasonCode::IoError,
                format!("journal settlement failed: {error}"),
            ));
        }
        result
    }

    fn file(&self, i: usize) -> &File {
        &self.scan.files[i]
    }

    fn dir(&self, f: &File) -> io::Result<DirFd<'_>> {
        DirFd::open(&self.scan.dirs, f.dir, &self.touched)
    }

    fn skip(&self, what: &str, path: &Path, e: &io::Error) {
        if self.opts.verbose {
            eprintln!("{what} {}: {e}", path.display());
        }
        self.record_skip(skip_reason(what, e));
    }

    fn record_skip(&self, reason: SkipReason) {
        let mut skipped = match self.stats.skipped.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *skipped.entry(reason).or_default() += 1;
    }

    fn report(&self, f: &File, replaced: Replaced) {
        if let Replaced::KeptChanged(kept) = replaced {
            self.stats.kept_changed.fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "warning: {} changed while it was replaced; the replaced file is kept as {}",
                self.scan.path(f).display(),
                kept.display()
            );
        }
    }

    /// The plan expected `fd`, as the last file that uses the `owned` bytes, to free them. Returns
    /// how many of them other files still use. The clone reference count only counts full clones,
    /// so only now does the private size of `fd` show files outside the scanned paths that share
    /// some of the blocks. Errors leave the amount unknown.
    fn shared_elsewhere(&self, fd: &OwnedFd, owned: u64) -> io::Result<u64> {
        let attrs = || sys::fd_file_attrs(fd.as_raw_fd());
        let mut a = attrs()?;
        // A full clone may be a removed file that another process still had open. APFS frees its
        // blocks only some time after it is closed.
        for _ in 0..10 {
            if a.clone_refcnt <= 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            a = attrs()?;
        }
        if a.clone_refcnt > 1 {
            return Ok(owned);
        }
        // The private size only counts the data fork, which is empty for a compressed file. The
        // allocation also includes the resource fork, which holds the compressed data.
        if sys::fstat(fd.as_raw_fd())?.st_flags & libc::UF_COMPRESSED != 0 {
            return Err(replace::unsupported(
                "compressed block sharing cannot be determined",
            ));
        }
        Ok(owned.saturating_sub(a.private_size))
    }

    /// Checks that `old`, the last open reference to the blocks of the replaced file `f`, frees
    /// the `owned` bytes that the plan expected.
    fn check_released(&self, f: &File, old: Option<OwnedFd>, owned: u64) {
        let Some(old) = old else {
            return;
        };
        let shared = match self.shared_elsewhere(&old, owned) {
            Ok(shared) => shared,
            Err(error) => {
                self.skip("shared block verification", &self.scan.path(f), &error);
                owned
            }
        };
        if shared == 0 {
            return;
        }
        self.stats.still_shared.fetch_add(shared, Ordering::Relaxed);
        if exceeds_shared_threshold(shared, owned) {
            self.stats
                .still_shared_files
                .fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "warning: {} of the replaced {} stay allocated, because files outside the given paths share them",
                size(shared),
                self.scan.path(f).display()
            );
        }
    }

    /// The bytes only file `i` uses, if that is (nearly) all of its allocation.
    fn unshared_bytes(&self, i: usize) -> Option<u64> {
        let f = self.file(i);
        if !f.may_share_blocks() {
            return Some(f.alloc);
        }
        if f.is_pure_clone() {
            return None;
        }
        let private = match sys::file_attrs(&self.scan.path(f)) {
            Ok(attrs) => attrs.private_size,
            Err(error) => {
                self.skip("allocation verification", &self.scan.path(f), &error);
                return None;
            }
        };
        (u128::from(private) * 10 >= u128::from(f.alloc) * 9).then_some(private)
    }

    /// The number of files that share all blocks with the pure clone `i`, including itself.
    fn clone_refcnt(&self, i: usize) -> u32 {
        let path = self.scan.path(self.file(i));
        match sys::file_attrs(&path) {
            Ok(attrs) => attrs.clone_refcnt,
            Err(error) => {
                self.skip("clone reference verification", &path, &error);
                0
            }
        }
    }

    /// Bytes that are freed once no file of the family uses its blocks any more, or `None` if the
    /// APFS clone attributes show that files outside the scanned paths use some of them too.
    fn owned_bytes(&self, fam: &Family) -> Option<u64> {
        let f = self.file(fam[0]);
        if f.is_pure_clone() {
            (self.clone_refcnt(fam[0]) as usize == fam.len()).then_some(f.alloc)
        } else {
            self.unshared_bytes(fam[0])
        }
    }

    fn known_incompressible(&self, fam: &Family) -> bool {
        fam.iter()
            .any(|&i| self.incompressible.contains(cache_key(self.file(i))))
    }

    /// Build a plan from the supplied observations.
    pub fn plan(&self) -> Plan {
        if self.opts.decompress {
            let decompressions = self
                .scan
                .files
                .iter()
                .enumerate()
                .filter(|(_, file)| file.is_compressed() || file.may_share_blocks())
                .map(|(index, _)| index)
                .collect();
            return Plan {
                decompressions,
                ..Plan::default()
            };
        }
        let mut groups = if self.opts.dedupe {
            dedupe::content_groups_with_plan(
                self.scan,
                self.opts.min_size,
                &self.stats.hashed,
                self.fingerprints.as_ref(),
                self.plan_hints.as_deref(),
            )
        } else {
            Vec::new()
        };
        let hash_errors = self.stats.hashed.errors.load(Ordering::Relaxed);
        if hash_errors > 0 {
            let mut skipped = self.stats.skipped.lock().unwrap_or_else(|p| p.into_inner());
            *skipped
                .entry(SkipReason::new(
                    ReasonCode::IoError,
                    "hashing failed: file unreadable or changed",
                ))
                .or_default() += hash_errors;
        }
        let duplicates = groups.iter().flatten().map(Vec::len).sum();
        let mut in_group = vec![false; self.scan.files.len()];
        for &i in groups.iter().flatten().flatten() {
            in_group[i] = true;
        }
        if !self.opts.compress {
            return Plan {
                groups,
                singles: Vec::new(),
                duplicates,
                ..Plan::default()
            };
        }
        // Pure clones that no other content matched are worth compressing as a whole when no file
        // outside the scanned paths shares their blocks.
        let mut families: HashMap<(u32, u64, u64), Family> = HashMap::new();
        let mut maybe_singles = Vec::new();
        for (i, f) in self.scan.files.iter().enumerate() {
            if in_group[i] || f.is_compressed() {
                continue;
            }
            if f.is_pure_clone() {
                families
                    .entry((f.dev, f.clone_id, f.size))
                    .or_default()
                    .push(i);
            } else {
                maybe_singles.push(i);
            }
        }
        let families: Vec<Family> = families.into_values().collect();
        groups.par_extend(
            families
                .into_par_iter()
                .filter(|fam| !self.known_incompressible(fam) && self.owned_bytes(fam).is_some())
                .map(|fam| vec![fam]),
        );
        let singles = maybe_singles
            .into_par_iter()
            .filter(|&i| !self.incompressible.contains(cache_key(self.file(i))))
            .filter_map(|i| self.unshared_bytes(i).map(|owned| (i, owned)))
            .collect();
        Plan {
            groups,
            singles,
            duplicates,
            ..Plan::default()
        }
    }

    /// Execute the supplied plan.
    pub fn execute(&self, plan: &Plan) {
        self.execute_with_cancel(plan, &interrupted);
    }

    /// Execute the plan with cooperative cancellation.
    pub fn execute_with_cancel(&self, plan: &Plan, cancelled: &(dyn Fn() -> bool + Sync)) {
        if let Err(error) = self.execute_checked_with_cancel(plan, cancelled) {
            self.record_skip(SkipReason::new(ReasonCode::Unsupported, error.to_string()));
        }
    }

    /// Rejects the entire plan before mutation if its structure does not match the scan.
    pub fn execute_checked_with_cancel(
        &self,
        plan: &Plan,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), InvalidPlan> {
        validate_plan(self.scan, plan)?;
        if !self.opts.dry_run && self.journal.is_none() {
            return Err(InvalidPlan::JournalRequired);
        }
        plan.groups.par_iter().for_each(|g| {
            if !interrupted() && !cancelled() {
                self.run_group(g);
            }
            self.stats.units_done.fetch_add(1, Ordering::Relaxed);
        });
        plan.singles.par_iter().for_each(|&(i, owned)| {
            if !interrupted() && !cancelled() {
                self.compress_single(i, owned);
            }
            self.stats.units_done.fetch_add(1, Ordering::Relaxed);
        });
        // Materializing writes more data than it removes, so it runs one file
        // at a time: each disk-space check sees what the previous file used.
        for &i in &plan.decompressions {
            if interrupted() || cancelled() {
                break;
            }
            self.decompress_one(i, cancelled);
            self.stats.units_done.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Restores directory modification times and saves the cache.
    pub fn finish(self) -> FinishResult {
        let failures = self.touched.restore_checked(&self.scan.dirs);
        if !failures.is_empty() {
            let mut skipped = self.stats.skipped.lock().unwrap_or_else(|p| p.into_inner());
            for failure in failures {
                *skipped
                    .entry(SkipReason::new(ReasonCode::IoError, failure.to_string()))
                    .or_default() += 1;
            }
        }
        let mut cache_save_error = if self.opts.dry_run {
            self.incompressible
                .load_error()
                .map(|error| io::Error::new(error.kind(), error.to_string()))
        } else {
            self.incompressible.save().err()
        };
        if !self.opts.dry_run
            && let Some(index) = self.fingerprints
            && let Err(error) = index.save()
        {
            cache_save_error = Some(match cache_save_error {
                Some(previous) => io::Error::other(format!("{previous}; {error}")),
                None => error,
            });
        }
        FinishResult {
            stats: self.stats,
            cache_save_error,
        }
    }

    fn count_compressed(&self, before: u64, after: u64, logical: u64) {
        self.stats
            .optimized_logical_bytes
            .fetch_add(logical, Ordering::Relaxed);
        self.stats.compressed_files.fetch_add(1, Ordering::Relaxed);
        self.stats
            .compressed_before
            .fetch_add(before, Ordering::Relaxed);
        self.stats
            .compressed_after
            .fetch_add(after, Ordering::Relaxed);
    }

    fn not_worth_it(&self, files: impl Iterator<Item = usize>, alloc: u64) {
        files.for_each(|i| self.incompressible.insert(cache_key(self.file(i))));
        self.stats
            .incompressible_files
            .fetch_add(1, Ordering::Relaxed);
        self.stats
            .incompressible_bytes
            .fetch_add(alloc, Ordering::Relaxed);
    }

    fn access_rejected(&self, outcome: Outcome<'_>) {
        let message = match outcome {
            Outcome::AccessBudgetExceeded {
                random_percent,
                sequential_percent,
            } => format!(
                "sampled read slowdown exceeds budget: random {random_percent:.1}%, sequential {sequential_percent:.1}%"
            ),
            Outcome::AccessUnmeasured => "access budget cannot be measured in a dry run".into(),
            Outcome::CostRejected => {
                "measured access and resource costs exceed the allocation benefit".into()
            }
            _ => return,
        };
        self.record_skip(SkipReason::new(ReasonCode::AccessBudget, message));
    }

    fn count_deoptimized(&self, before: u64, after: u64, logical: u64) {
        self.stats
            .optimized_logical_bytes
            .fetch_add(logical, Ordering::Relaxed);
        self.stats.deoptimized_files.fetch_add(1, Ordering::Relaxed);
        self.stats
            .deoptimized_before
            .fetch_add(before, Ordering::Relaxed);
        self.stats
            .deoptimized_after
            .fetch_add(after, Ordering::Relaxed);
    }

    /// Materializes the compressed file `i` into a plain file.
    fn decompress_one(&self, i: usize, cancelled: &(dyn Fn() -> bool + Sync)) {
        let f = self.file(i);
        let path = self.scan.path(f);
        let dir = match self.dir(f) {
            Ok(d) => d,
            Err(e) => return self.skip("decompress", &path, &e),
        };
        match compress::prepare_materialization_with_counter(
            &dir,
            f,
            &self.opts.compression,
            cancelled,
            &self.stats.submitted_payload,
        ) {
            Ok(compress::MaterializeOutcome::Materialized {
                prepared,
                before_alloc,
                new_alloc,
            }) => {
                let Some(prepared) = prepared else {
                    return self.count_deoptimized(before_alloc, new_alloc, f.size);
                };
                match self.mutate_with_identity(
                    JournalAction::Decompress,
                    &path,
                    f.size,
                    OpContext::for_file(f).with_hash(prepared.content_hash),
                    || prepared.commit(f, false),
                ) {
                    Ok((replaced, _)) => {
                        self.count_deoptimized(before_alloc, new_alloc, f.size);
                        self.report(f, replaced);
                    }
                    Err(e) => self.skip("decompress", &path, &e),
                }
            }
            Ok(compress::MaterializeOutcome::NotShareable) => {}
            Err(e) => self.skip("decompress", &path, &e),
        }
    }

    /// Compresses file `i`, which alone uses `owned` bytes.
    fn compress_single(&self, i: usize, owned: u64) {
        let f = self.file(i);
        if !self.admit_compression(f) {
            return;
        }
        let path = self.scan.path(f);
        let dir = match self.dir(f) {
            Ok(d) => d,
            Err(e) => return self.skip("compress", &path, &e),
        };
        match compress::prepare_with_prediction(
            &dir,
            f,
            &self.opts.compression,
            self.rates,
            &self.stats.submitted_payload,
            self.access_predictions.get(i).copied(),
        ) {
            Ok(Outcome::Compressed {
                prepared,
                new_alloc,
                algorithm,
            }) => {
                if self.opts.verbose {
                    eprintln!("compress {}: {algorithm:?}", path.display());
                }
                let Some(prepared) = prepared else {
                    return self.count_compressed(owned, new_alloc, f.size);
                };
                match self.mutate_with_identity(
                    JournalAction::Compress,
                    &path,
                    f.size,
                    OpContext::for_file(f).with_hash(prepared.content_hash),
                    || prepared.commit(f, true),
                ) {
                    Ok((replaced, old)) => {
                        self.count_compressed(owned, new_alloc, f.size);
                        self.report(f, replaced);
                        self.check_released(f, old, owned);
                    }
                    Err(e) => self.skip("compress", &path, &e),
                }
            }
            Ok(Outcome::NotWorthIt) => self.not_worth_it(std::iter::once(i), f.alloc),
            Ok(outcome) => self.access_rejected(outcome),
            Err(e) => self.skip("compress", &path, &e),
        }
    }

    /// Opens file `i` if it is unchanged since the scan and has no metadata that a replacement or
    /// a clone of it cannot keep.
    fn open_replaceable(&self, i: usize) -> Option<OwnedFd> {
        let f = self.file(i);
        let open = || {
            let fd = self.dir(f)?.open_file(&f.name)?;
            replace::unchanged_file(&fd, f)?;
            Meta::read(&fd, f)?;
            Ok(fd)
        };
        match open() {
            Ok(fd) => Some(fd),
            Err(error) => {
                self.skip("replacement verification", &self.scan.path(f), &error);
                None
            }
        }
    }

    /// Replaces `files` with clones of `source` (`None` in a dry run). Returns the replaced files
    /// with the identities of their clones, and if `keep_one`, the first replaced file, still open.
    fn clone_files(
        &self,
        source: Option<(&OwnedFd, Identity)>,
        source_path: Option<String>,
        files: &[usize],
        keep_one: bool,
    ) -> (Vec<(usize, Option<Identity>)>, Option<OwnedFd>) {
        let mut done = Vec::new();
        let mut first_old = None;
        for &t in files {
            let f = self.file(t);
            let res = match source {
                None => Ok(None),
                Some((fd, id)) => self
                    .mutate_with_identity(
                        JournalAction::Deduplicate,
                        &self.scan.path(f),
                        f.size,
                        OpContext::for_file(f).with_source(source_path.clone()),
                        || {
                            let dir = self.dir(f)?;
                            let keep = keep_one && first_old.is_none();
                            dedupe::replace_with_clone(fd, id, &dir, f, keep)
                        },
                    )
                    .map(Some),
            };
            match res {
                Ok(None) => done.push((t, None)),
                Ok(Some(c)) => {
                    self.report(f, c.replaced);
                    first_old = first_old.or(c.old);
                    done.push((t, c.clone));
                }
                Err(e) => self.skip("clone", &self.scan.path(f), &e),
            }
        }
        (done, first_old)
    }

    fn count_cloned(&self, files: impl Iterator<Item = usize>) {
        for i in files {
            self.stats
                .optimized_logical_bytes
                .fetch_add(self.file(i).size, Ordering::Relaxed);
            self.stats.cloned_files.fetch_add(1, Ordering::Relaxed);
            self.stats
                .cloned_bytes
                .fetch_add(self.file(i).size, Ordering::Relaxed);
        }
    }

    /// Replaces the files `rest` of a family with clones of `source`, but not its file `last`,
    /// which is then the last file under the scanned paths that uses the family's blocks. If
    /// files outside the scanned paths share more than a tenth of them, replacing `last` as well
    /// would not free them, and the new copy would take space in addition. In that case the
    /// replaced files become clones of `last` again.
    fn replace_all_but(
        &self,
        source: Option<(&OwnedFd, Identity)>,
        rest: &[usize],
        last: usize,
        owned: u64,
    ) -> AllBut {
        let last_fd = if source.is_some() {
            let Some(fd) = self.open_replaceable(last) else {
                return AllBut::Partial(Vec::new());
            };
            Some(fd)
        } else {
            None
        };
        let source_path = self.scan.path(self.file(last)).to_str().map(str::to_owned);
        let (done, _) = self.clone_files(source, source_path, rest, false);
        if done.len() < rest.len() {
            return AllBut::Partial(done.into_iter().map(|(t, _)| t).collect());
        }
        let Some(last_fd) = last_fd else {
            return AllBut::Done(done.into_iter().map(|(t, _)| t).collect());
        };
        match self.shared_elsewhere(&last_fd, owned) {
            Ok(shared) if exceeds_shared_threshold(shared, owned) => {
                AllBut::SharedOutside(self.restore(done, &last_fd, last))
            }
            Ok(_) => AllBut::Done(done.into_iter().map(|(t, _)| t).collect()),
            Err(error) => {
                self.skip(
                    "shared block verification",
                    &self.scan.path(self.file(last)),
                    &error,
                );
                AllBut::Partial(self.restore(done, &last_fd, last))
            }
        }
    }

    /// Makes the `replaced` files, given with the identities of their clones, clones of the open
    /// file `fd`, the unchanged file `i`, again. Returns the files that could not be.
    fn restore(
        &self,
        replaced: Vec<(usize, Option<Identity>)>,
        fd: &OwnedFd,
        i: usize,
    ) -> Vec<usize> {
        let id = Identity::from(self.file(i));
        let mut left = Vec::new();
        for (t, clone) in replaced {
            let f = self.file(t);
            let restored = clone.ok_or_else(replace::changed).and_then(|c| {
                let now = File {
                    ino: c.ino,
                    ctime: c.ctime,
                    mtime: c.mtime,
                    size: c.size,
                    generation: c.generation,
                    ..f.clone()
                };
                self.mutate_with_identity(
                    JournalAction::Deduplicate,
                    &self.scan.path(f),
                    f.size,
                    OpContext::for_file(&now)
                        .with_source(self.scan.path(self.file(i)).to_str().map(str::to_owned)),
                    || {
                        let dir = self.dir(f)?;
                        dedupe::replace_with_clone(fd, id, &dir, &now, false)
                    },
                )
            });
            match restored {
                Ok(c) => self.report(f, c.replaced),
                Err(error) => {
                    self.skip("restore", &self.scan.path(f), &error);
                    left.push(t);
                }
            }
        }
        left
    }

    /// Counts the files of `fam` as left alone because files outside the scanned paths share
    /// their blocks.
    fn skip_shared_outside(&self, fam: &Family) {
        for &i in fam {
            if self.opts.verbose {
                eprintln!(
                    "compress {}: {SHARED_OUTSIDE}",
                    self.scan.path(self.file(i)).display()
                );
            }
            self.record_skip(SkipReason::new(
                ReasonCode::SharedOutsidePaths,
                SHARED_OUTSIDE,
            ));
        }
    }

    /// Makes all families of identical files share one copy, compressing it first when the
    /// files under the scanned paths are the only users of their blocks.
    fn run_group(&self, families: &[Family]) {
        let all = || families.iter().flatten().copied();
        // A group can replace several files in one operation. Keep the whole
        // group intact if any member is cooling down.
        let cooling = all()
            .filter(|&i| self.is_cooling_down(self.file(i)))
            .count();
        if cooling > 0 {
            for _ in 0..cooling {
                self.record_cooldown();
            }
            return;
        }
        let compressed = all().find(|&i| self.file(i).is_compressed());

        if compressed.is_none()
            && self.opts.compress
            && !families.iter().any(|fam| self.known_incompressible(fam))
        {
            // A family that is only partly replaced keeps its blocks allocated in addition to the
            // compressed copy.
            let replaceable: Vec<Family> = families
                .iter()
                .filter(|fam| fam.iter().all(|&i| self.open_replaceable(i).is_some()))
                .cloned()
                .collect();
            let owned: Vec<Option<u64>> = replaceable
                .iter()
                .map(|fam| self.owned_bytes(fam))
                .collect();
            // Full clones outside the scanned paths keep a family's blocks allocated in any case,
            // so the other files should become clones of them rather than of a compressed copy.
            let kept_outside = replaceable
                .iter()
                .zip(&owned)
                .any(|(fam, o)| o.is_none() && self.file(fam[0]).is_pure_clone());
            if !kept_outside {
                for (k, fam) in replaceable.iter().enumerate() {
                    if owned[k].is_none() || !self.admit_compression(self.file(fam[0])) {
                        continue;
                    }
                    match self.compress_into_group(&replaceable, k, &owned) {
                        Ok(CompressionResult::Applied) => return,
                        Ok(CompressionResult::AccessRejected) => break,
                        Ok(CompressionResult::Incompressible) => {
                            self.not_worth_it(all(), self.file(fam[0]).alloc);
                            break;
                        }
                        // Another copy may lack what kept this one from being replaced, e.g. an ACL.
                        Err(e) => self.skip("compress", &self.scan.path(self.file(fam[0])), &e),
                    }
                }
            }
        }
        if families.len() < 2 || !self.opts.dedupe {
            return;
        }
        // Keep a compressed copy, or else the one that already shares its blocks with the most files.
        let member = |k: usize| {
            compressed
                .filter(|c| families[k].contains(c))
                .unwrap_or(families[k][0])
        };
        let mut order: Vec<usize> = (0..families.len()).collect();
        order.sort_by_cached_key(|&k| {
            let f = families[k][0];
            let refcnt = if self.file(f).is_pure_clone() {
                self.clone_refcnt(f)
            } else {
                1
            };
            std::cmp::Reverse((
                self.file(member(k)).is_compressed(),
                refcnt,
                families[k].len(),
            ))
        });
        let Some((source_fam, source_fd)) = order
            .into_iter()
            .find_map(|k| self.open_replaceable(member(k)).map(|fd| (k, fd)))
        else {
            return;
        };
        let source_id = Identity::from(self.file(member(source_fam)));
        let source = (!self.opts.dry_run).then_some((&source_fd, source_id));
        let source_path = self
            .scan
            .path(self.file(member(source_fam)))
            .to_str()
            .map(str::to_owned);
        for (k, fam) in families.iter().enumerate() {
            if k == source_fam {
                continue;
            }
            let owned = self.owned_bytes(fam);
            let (done, old) = self.clone_files(source, source_path.clone(), fam, true);
            self.count_cloned(done.iter().map(|&(t, _)| t));
            if done.len() == fam.len() {
                if let Some(b) = owned {
                    self.stats.dedupe_freed.fetch_add(b, Ordering::Relaxed);
                }
                self.check_released(self.file(fam[0]), old, owned.unwrap_or(0));
            }
        }
    }

    /// Compresses the first file of `families[k]` and makes all files of `families` clones of
    /// the compressed copy. `owned` are the bytes each family owns, `None` for a family that
    /// shares some of its blocks with other files, `families[k]` included.
    fn compress_into_group(
        &self,
        families: &[Family],
        k: usize,
        owned: &[Option<u64>],
    ) -> io::Result<CompressionResult> {
        let first = families[k][0];
        let f = self.file(first);
        let dir = self.dir(f)?;
        let (prepared, new_alloc) = match compress::prepare_with_prediction(
            &dir,
            f,
            &self.opts.compression,
            self.rates,
            &self.stats.submitted_payload,
            self.access_predictions.get(first).copied(),
        )? {
            Outcome::Compressed {
                prepared,
                new_alloc,
                algorithm,
            } => {
                if self.opts.verbose {
                    eprintln!("compress {}: {algorithm:?}", self.scan.path(f).display());
                }
                (prepared, new_alloc)
            }
            Outcome::NotWorthIt => return Ok(CompressionResult::Incompressible),
            outcome => {
                self.access_rejected(outcome);
                return Ok(CompressionResult::AccessRejected);
            }
        };
        // The compressed copy is not in place yet, so nothing else can change it while it is
        // cloned. The file it replaces goes last, and only if the rest of its family was replaced.
        let source = prepared.as_ref().map(|p| (&p.fd, p.id));
        let dry_run = prepared.is_none();
        let mut cloned: Vec<usize> = Vec::new();
        let mut partial = false;
        let mut released: Vec<(usize, u64)> = Vec::new();
        // Replacing a family that shares its blocks frees little by itself, so it is replaced
        // first. Afterwards, the private size of the families it shares them with shows whether
        // files outside the scanned paths share them too.
        let mut shared: Vec<(usize, Option<Identity>)> = Vec::new();
        for j in (0..families.len()).filter(|&j| owned[j].is_none()) {
            shared.extend(self.clone_files(source, None, &families[j], false).0);
        }
        for (j, &owned_j) in owned.iter().enumerate() {
            let Some(owned) = owned_j else { continue };
            if j == k {
                continue;
            }
            let Some((&last, rest)) = families[j].split_last() else {
                continue;
            };
            match self.replace_all_but(source, rest, last, owned) {
                AllBut::Done(done) => {
                    let (last_done, _) = self.clone_files(source, None, &[last], false);
                    if last_done.is_empty() {
                        partial |= !done.is_empty();
                    } else {
                        cloned.push(last);
                        released.push((j, owned));
                    }
                    cloned.extend(done);
                }
                AllBut::Partial(done) => {
                    partial |= !done.is_empty();
                    cloned.extend(done);
                }
                AllBut::SharedOutside(left) => {
                    self.skip_shared_outside(&families[j]);
                    partial |= !left.is_empty();
                    cloned.extend(left);
                }
            }
        }
        let owned_k = owned[k].ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the compressed family shares its blocks",
            )
        })?;
        let first_replaced = match self.replace_all_but(source, &families[k][1..], first, owned_k) {
            AllBut::Done(done) => {
                cloned.extend(done);
                match prepared {
                    None => {
                        released.push((k, owned_k));
                        true
                    }
                    Some(p) => match self.mutate_with_identity(
                        JournalAction::Compress,
                        &self.scan.path(f),
                        f.size,
                        OpContext::for_file(f).with_hash(p.content_hash),
                        || p.commit(f, false),
                    ) {
                        Ok((replaced, _)) => {
                            self.report(f, replaced);
                            released.push((k, owned_k));
                            true
                        }
                        Err(e) => {
                            self.skip("compress", &self.scan.path(f), &e);
                            partial |= families[k].len() > 1;
                            false
                        }
                    },
                }
            }
            AllBut::Partial(done) => {
                partial = true;
                cloned.extend(done);
                false
            }
            AllBut::SharedOutside(left) => {
                self.skip_shared_outside(&families[k]);
                partial |= !left.is_empty();
                cloned.extend(left);
                false
            }
        };
        // If no family's blocks were freed, the compressed copy only takes space in addition to
        // the blocks that the families in `shared` keep allocated.
        if released.is_empty() && !dry_run && !shared.is_empty() {
            let left = match self.open_replaceable(first) {
                Some(fd) => self.restore(shared, &fd, first),
                None => shared.into_iter().map(|(t, _)| t).collect(),
            };
            partial |= !left.is_empty();
            cloned.extend(left);
        } else {
            cloned.extend(shared.into_iter().map(|(t, _)| t));
        }
        let used = !cloned.is_empty();
        self.count_cloned(cloned.into_iter());
        if partial && (used || first_replaced) {
            self.stats.partial_groups.fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "warning: some files identical to {} could not be replaced, so their blocks stay allocated besides the compressed copy",
                self.scan.path(f).display()
            );
        }
        if used || first_replaced {
            self.stats
                .optimized_logical_bytes
                .fetch_add(f.size, Ordering::Relaxed);
            self.stats.compressed_files.fetch_add(1, Ordering::Relaxed);
            self.stats
                .compressed_after
                .fetch_add(new_alloc, Ordering::Relaxed);
        }
        // `replace_all_but` checked that each released family's blocks are freed.
        for (j, owned) in released {
            if j == k {
                self.stats
                    .compressed_before
                    .fetch_add(owned, Ordering::Relaxed);
            } else {
                self.stats.dedupe_freed.fetch_add(owned, Ordering::Relaxed);
            }
        }
        Ok(CompressionResult::Applied)
    }
}

/// How replacing all files of a family but its last one went.
enum AllBut {
    /// The last one is the only file under the scanned paths that uses the family's blocks.
    Done(Vec<usize>),
    /// Only these files could be replaced.
    Partial(Vec<usize>),
    /// Files outside the scanned paths share the blocks, so the replaced files were made clones
    /// of the last one again, except these.
    SharedOutside(Vec<usize>),
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
