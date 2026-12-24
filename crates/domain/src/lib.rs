//! Platform independent Veliqo types, reports and filesystem contracts.

#![forbid(unsafe_code)]
pub mod budget;
pub mod efficiency;
pub mod opstate;
/// Versioned run reports and stable reason codes.
pub mod report;
pub use opstate::{OpState, OpTransition, TransitionError};
pub use report::SCHEMA_VERSION;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
/// Reason text for blocks shared with files outside the requested paths.
pub const SHARED_OUTSIDE: &str = "files outside the given paths share its blocks";
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
/// Set the process wide interruption flag read by long running work.
pub fn set_interrupted(value: bool) {
    INTERRUPTED.store(value, Ordering::Relaxed);
}
/// Return whether the process wide interruption flag is set.
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}
/// Format a byte count using binary size units.
pub fn size(b: u64) -> String {
    Bytes::new(b).to_string()
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
/// A byte count with a human readable display format.
pub struct Bytes(u64);
impl Bytes {
    /// A byte count of zero.
    pub const ZERO: Self = Self(0);
    /// Construct a `Bytes` from the supplied value.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// Return the value stored in this `Bytes`.
    pub const fn get(self) -> u64 {
        self.0
    }
    /// Subtract the other value, stopping at zero.
    pub fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}
impl From<u64> for Bytes {
    fn from(v: u64) -> Self {
        Self(v)
    }
}
impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.0;
        match b {
            b if b >= 1 << 30 => write!(f, "{:.2} GiB", b as f64 / (1u64 << 30) as f64),
            b if b >= 1 << 20 => write!(f, "{:.1} MiB", b as f64 / (1u64 << 20) as f64),
            _ => write!(f, "{:.0} KiB", b as f64 / 1024.0),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
/// A filesystem device identifier as reported by the host.
pub struct DeviceId(u32);
impl DeviceId {
    /// Construct a `DeviceId` from the supplied value.
    pub const fn new(value: u32) -> Self {
        Self(value)
    }
    /// Return the value stored in this `DeviceId`.
    pub const fn get(self) -> u32 {
        self.0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
/// An inode identifier within a filesystem device.
pub struct InodeId(u64);
impl InodeId {
    /// Construct a `InodeId` from the supplied value.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
    /// Return the value stored in this `InodeId`.
    pub const fn get(self) -> u64 {
        self.0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
/// Identity and timestamps used to detect changes before mutation.
pub struct FileIdentity {
    /// Device identifier for the file.
    pub device: DeviceId,
    /// Inode identifier within the device.
    pub inode: InodeId,
    /// File size in bytes.
    pub size: Bytes,
    /// Seconds component of the change timestamp.
    pub ctime_sec: i64,
    /// Nanoseconds component of the change timestamp.
    pub ctime_nsec: i64,
    /// Seconds component of the modification timestamp.
    pub mtime_sec: i64,
    /// Nanoseconds component of the modification timestamp.
    pub mtime_nsec: i64,
    /// Filesystem or index generation used to detect stale observations.
    pub generation: u32,
}
#[derive(Debug, Clone, PartialEq, Eq)]
/// Decision and the reasons that explain it.
pub struct Decision {
    /// Whether policy permits the proposed action.
    pub allowed: bool,
    /// Machine readable reasons for the decision.
    pub reason_codes: Vec<report::ReasonCode>,
    /// Human readable explanations for the decision.
    pub notes: Vec<String>,
}
impl Decision {
    /// Construct an allowed decision with no denial reasons.
    pub fn allow() -> Self {
        Self {
            allowed: true,
            reason_codes: Vec::new(),
            notes: Vec::new(),
        }
    }
    /// Construct a denied decision with its reason and explanation.
    pub fn deny(reason: report::ReasonCode, note: impl Into<String>) -> Self {
        Self {
            allowed: false,
            reason_codes: vec![reason],
            notes: vec![note.into()],
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
/// An operation or skip proposed by planning.
pub enum PlannedAction {
    /// Share storage among files in a duplicate group.
    CloneGroup {
        #[doc = "Number or list of files participating in the group."]
        members: usize,
    },
    /// Compress one eligible file.
    CompressFile,
    /// Do not execute the proposed action.
    Skip {
        #[doc = "Reason execution stopped or was skipped."]
        reason: report::ReasonCode,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
/// Actions proposed for an optimization run.
pub struct OptimizationPlan {
    /// Operations or execution counters for the run.
    pub actions: Vec<PlannedAction>,
}
impl OptimizationPlan {
    /// Construct an empty value.
    pub fn empty() -> Self {
        Self {
            actions: Vec::new(),
        }
    }
}
#[derive(Debug, Clone, Default, PartialEq)]
/// Optional resource observations; unavailable signals remain unknown.
pub struct ResourceSnapshot {
    /// Available disk, in bytes.
    pub available_disk_bytes: Option<u64>,
    /// Whether low power mode is active, if the platform reports it.
    pub low_power_mode: Option<bool>,
    /// Platform thermal state, when available.
    pub thermal_level: Option<String>,
    /// Logical CPUs usable by the process.
    pub parallelism: Option<usize>,
    /// One-minute load average, where the platform reports it.
    pub load_average: Option<f64>,
    /// Memory the system can hand out without swapping, where reported.
    pub available_memory_bytes: Option<u64>,
}

impl ResourceSnapshot {
    /// Advisory pressure signals used to defer background work.
    pub fn pressure_reason(&self) -> Option<&'static str> {
        if self.low_power_mode == Some(true) {
            return Some("low power mode");
        }
        if matches!(self.thermal_level.as_deref(), Some("serious" | "critical")) {
            return Some("thermal pressure");
        }
        if self
            .available_memory_bytes
            .is_some_and(|n| n < 512 * 1024 * 1024)
        {
            return Some("low available memory");
        }
        if let (Some(load), Some(cpus)) = (self.load_average, self.parallelism)
            && cpus > 0
            && load >= cpus as f64
        {
            return Some("high system load");
        }
        None
    }
}

/// Whether a journal record marks the start or the end of a run, or one
/// mutation inside it.
///
/// A run whose start has no matching end was interrupted or crashed, which is
/// what run-level recovery looks for. Operation records additionally describe
/// which file a mutation was working on, which is what per-operation recovery
/// reports. Operation records never end a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalPhase {
    /// Work has started.
    Started,
    /// A record describing an individual operation.
    Operation,
    #[default]
    /// The operation reached its final state.
    Finished,
}

/// What a journaled operation does to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalAction {
    /// Share matching file contents.
    Deduplicate,
    /// Apply native compression to a file.
    Compress,
    /// Remove native compression from a file.
    Decompress,
}

/// Whether an operation record opens or settles a mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalOutcome {
    /// Work has started.
    Started,
    /// Work completed.
    Completed,
    /// Work failed.
    Failed,
}

/// The identity of a file at the moment an operation started, recorded in
/// the journal so recovery can establish whether the operation took effect.
///
/// Equality with the identity observed by a later scan means the target
/// was not replaced: a replacement always creates a new inode, and writes
/// through a descriptor change the ctime and generation. Records written
/// before this field existed have no identity and can never establish
/// completion; recovery treats them as blocked (fail-closed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JournalIdentity {
    /// Device identifier recorded for the file.
    pub dev: u32,
    /// Inode number recorded for the file.
    pub ino: u64,
    /// File size in bytes.
    pub size: u64,
    /// Seconds component of the change timestamp.
    pub ctime_sec: i64,
    /// Nanoseconds component of the change timestamp.
    pub ctime_nsec: i64,
    /// Seconds component of the modification timestamp.
    pub mtime_sec: i64,
    /// Nanoseconds component of the modification timestamp.
    pub mtime_nsec: i64,
    /// Filesystem or index generation used to detect stale observations.
    pub generation: u32,
}

/// One mutation that a run may have started but not settled.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JournalOperation {
    /// Operation requested for the file.
    pub action: JournalAction,
    /// The file that is mutated.
    pub target: String,
    /// The file whose blocks are shared into the target, for deduplication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Bytes the operation intended to share or compress.
    pub bytes: u64,
    /// Latest recorded outcome of the operation.
    pub outcome: JournalOutcome,
    /// Identity of the target when the operation started, if recorded.
    /// Absent on records written before recovery identity existed; those
    /// operations can never be classified as completed or retryable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<JournalIdentity>,
    /// BLAKE3 (hex) of the target's logical content when the operation
    /// started, when the executor could establish it before mutating.
    /// Recovery requires it to match the target's current content
    /// before classifying an interrupted operation as `Complete`;
    /// changed identity alone is never proof of success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
}

impl JournalOperation {
    /// The typed state of this operation, derived from its outcome.
    ///
    /// A start record leaves the operation `Running`; a settlement leaves
    /// it `Completed` or `Failed`.
    pub fn state(&self) -> OpState {
        match self.outcome {
            JournalOutcome::Started => OpState::Running,
            JournalOutcome::Completed => OpState::Completed,
            JournalOutcome::Failed => OpState::Failed,
        }
    }
}

/// Filesystem-wide observations for the first requested root. Other activity,
/// snapshots and delayed allocation can change these values.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JournalAllocation {
    /// Root path associated with the allocation observation.
    pub root: String,
    /// Free space observed before execution, in bytes.
    pub free_before_bytes: Option<u64>,
    /// Free space observed after execution, in bytes.
    pub free_after_bytes: Option<u64>,
    /// Submitted payload, in bytes.
    pub submitted_payload_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
/// A persisted record describing a filesystem operation and its state.
pub struct JournalRecord {
    /// Version of the serialized report schema.
    pub schema_version: u32,
    /// Timestamp unix, in milliseconds.
    pub timestamp_unix_ms: u128,
    /// Whether cancellation interrupted the run.
    pub interrupted: bool,
    /// Estimated change in free space; other volume activity can affect it.
    pub freed_estimated_bytes: u64,
    /// Records written before the field existed describe completed runs.
    #[serde(default)]
    pub phase: JournalPhase,
    /// Present on [`JournalPhase::Operation`] records and absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<JournalOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Optional allocation observation attached to the record.
    pub allocation: Option<JournalAllocation>,
}

impl JournalRecord {
    /// Create a journal record for the start of a run at the supplied Unix timestamp.
    pub fn started(timestamp_unix_ms: u128) -> Self {
        Self {
            schema_version: crate::SCHEMA_VERSION,
            timestamp_unix_ms,
            interrupted: false,
            freed_estimated_bytes: 0,
            phase: JournalPhase::Started,
            operation: None,
            allocation: None,
        }
    }

    /// Create a journal record for a completed run.
    pub fn finished(
        timestamp_unix_ms: u128,
        interrupted: bool,
        freed_estimated_bytes: u64,
    ) -> Self {
        Self {
            schema_version: crate::SCHEMA_VERSION,
            timestamp_unix_ms,
            interrupted,
            freed_estimated_bytes,
            phase: JournalPhase::Finished,
            operation: None,
            allocation: None,
        }
    }

    /// Create a journal record for the supplied operation.
    pub fn operation(timestamp_unix_ms: u128, operation: JournalOperation) -> Self {
        Self {
            schema_version: crate::SCHEMA_VERSION,
            timestamp_unix_ms,
            interrupted: false,
            freed_estimated_bytes: 0,
            phase: JournalPhase::Operation,
            operation: Some(operation),
            allocation: None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
/// Errors in domain validation or state transitions.
pub enum DomainError {
    /// Invalid domain input described by the supplied message.
    Invalid(&'static str),
}
impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(msg) => write!(f, "invalid value: {msg}"),
        }
    }
}
impl std::error::Error for DomainError {}
/// Filesystem path used in a report.
pub type ReportPath = PathBuf;

pub mod access;

pub mod certificate;

/// Authorization state machine for native mutations.
pub mod safety;

pub mod filesystem;

pub mod fingerprint;

pub mod optimization;

pub mod progress;
