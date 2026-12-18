//! Statements owned by the content index.

use super::QueryDef;

macro_rules! queries {
    ($($variant:ident => $name:literal, $description:literal, $subsystem:literal, $sql:expr, $params:literal, $rows:literal;)*) => {
        /// Stable identifiers for every registered index statement.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum QueryId {
            $(#[doc = $description] $variant,)*
        }

        impl QueryId {
            /// Every id, in registry order.
            pub const ALL: &'static [QueryId] = &[$(QueryId::$variant,)*];
            /// Number of identifiers in the registry.
            pub const COUNT: usize = Self::ALL.len();
        }

        /// Every registered index statement, in id order.
        pub const REGISTRY: &[QueryDef] = &[
            $(QueryDef {
                id: QueryId::$variant,
                name: $name,
                subsystem: $subsystem,
                description: $description,
                sql: $sql,
                params: $params,
                rows: $rows,
            },)*
        ];
    };
}

/// SQL text for the tree lookup statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const TREE_LOOKUP: &str = include_str!("../../sql/index/queries/tree_lookup.sql");
/// SQL text for the tree upsert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const TREE_UPSERT: &str = include_str!("../../sql/index/queries/tree_upsert.sql");
/// SQL text for the tree settle statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const TREE_SETTLE: &str = include_str!("../../sql/index/queries/tree_settle.sql");
/// SQL text for the tree dirty below statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const TREE_DIRTY_BELOW: &str = include_str!("../../sql/index/queries/tree_dirty_below.sql");
/// SQL text for the tree delete subtree statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const TREE_DELETE_SUBTREE: &str =
    include_str!("../../sql/index/queries/tree_delete_subtree.sql");
/// SQL text for the tree mark dirty statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const TREE_MARK_DIRTY: &str = include_str!("../../sql/index/queries/tree_mark_dirty.sql");
/// SQL text for the tree stream statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const TREE_STREAM: &str = include_str!("../../sql/index/queries/tree_stream.sql");
/// SQL text for the hashes upsert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const HASHES_UPSERT: &str = include_str!("../../sql/index/queries/hashes_upsert.sql");
/// SQL text for the prune stale files statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const PRUNE_STALE_FILES: &str = include_str!("../../sql/index/queries/prune_stale_files.sql");
/// SQL text for the prune budget files statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const PRUNE_BUDGET_FILES: &str = include_str!("../../sql/index/queries/prune_budget_files.sql");
/// SQL text for the prune budget tree statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const PRUNE_BUDGET_TREE: &str = include_str!("../../sql/index/queries/prune_budget_tree.sql");
/// SQL for marking tree rows before budget eviction.
pub const TREE_MARK_PRUNED: &str = include_str!("../../sql/index/queries/tree_mark_pruned.sql");
/// SQL text for the volume identity statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VOLUME_IDENTITY: &str = include_str!("../../sql/index/queries/volume_identity.sql");
/// SQL text for the volume touch statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VOLUME_TOUCH: &str = include_str!("../../sql/index/queries/volume_touch.sql");
/// SQL text for the volume upsert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VOLUME_UPSERT: &str = include_str!("../../sql/index/queries/volume_upsert.sql");
/// SQL text for the volume delete files statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VOLUME_DELETE_FILES: &str =
    include_str!("../../sql/index/queries/volume_delete_files.sql");
/// SQL text for the volume delete tree statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VOLUME_DELETE_TREE: &str = include_str!("../../sql/index/queries/volume_delete_tree.sql");

queries! {
    TreeLookup => "index.tree.lookup", "One recorded path unless invalidated", "index", TREE_LOOKUP, 1, true;
    TreeUpsert => "index.tree.upsert", "Record one observed path", "index", TREE_UPSERT, 11, false;
    TreeSettle => "index.tree.settle", "Clear an invalidation for an observed path", "index", TREE_SETTLE, 1, false;
    TreeDirtyBelow => "index.tree.dirty_below", "Whether an invalidation lies below a range", "index", TREE_DIRTY_BELOW, 2, true;
    TreeDeleteSubtree => "index.tree.delete_subtree", "Delete a path and its descendants", "index", TREE_DELETE_SUBTREE, 3, false;
    TreeMarkDirty => "index.tree.mark_dirty", "Force a fresh walk of a path", "index", TREE_MARK_DIRTY, 1, false;
    TreeStream => "index.tree.stream", "Bounded keyset pagination over a subtree", "index", TREE_STREAM, 4, true;
    HashesUpsert => "index.hashes.upsert", "Store one whole-file digest", "index", HASHES_UPSERT, 10, false;
    PruneStaleFiles => "index.prune.stale_files", "Delete fingerprint rows past retention", "index", PRUNE_STALE_FILES, 1, false;
    PruneBudgetFiles => "index.prune.budget_files", "Delete least recently used fingerprint rows", "index", PRUNE_BUDGET_FILES, 1, false;
    PruneBudgetTree => "index.prune.budget_tree", "Delete least recently seen tree rows", "index", PRUNE_BUDGET_TREE, 1, false;
    VolumeIdentity => "index.volume.identity", "Read a device number's filesystem identity", "index", VOLUME_IDENTITY, 2, true;
    VolumeTouch => "index.volume.touch", "Refresh a volume's last seen run", "index", VOLUME_TOUCH, 2, false;
    VolumeUpsert => "index.volume.upsert", "Record a volume identity", "index", VOLUME_UPSERT, 4, false;
    VolumeDeleteFiles => "index.volume.delete_files", "Discard a volume's fingerprint rows", "index", VOLUME_DELETE_FILES, 1, false;
    VolumeDeleteTree => "index.volume.delete_tree", "Discard a volume's tree rows", "index", VOLUME_DELETE_TREE, 1, false;
    FilesWriteRowInsert => "index.files.write_row_insert", "Index files write row insert", "index", super::statements::FILES_WRITE_ROW_INSERT, 11, false;
    FilesPruneDelete => "index.files.prune_delete", "Index files prune delete", "index", super::statements::FILES_PRUNE_DELETE, 1, false;
    FilesPruneDelete2 => "index.files.prune_delete_2", "Index files prune delete 2", "index", super::statements::FILES_PRUNE_DELETE_2, 1, false;
    FilesPruneSelect => "index.files.prune_select", "Index files prune select", "index", super::statements::FILES_PRUNE_SELECT, 0, true;
    FilesPrunePragma => "index.files.prune_pragma", "Index files prune pragma", "index", super::statements::FILES_PRUNE_PRAGMA, 0, true;
    FilesPrunePragma2 => "index.files.prune_pragma_2", "Index files prune pragma 2", "index", super::statements::FILES_PRUNE_PRAGMA_2, 0, true;
    FilesPruneDelete3 => "index.files.prune_delete_3", "Index files prune delete 3", "index", super::statements::FILES_PRUNE_DELETE_3, 1, false;
    FilesPrunePragma3 => "index.files.prune_pragma_3", "Index files prune pragma 3", "index", super::statements::FILES_PRUNE_PRAGMA_3, 0, false;
    FilesRemoveFileDelete => "index.files.remove_file_delete", "Index files remove file delete", "index", super::statements::FILES_REMOVE_FILE_DELETE, 2, false;
    FilesRemoveFileDelete2 => "index.files.remove_file_delete_2", "Index files remove file delete 2", "index", super::statements::FILES_REMOVE_FILE_DELETE_2, 2, false;
    FilesCheckpointPragma => "index.files.checkpoint_pragma", "Index files checkpoint pragma", "index", super::statements::FILES_CHECKPOINT_PRAGMA, 0, true;
    FilesObserveVolumeDelete => "index.files.observe_volume_delete", "Index files observe volume delete", "index", super::statements::FILES_OBSERVE_VOLUME_DELETE, 1, false;
    FilesObserveVolumeDelete2 => "index.files.observe_volume_delete_2", "Index files observe volume delete 2", "index", super::statements::FILES_OBSERVE_VOLUME_DELETE_2, 1, false;
    FilesRemoveAllTreeRowsDelete => "index.files.remove_all_tree_rows_delete", "Index files remove all tree rows delete", "index", super::statements::FILES_REMOVE_ALL_TREE_ROWS_DELETE, 0, false;
    FilesRemoveAllTreeRowsDelete2 => "index.files.remove_all_tree_rows_delete_2", "Index files remove all tree rows delete 2", "index", super::statements::FILES_REMOVE_ALL_TREE_ROWS_DELETE_2, 0, false;
    FilesCompactPragma => "index.files.compact_pragma", "Index files compact pragma", "index", super::statements::FILES_COMPACT_PRAGMA, 0, true;
    FilesStatsSelect => "index.files.stats_select", "Index files stats select", "index", super::statements::FILES_STATS_SELECT, 0, true;
    FilesStatsPragma => "index.files.stats_pragma", "Index files stats pragma", "index", super::statements::FILES_STATS_PRAGMA, 0, true;
    FilesLoadChunksBoundedSelect => "index.files.load_chunks_bounded_select", "Index files load chunks bounded select", "index", super::statements::FILES_LOAD_CHUNKS_BOUNDED_SELECT, 9, true;
    FilesLoadChunksBatch => "index.files.load_chunks_batch", "Read bounded chunks for file identities", "index", super::statements::FILES_LOAD_CHUNKS_BATCH, 4, true;
    FilesVisitChunksSelect => "index.files.visit_chunks_select", "Index files visit chunks select", "index", super::statements::FILES_VISIT_CHUNKS_SELECT, 8, true;
    FilesVisitChunksSelect2 => "index.files.visit_chunks_select_2", "Index files visit chunks select 2", "index", super::statements::FILES_VISIT_CHUNKS_SELECT_2, 3, true;
    FilesStoreChunksStreamInsert => "index.files.store_chunks_stream_insert", "Index files store chunks stream insert", "index", super::statements::FILES_STORE_CHUNKS_STREAM_INSERT, 9, false;
    FilesStoreChunksStreamDelete => "index.files.store_chunks_stream_delete", "Index files store chunks stream delete", "index", super::statements::FILES_STORE_CHUNKS_STREAM_DELETE, 2, false;
    FilesStoreChunksStreamInsert2 => "index.files.store_chunks_stream_insert_2", "Index files store chunks stream insert 2", "index", super::statements::FILES_STORE_CHUNKS_STREAM_INSERT_2, 4, false;
    FilesDropUpdate => "index.files.drop_update", "Index files drop update", "index", super::statements::FILES_DROP_UPDATE, 0, false;
    FilesOpenConfiguredPragma => "index.files.open_configured_pragma", "Index files open configured pragma", "index", super::statements::FILES_OPEN_CONFIGURED_PRAGMA, 0, true;
    FilesOpenConfiguredPragma2 => "index.files.open_configured_pragma_2", "Index files open configured pragma 2", "index", super::statements::FILES_OPEN_CONFIGURED_PRAGMA_2, 0, true;
    FilesOpenConfiguredSelect => "index.files.open_configured_select", "Index files open configured select", "index", super::statements::FILES_OPEN_CONFIGURED_SELECT, 0, true;
    FilesOpenConfiguredPragma3 => "index.files.open_configured_pragma_3", "Index files open configured pragma 3", "index", super::statements::FILES_OPEN_CONFIGURED_PRAGMA_3, 0, true;
    FilesOpenConfiguredUpdate => "index.files.open_configured_update", "Index files open configured update", "index", super::statements::FILES_OPEN_CONFIGURED_UPDATE, 1, false;
    FilesOpenConfiguredSelect2 => "index.files.open_configured_select_2", "Index files open configured select 2", "index", super::statements::FILES_OPEN_CONFIGURED_SELECT_2, 0, true;
    FilesOpenConfiguredPragma4 => "index.files.open_configured_pragma_4", "Index files open configured pragma 4", "index", super::statements::FILES_OPEN_CONFIGURED_PRAGMA_4, 0, true;
    FilesOpenConfiguredUpdate2 => "index.files.open_configured_update_2", "Index files open configured update 2", "index", super::statements::FILES_OPEN_CONFIGURED_UPDATE_2, 0, false;
    FilesBeginRunUpdate => "index.files.begin_run_update", "Index files begin run update", "index", super::statements::FILES_BEGIN_RUN_UPDATE, 0, false;
    FilesBeginRunSelect => "index.files.begin_run_select", "Index files begin run select", "index", super::statements::FILES_BEGIN_RUN_SELECT, 0, true;
    AccessSelectProfile => "index.access.select_profile", "Index access select profile", "index", super::statements::ACCESS_SELECT_PROFILE, 2, true;
    AccessStoreProfile => "index.access.store_profile", "Index access store profile", "index", super::statements::ACCESS_STORE_PROFILE, 17, false;
    AccessUpdateProfile => "index.access.update_profile", "Index access update profile", "index", super::statements::ACCESS_UPDATE_PROFILE, 12, false;
    AccessUpdateSameTime => "index.access.update_same_time", "Index access update same time", "index", super::statements::ACCESS_UPDATE_SAME_TIME, 11, false;
    AccessUpdateReadCounters => "index.access.update_read_counters", "Index access update read counters", "index", super::statements::ACCESS_UPDATE_READ_COUNTERS, 4, false;
    AccessUpdateSimpleRead => "index.access.update_simple_read", "Index access update simple read", "index", super::statements::ACCESS_UPDATE_SIMPLE_READ, 9, false;
    AccessRecordAccessesInnerSelect => "index.access.record_accesses_inner_select", "Index access record accesses inner select", "index", super::statements::ACCESS_RECORD_ACCESSES_INNER_SELECT, 2, true;
    PerformancePerformanceSnapshotSelect => "index.performance.performance_snapshot_select", "Index performance performance snapshot select", "index", super::statements::PERFORMANCE_PERFORMANCE_SNAPSHOT_SELECT, 0, true;
    PerformanceRecordPerformanceInsert => "index.performance.record_performance_insert", "Index performance record performance insert", "index", super::statements::PERFORMANCE_RECORD_PERFORMANCE_INSERT, 6, false;
    PerformanceRecordPerformanceDelete => "index.performance.record_performance_delete", "Index performance record performance delete", "index", super::statements::PERFORMANCE_RECORD_PERFORMANCE_DELETE, 2, false;
    PerformanceRecordPerformanceDelete2 => "index.performance.record_performance_delete_2", "Index performance record performance delete 2", "index", super::statements::PERFORMANCE_RECORD_PERFORMANCE_DELETE_2, 1, false;
    PerformanceLatestPerformanceSelect => "index.performance.latest_performance_select", "Index performance latest performance select", "index", super::statements::PERFORMANCE_LATEST_PERFORMANCE_SELECT, 3, true;
    PlansPlanStateSelect => "index.plans.plan_state_select", "Index plans plan state select", "index", super::statements::PLANS_PLAN_STATE_SELECT, 1, true;
    PlansPlanMemberSelect => "index.plans.plan_member_select", "Index plans plan member select", "index", super::statements::PLANS_PLAN_MEMBER_SELECT, 2, true;
    PlansPlanMembersPageSelect => "index.plans.plan_members_page_select", "Index plans plan members page select", "index", super::statements::PLANS_PLAN_MEMBERS_PAGE_SELECT, 3, true;
    PlansPlanMembersPageSelect2 => "index.plans.plan_members_page_select_2", "Index plans plan members page select 2", "index", super::statements::PLANS_PLAN_MEMBERS_PAGE_SELECT_2, 3, true;
    PlansUnhashedPlanMembersSelect => "index.plans.unhashed_plan_members_select", "Index plans unhashed plan members select", "index", super::statements::PLANS_UNHASHED_PLAN_MEMBERS_SELECT, 2, true;
    PlansPlanSizeCountUpToTwoSelect => "index.plans.plan_size_count_up_to_two_select", "Index plans plan size count up to two select", "index", super::statements::PLANS_PLAN_SIZE_COUNT_UP_TO_TWO_SELECT, 2, true;
    PlansVisitPlanCandidatesSelect => "index.plans.visit_plan_candidates_select", "Index plans visit plan candidates select", "index", super::statements::PLANS_VISIT_PLAN_CANDIDATES_SELECT, 1, true;
    PlansWritePlanSelect => "index.plans.write_plan_select", "Index plans write plan select", "index", super::statements::PLANS_WRITE_PLAN_SELECT, 1, true;
    PlansWritePlanDelete => "index.plans.write_plan_delete", "Index plans write plan delete", "index", super::statements::PLANS_WRITE_PLAN_DELETE, 1, false;
    PlansWritePlanInsert => "index.plans.write_plan_insert", "Index plans write plan insert", "index", super::statements::PLANS_WRITE_PLAN_INSERT, 3, false;
    PlansWritePlanDelete2 => "index.plans.write_plan_delete_2", "Index plans write plan delete 2", "index", super::statements::PLANS_WRITE_PLAN_DELETE_2, 2, true;
    PlansWritePlanInsert2 => "index.plans.write_plan_insert_2", "Index plans write plan insert 2", "index", super::statements::PLANS_WRITE_PLAN_INSERT_2, 5, false;
    PlansWritePlanUpdate => "index.plans.write_plan_update", "Index plans write plan update", "index", super::statements::PLANS_WRITE_PLAN_UPDATE, 3, false;
    PlansDeletePlanGroups => "index.plans.delete_plan_groups", "Delete groups for a replaced plan", "index", super::statements::PLANS_DELETE_PLAN_GROUPS, 1, false;
    PlansBuildPlanGroups => "index.plans.build_plan_groups", "Build groups for a replaced plan", "index", super::statements::PLANS_BUILD_PLAN_GROUPS, 1, false;
    PlansHasPlanMembers => "index.plans.has_plan_members", "Check for existing plan members", "index", super::statements::PLANS_HAS_PLAN_MEMBERS, 0, true;
    QueueStoreSnapshotInsert => "runtime.queue.store_snapshot_insert", "Runtime queue store snapshot insert", "runtime", super::statements::QUEUE_STORE_SNAPSHOT_INSERT, 3, false;
    QueueStoreSnapshotSelect => "runtime.queue.store_snapshot_select", "Runtime queue store snapshot select", "runtime", super::statements::QUEUE_STORE_SNAPSHOT_SELECT, 1, true;
    QueueStoreSnapshotUpdate => "runtime.queue.store_snapshot_update", "Runtime queue store snapshot update", "runtime", super::statements::QUEUE_STORE_SNAPSHOT_UPDATE, 2, false;
    QueueStoreSnapshotUpdate2 => "runtime.queue.store_snapshot_update_2", "Runtime queue store snapshot update 2", "runtime", super::statements::QUEUE_STORE_SNAPSHOT_UPDATE_2, 1, false;
    QueueActiveSelect => "runtime.queue.active_select", "Runtime queue active select", "runtime", super::statements::QUEUE_ACTIVE_SELECT, 0, true;
    QueueSnapshotSelect => "runtime.queue.snapshot_select", "Runtime queue snapshot select", "runtime", super::statements::QUEUE_SNAPSHOT_SELECT, 1, true;
    QueueSetEnabledUpdate => "runtime.queue.set_enabled_update", "Runtime queue set enabled update", "runtime", super::statements::QUEUE_SET_ENABLED_UPDATE, 1, false;
    QueueSetPausedUpdate => "runtime.queue.set_paused_update", "Runtime queue set paused update", "runtime", super::statements::QUEUE_SET_PAUSED_UPDATE, 1, false;
    QueueStatusSelect => "runtime.queue.status_select", "Runtime queue status select", "runtime", super::statements::QUEUE_STATUS_SELECT, 0, true;
    QueueJobsSelect => "runtime.queue.jobs_select", "Runtime queue jobs select", "runtime", super::statements::QUEUE_JOBS_SELECT, 1, true;
    QueueRecoverUpdate => "runtime.queue.recover_update", "Runtime queue recover update", "runtime", super::statements::QUEUE_RECOVER_UPDATE, 1, false;
    QueueReconcileSelect => "runtime.queue.reconcile_select", "Runtime queue reconcile select", "runtime", super::statements::QUEUE_RECONCILE_SELECT, 1, true;
    QueueReconcileDelete => "runtime.queue.reconcile_delete", "Runtime queue reconcile delete", "runtime", super::statements::QUEUE_RECONCILE_DELETE, 1, false;
    QueueReconcileDelete2 => "runtime.queue.reconcile_delete_2", "Runtime queue reconcile delete 2", "runtime", super::statements::QUEUE_RECONCILE_DELETE_2, 1, false;
    QueueReconcileInsert => "runtime.queue.reconcile_insert", "Runtime queue reconcile insert", "runtime", super::statements::QUEUE_RECONCILE_INSERT, 2, false;
    QueueDiscoverInsert => "runtime.queue.discover_insert", "Runtime queue discover insert", "runtime", super::statements::QUEUE_DISCOVER_INSERT, 2, false;
    QueueNextDirectorySelect => "runtime.queue.next_directory_select", "Runtime queue next directory select", "runtime", super::statements::QUEUE_NEXT_DIRECTORY_SELECT, 1, true;
    QueueExpandDelete => "runtime.queue.expand_delete", "Runtime queue expand delete", "runtime", super::statements::QUEUE_EXPAND_DELETE, 2, false;
    QueueExpandInsert => "runtime.queue.expand_insert", "Runtime queue expand insert", "runtime", super::statements::QUEUE_EXPAND_INSERT, 4, false;
    QueueExpandUpdate => "runtime.queue.expand_update", "Runtime queue expand update", "runtime", super::statements::QUEUE_EXPAND_UPDATE, 2, false;
    QueueCandidatesSelect => "runtime.queue.candidates_select", "Runtime queue candidates select", "runtime", super::statements::QUEUE_CANDIDATES_SELECT, 2, true;
    QueueHasPendingSelect => "runtime.queue.has_pending_select", "Runtime queue has pending select", "runtime", super::statements::QUEUE_HAS_PENDING_SELECT, 2, true;
    QueueEnqueueWithCooldownSelect => "runtime.queue.enqueue_with_cooldown_select", "Runtime queue enqueue with cooldown select", "runtime", super::statements::QUEUE_ENQUEUE_WITH_COOLDOWN_SELECT, 2, true;
    QueueEnqueueWithCooldownInsert => "runtime.queue.enqueue_with_cooldown_insert", "Runtime queue enqueue with cooldown insert", "runtime", super::statements::QUEUE_ENQUEUE_WITH_COOLDOWN_INSERT, 4, false;
    QueueRecordObservationInsert => "runtime.queue.record_observation_insert", "Runtime queue record observation insert", "runtime", super::statements::QUEUE_RECORD_OBSERVATION_INSERT, 4, false;
    AccessUpdateAdvancingRead => "index.access.update_advancing_read", "Index access update advancing read", "index", super::statements::ACCESS_UPDATE_ADVANCING_READ, 9, false;
    QueueHintPriorityInsert => "runtime.queue.hint_priority_insert", "Runtime queue hint priority insert", "runtime", super::statements::QUEUE_HINT_PRIORITY_INSERT, 4, false;
    QueueHintPriorityUpdate => "runtime.queue.hint_priority_update", "Runtime queue hint priority update", "runtime", super::statements::QUEUE_HINT_PRIORITY_UPDATE, 4, false;
    QueueHintPriorityDelete => "runtime.queue.hint_priority_delete", "Runtime queue hint priority delete", "runtime", super::statements::QUEUE_HINT_PRIORITY_DELETE, 1, false;
    QueueHintPriorityDelete2 => "runtime.queue.hint_priority_delete_2", "Runtime queue hint priority delete 2", "runtime", super::statements::QUEUE_HINT_PRIORITY_DELETE_2, 1, false;
    QueueClaimSelect => "runtime.queue.claim_select", "Runtime queue claim select", "runtime", super::statements::QUEUE_CLAIM_SELECT, 1, true;
    QueueClaimUpdate => "runtime.queue.claim_update", "Runtime queue claim update", "runtime", super::statements::QUEUE_CLAIM_UPDATE, 2, false;
    QueueFinishUpdate => "runtime.queue.finish_update", "Runtime queue finish update", "runtime", super::statements::QUEUE_FINISH_UPDATE, 4, false;
    QueueFinishUpdate2 => "runtime.queue.finish_update_2", "Runtime queue finish update 2", "runtime", super::statements::QUEUE_FINISH_UPDATE_2, 1, false;
    QueueCancelUpdate => "runtime.queue.cancel_update", "Runtime queue cancel update", "runtime", super::statements::QUEUE_CANCEL_UPDATE, 1, false;
    QueueIsCancelledSelect => "runtime.queue.is_cancelled_select", "Runtime queue is cancelled select", "runtime", super::statements::QUEUE_IS_CANCELLED_SELECT, 1, true;
    QueueShouldStopSelect => "runtime.queue.should_stop_select", "Runtime queue should stop select", "runtime", super::statements::QUEUE_SHOULD_STOP_SELECT, 1, true;
    InspectSchemaSelect => "diagnostics.inspect.schema_select", "Diagnostics inspect schema select", "diagnostics", super::statements::INSPECT_SCHEMA_SELECT, 0, true;
    InspectTablesSelect => "diagnostics.inspect.tables_select", "Diagnostics inspect tables select", "diagnostics", super::statements::INSPECT_TABLES_SELECT, 0, true;
    InspectStatsPragma => "diagnostics.inspect.stats_pragma", "Diagnostics inspect stats pragma", "diagnostics", super::statements::INSPECT_STATS_PRAGMA, 0, true;
    InspectStatsSelect => "diagnostics.inspect.stats_select", "Diagnostics inspect stats select", "diagnostics", super::statements::INSPECT_STATS_SELECT, 1, true;
    InspectRenderSchemaSelect => "diagnostics.inspect.render_schema_select", "Diagnostics inspect render schema select", "diagnostics", super::statements::INSPECT_RENDER_SCHEMA_SELECT, 0, true;
    FilesReadRow => "index.files.read_row", "Read one fingerprint by stable identity", "index", super::statements::FILES_READ_ROW, 2, true;
    InspectTableColumns => "diagnostics.inspect.table_columns", "Read table column names", "diagnostics", super::statements::INSPECT_TABLE_COLUMNS, 1, true;
    FilesChunkParamsState => "index.files.chunk_params_state", "Read chunk parameter consistency state", "index", super::statements::FILES_CHUNK_PARAMS_STATE, 0, true;
    FilesChunkParamsRecord => "index.files.chunk_params_record", "Record consistent chunk parameters", "index", super::statements::FILES_CHUNK_PARAMS_RECORD, 1, false;
    AccessSelectBatch => "index.access.select_batch", "Read a tile of up to 64 access profiles", "index", super::statements::ACCESS_SELECT_BATCH, 128, true;
    TreeMarkSeen => "index.tree.mark_seen", "Mark observed file identities as seen", "index", super::statements::TREE_MARK_SEEN, 3, false;
    FilesLoadHashesBatch => "index.files.load_hashes_batch", "Read hashes for a batch of file identities", "index", super::statements::FILES_LOAD_HASHES_BATCH, 2, true;
    InspectIntegrityCheck => "diagnostics.inspect.integrity_check", "Check database and index integrity", "diagnostics", super::statements::INSPECT_INTEGRITY_CHECK, 0, true;
    PlansPlanStampSelect => "index.plans.plan_stamp_select", "Read a content plan fingerprint", "index", super::statements::PLANS_PLAN_STAMP_SELECT, 2, true;
    TreeMarkPruned => "index.tree.mark_pruned", "Invalidate tree rows before eviction", "index", TREE_MARK_PRUNED, 1, false;
}

/// SQL text for the base schema statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const BASE_SCHEMA: &str = include_str!("../../sql/index/schema/base.sql");

/// SQL text for the finalize schema statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FINALIZE_SCHEMA: &str = include_str!("../../sql/index/schema/finalize.sql");

/// SQL text for the auto vacuum statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const AUTO_VACUUM: &str = include_str!("../../sql/index/schema/auto_vacuum.sql");

/// SQL text for the migrate generation statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const MIGRATE_GENERATION: &str = include_str!("../../sql/index/migrations/002_generation.sql");

/// SQL text for the version 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VERSION_2: &str = include_str!("../../sql/index/migrations/version_2.sql");

/// SQL text for the version 3 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VERSION_3: &str = include_str!("../../sql/index/migrations/version_3.sql");

/// SQL text for the version 4 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VERSION_4: &str = include_str!("../../sql/index/migrations/version_4.sql");

/// SQL text for the version 5 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VERSION_5: &str = include_str!("../../sql/index/migrations/version_5.sql");

/// SQL text for the version 6 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VERSION_6: &str = include_str!("../../sql/index/migrations/version_6.sql");

/// SQL text for the version 7 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VERSION_7: &str = include_str!("../../sql/index/migrations/version_7.sql");
/// SQL text for the chunk parameters statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const CHUNK_PARAMETERS: &str = include_str!("../../sql/index/schema/chunk_parameters.sql");
/// SQL text for the version 8 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const VERSION_8: &str = include_str!("../../sql/index/migrations/version_8.sql");
