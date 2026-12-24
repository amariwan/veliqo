//! Application coordination and report assembly.
pub use veliqo_domain::budget;
pub mod chunking;
pub mod portable;
pub mod sparse;
use veliqo_domain::report;
pub use veliqo_domain::report::RunReport;
#[derive(Debug, Clone, Default)]
/// Counts and storage observations collected during discovery.
pub struct ScanSummary {
    /// Number of files observed.
    pub files: u64,
    /// Number of directories observed.
    pub dirs: u64,
    /// Sum of logical file lengths, in bytes.
    pub logical_bytes: u64,
    /// Allocated bytes reported by the filesystem; shared blocks may be counted more than once.
    pub allocated_bytes: u64,
    /// Number of files with usable storage observations.
    pub storage_observed_files: u64,
    /// Number of files without reliable storage observations.
    pub storage_unknown_files: u64,
    /// Logical bytes in shared extents, when observable.
    pub shared_logical_bytes: Option<u64>,
    /// Sum of backing data extent lengths per file, which can count sharing twice.
    pub backing_extent_bytes: Option<u64>,
    /// Observed logical bytes in unshared extents.
    pub unshared_bytes: u64,
    /// Number of directories that could not be read.
    pub unreadable_dirs: u64,
    /// Number of files excluded by mandatory protection.
    pub skipped_protected_files: u64,
    /// Number of files skipped after a write activity check.
    pub skipped_open_for_writing: u64,
}
#[derive(Debug, Clone, Default)]
/// Counts produced by duplicate planning.
pub struct PlanSummary {
    /// Number of files identified as duplicates.
    pub duplicate_files: usize,
    /// Number of duplicate groups and singleton entries.
    pub groups_and_singles: usize,
}
#[derive(Debug, Clone, Default)]
/// Execution counters used to assemble a run report.
pub struct ActionSummary {
    /// Number of files processed by whole-file cloning.
    pub cloned_files: u64,
    /// Logical bytes cloned; this is not physical space reclaimed.
    pub cloned_bytes: u64,
    /// Estimated bytes attributed to deduplication.
    pub dedupe_freed_bytes: u64,
    /// Number of files with ranges accepted by the kernel.
    pub range_shared_files: u64,
    /// Logical bytes accepted for native range sharing.
    pub range_shared_bytes: u64,
    /// Candidate range bytes in a preview.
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
    /// Number of files materialized from compressed storage.
    pub deoptimized_files: u64,
    /// Allocation before materialization, in bytes.
    pub deoptimized_before_bytes: u64,
    /// Allocation after materialization, in bytes.
    pub deoptimized_after_bytes: u64,
}
#[derive(Debug, Clone, Default)]
/// Counts of results that need attention after execution.
pub struct WarningSummary {
    /// Number of changed files retained instead of replacing them.
    pub kept_changed_files: u64,
    /// Number of files still sharing storage.
    pub still_shared_files: u64,
    /// Logical bytes still shared.
    pub still_shared_bytes: u64,
    /// Number of groups only partly processed.
    pub partial_groups: u64,
}
#[derive(Debug, Clone, Default)]
/// Volume free-space observations and the estimated change during a run.
pub struct SpaceSummary {
    /// Free space observed before execution, in bytes.
    pub free_before_bytes: u64,
    /// Free space observed after execution, in bytes.
    pub free_after_bytes: u64,
    /// Estimated change in free space; other volume activity can affect it.
    pub freed_estimated_bytes: u64,
    /// Per-volume observations used for space accounting.
    pub volumes: Vec<report::VolumeSpaceReport>,
}
#[derive(Debug, Clone, Default)]
/// Elapsed time for each phase of a run.
pub struct DurationSummary {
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
#[derive(Debug, Clone)]
/// Inputs used to assemble the public run report.
pub struct ReportInput {
    /// Whether this run only previews operations.
    pub dry_run: bool,
    /// Whether cancellation interrupted the run.
    pub interrupted: bool,
    /// Requested roots for this run.
    pub paths: Vec<String>,
    /// Discovery statistics for this run.
    pub scan: ScanSummary,
    /// Planning statistics for this run.
    pub plan: PlanSummary,
    /// Operations or execution counters for the run.
    pub actions: ActionSummary,
    /// Exceptional execution outcomes.
    pub warnings: WarningSummary,
    /// Skipped items grouped by reason.
    pub skipped: Vec<report::SkipCount>,
    /// Free-space observations and estimates.
    pub space: SpaceSummary,
    /// Elapsed time for each phase.
    pub duration: DurationSummary,
}
/// Assemble a versioned run report from phase summaries.
pub fn build_report(input: ReportInput) -> RunReport {
    RunReport {
        efficiency: Default::default(),
        schema_version: report::SCHEMA_VERSION,
        tool: "veliqo",
        version: env!("CARGO_PKG_VERSION"),
        dry_run: input.dry_run,
        interrupted: input.interrupted,
        paths: input.paths,
        scan: report::ScanReport {
            files: input.scan.files,
            dirs: input.scan.dirs,
            logical_bytes: input.scan.logical_bytes,
            allocated_bytes: input.scan.allocated_bytes,
            storage_observed_files: input.scan.storage_observed_files,
            storage_unknown_files: input.scan.storage_unknown_files,
            shared_logical_bytes: input.scan.shared_logical_bytes,
            backing_extent_bytes: input.scan.backing_extent_bytes,
            unshared_bytes: input.scan.unshared_bytes,
            unreadable_dirs: input.scan.unreadable_dirs,
            skipped_protected_files: input.scan.skipped_protected_files,
            skipped_open_for_writing: input.scan.skipped_open_for_writing,
        },
        plan: report::PlanReport {
            duplicate_files: input.plan.duplicate_files,
            groups_and_singles: input.plan.groups_and_singles,
        },
        actions: report::ActionReport {
            cloned_files: input.actions.cloned_files,
            cloned_bytes: input.actions.cloned_bytes,
            dedupe_freed_bytes: input.actions.dedupe_freed_bytes,
            range_shared_files: input.actions.range_shared_files,
            range_shared_bytes: input.actions.range_shared_bytes,
            range_planned_bytes: input.actions.range_planned_bytes,
            compressed_files: input.actions.compressed_files,
            compressed_before_bytes: input.actions.compressed_before_bytes,
            compressed_after_bytes: input.actions.compressed_after_bytes,
            incompressible_files: input.actions.incompressible_files,
            incompressible_bytes: input.actions.incompressible_bytes,
            deoptimized_files: input.actions.deoptimized_files,
            deoptimized_before_bytes: input.actions.deoptimized_before_bytes,
            deoptimized_after_bytes: input.actions.deoptimized_after_bytes,
        },
        warnings: report::WarningReport {
            kept_changed_files: input.warnings.kept_changed_files,
            still_shared_files: input.warnings.still_shared_files,
            still_shared_bytes: input.warnings.still_shared_bytes,
            partial_groups: input.warnings.partial_groups,
        },
        skipped: input.skipped,
        space: report::SpaceReport {
            free_before_bytes: input.space.free_before_bytes,
            free_after_bytes: input.space.free_after_bytes,
            freed_estimated_bytes: input.space.freed_estimated_bytes,
            physical_reclaimed_bytes: None,
            volumes: input.space.volumes,
        },
        duration: report::DurationReport {
            scan_ms: input.duration.scan_ms,
            scan_ns: input.duration.scan_ns,
            plan_ms: input.duration.plan_ms,
            execute_ms: input.duration.execute_ms,
            total_ms: input.duration.total_ms,
        },
    }
}
pub mod partial;
