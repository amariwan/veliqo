use serde::Serialize;

/// Version of the serialized run report schema.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
/// Stable machine readable reason for a skipped operation.
pub enum ReasonCode {
    /// The file has shared extents outside the selected paths.
    SharedOutsidePaths,
    /// The live file no longer matches the state observed during planning.
    ChangedDuringRun,
    /// The file is open or mapped for writing.
    OpenOrMappedForWriting,
    /// A directory could not be enumerated safely.
    UnreadableDirectory,
    /// Mandatory protection excludes this file.
    ProtectedFile,
    /// The operation is not supported.
    Unsupported,
    /// A filesystem operation failed.
    IoError,
    /// A configured policy exclusion matched the file.
    PolicyExcluded,
    /// A policy decision denied the proposed operation.
    PolicyDenied,
    /// The access policy exhausted its allowed work budget.
    AccessBudget,
    /// Available system resources did not permit the work.
    ResourcePressure,
    /// An active workload caused the operation to be deferred.
    WorkloadActive,
    /// The configured cooldown has not elapsed.
    Cooldown,
    /// The submitted payload would exceed the configured budget.
    PayloadBudget,
    /// The state could not be determined.
    Unknown,
}

impl ReasonCode {
    /// Return the stable textual representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SharedOutsidePaths => "shared_outside_paths",
            Self::ChangedDuringRun => "changed_during_run",
            Self::OpenOrMappedForWriting => "open_or_mapped_for_writing",
            Self::UnreadableDirectory => "unreadable_directory",
            Self::ProtectedFile => "protected_file",
            Self::Unsupported => "unsupported",
            Self::IoError => "io_error",
            Self::PolicyExcluded => "policy_excluded",
            Self::PolicyDenied => "policy_denied",
            Self::AccessBudget => "access_budget",
            Self::ResourcePressure => "resource_pressure",
            Self::WorkloadActive => "workload_active",
            Self::Cooldown => "cooldown",
            Self::PayloadBudget => "payload_budget",
            Self::Unknown => "unknown",
        }
    }
}

// Serialize through `as_str` so the wire name and the display name stay one source of truth.
impl Serialize for ReasonCode {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

/// A skip with its typed reason and a human-readable detail.
///
/// Carrying the reason as data, instead of re-classifying a message later, keeps
/// producers and report consumers from drifting apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct SkipReason {
    /// Machine readable reason for the outcome.
    pub reason_code: ReasonCode,
    /// Human readable detail for the outcome.
    pub message: String,
}

impl SkipReason {
    /// Record a machine readable reason and a human readable explanation.
    pub fn new(reason_code: ReasonCode, message: impl Into<String>) -> Self {
        Self {
            reason_code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
/// A count of skipped items with a typed reason and detail.
pub struct SkipCount {
    /// Machine readable reason for the outcome.
    pub reason_code: ReasonCode,
    /// Human readable detail for the outcome.
    pub message: String,
    /// Number of occurrences represented by this record.
    pub count: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Discovery counts and filesystem space observations.
pub struct ScanReport {
    /// Number of files observed.
    pub files: u64,
    /// Number of directories observed.
    pub dirs: u64,
    /// Sum of logical file lengths, in bytes.
    pub logical_bytes: u64,
    /// Allocated bytes reported by the filesystem; shared blocks may be counted more than once.
    pub allocated_bytes: u64,
    /// Allocation observations cover eligible, distinct file identities only.
    #[serde(default)]
    pub storage_observed_files: u64,
    #[serde(default)]
    /// Number of files without reliable storage observations.
    pub storage_unknown_files: u64,
    /// Sum of shared logical ranges per file, including sharing with snapshots.
    /// None means at least one eligible file could not be measured reliably.
    #[serde(default)]
    pub shared_logical_bytes: Option<u64>,
    /// Per-file backing data extents, summed without cross-file deduplication.
    #[serde(default)]
    pub backing_extent_bytes: Option<u64>,
    /// Allocated bytes for files without reported shared blocks. This observation
    /// does not establish how much physical space an operation can reclaim.
    pub unshared_bytes: u64,
    /// Number of directories that could not be read.
    pub unreadable_dirs: u64,
    /// Number of files excluded by mandatory protection.
    pub skipped_protected_files: u64,
    /// Number of files skipped after a write activity check.
    pub skipped_open_for_writing: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Summary of duplicate groups selected for planning.
pub struct PlanReport {
    /// Number of files identified as duplicates.
    pub duplicate_files: usize,
    /// Number of duplicate groups and singleton entries.
    pub groups_and_singles: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Counters for operations attempted or completed during a run.
pub struct ActionReport {
    /// Number of files processed by whole-file cloning.
    pub cloned_files: u64,
    /// Logical bytes cloned; this is not physical space reclaimed.
    pub cloned_bytes: u64,
    /// Estimated allocation reduction attributed to deduplication.
    pub dedupe_freed_bytes: u64,
    /// Files with ranges accepted by native compare-and-share.
    #[serde(default)]
    pub range_shared_files: u64,
    /// Logical bytes accepted by the kernel, not physical savings.
    #[serde(default)]
    pub range_shared_bytes: u64,
    /// Candidate bytes in a dry run; no native sharing has occurred.
    #[serde(default)]
    pub range_planned_bytes: u64,
    /// Number of files compressed.
    pub compressed_files: u64,
    /// Allocation before compression, in bytes.
    pub compressed_before_bytes: u64,
    /// Allocation after compression, in bytes.
    pub compressed_after_bytes: u64,
    /// Number of files rejected as incompressible.
    pub incompressible_files: u64,
    /// Bytes associated with files found incompressible.
    pub incompressible_bytes: u64,
    /// Files materialized from transparent compression back to plain data.
    #[serde(default)]
    pub deoptimized_files: u64,
    /// Allocation before and after deoptimization.
    #[serde(default)]
    pub deoptimized_before_bytes: u64,
    #[serde(default)]
    /// Allocation after materialization, in bytes.
    pub deoptimized_after_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Counts of exceptional outcomes that require attention.
pub struct WarningReport {
    /// Number of changed files retained instead of replacing them.
    pub kept_changed_files: u64,
    /// Number of files still sharing storage.
    pub still_shared_files: u64,
    /// Logical bytes still shared.
    pub still_shared_bytes: u64,
    /// Number of groups only partly processed.
    pub partial_groups: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Free-space observations for one volume.
pub struct VolumeSpaceReport {
    /// Identifier used to group observations by filesystem.
    pub volume_id: String,
    /// Free space observed before execution, in bytes.
    pub free_before_bytes: Option<u64>,
    /// Free space observed after execution, in bytes.
    pub free_after_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Free-space observations and an estimate of reclaimed space.
pub struct SpaceReport {
    /// Free space observed before execution, in bytes.
    pub free_before_bytes: u64,
    /// Free space observed after execution, in bytes.
    pub free_after_bytes: u64,
    /// Estimated reduction from successful actions. Volume observations may
    /// differ because of snapshots, shared blocks and unrelated activity.
    pub freed_estimated_bytes: u64,
    /// Physical space proven attributable to this run. Volume deltas and
    /// per-file allocation changes alone cannot establish this value.
    pub physical_reclaimed_bytes: Option<u64>,
    /// Volume-wide observations may include unrelated filesystem activity.
    #[serde(default)]
    pub volumes: Vec<VolumeSpaceReport>,
}

#[derive(Debug, Clone, Default, Serialize)]
/// Elapsed run phase durations.
pub struct DurationReport {
    /// Elapsed discovery time in milliseconds.
    pub scan_ms: u128,
    /// Elapsed discovery time in nanoseconds, including submillisecond scans.
    pub scan_ns: u128,
    /// Elapsed planning time in milliseconds.
    pub plan_ms: u128,
    /// Elapsed execution time in milliseconds.
    pub execute_ms: u128,
    /// Total elapsed time in milliseconds.
    pub total_ms: u128,
}

#[derive(Debug, Clone, Serialize)]
/// Versioned result of an optimization or preview run.
pub struct RunReport {
    /// Version of the serialized report schema.
    pub schema_version: u32,
    /// Name of the tool that produced the report.
    pub tool: &'static str,
    /// Version of the producing tool or schema.
    pub version: &'static str,
    /// Whether this run only previews operations.
    pub dry_run: bool,
    /// Whether cancellation interrupted the run.
    pub interrupted: bool,
    /// Requested roots for this run.
    pub paths: Vec<String>,
    /// Discovery statistics for this run.
    pub scan: ScanReport,
    /// Planning statistics for this run.
    pub plan: PlanReport,
    /// Operations or execution counters for the run.
    pub actions: ActionReport,
    /// Exceptional execution outcomes.
    pub warnings: WarningReport,
    /// Skipped items grouped by reason.
    pub skipped: Vec<SkipCount>,
    /// Free-space observations and estimates.
    pub space: SpaceReport,
    /// Elapsed time for each phase.
    pub duration: DurationReport,
    /// Resource observations and efficiency ratios for the run.
    pub efficiency: crate::efficiency::EfficiencyReport,
}

impl RunReport {
    /// Serializes the report as JSON (schema v1).
    pub fn try_to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Serializes the report as JSON (schema v1).
    ///
    /// Every field of this report is a primitive or a sequence of them, so
    /// serialization cannot fail in practice. Should it ever fail, the error is
    /// kept in the output rather than discarded or turned into a panic.
    pub fn to_json(&self) -> String {
        self.try_to_json().unwrap_or_else(|error| {
            format!(
                "{{\"schema_version\":{},\"tool\":\"veliqo\",\"error\":{}}}",
                SCHEMA_VERSION,
                serde_json::Value::String(error.to_string())
            )
        })
    }
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
