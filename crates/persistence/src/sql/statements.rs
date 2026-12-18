//! Embedded SQL statements for the typed registry.

/// Embedded SQL for `diagnostics.inspect.integrity_check`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const INSPECT_INTEGRITY_CHECK: &str =
    include_str!("../../sql/diagnostics/queries/inspect/integrity_check.sql");

/// SQL text for the files write row insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_WRITE_ROW_INSERT: &str =
    include_str!("../../sql/index/queries/files/write_row_insert.sql");
/// SQL text for the files prune delete statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_PRUNE_DELETE: &str = include_str!("../../sql/index/queries/files/prune_delete.sql");
/// SQL text for the files prune delete 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_PRUNE_DELETE_2: &str =
    include_str!("../../sql/index/queries/files/prune_delete_2.sql");
/// SQL text for the files prune select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_PRUNE_SELECT: &str = include_str!("../../sql/index/queries/files/prune_select.sql");
/// SQL text for the files prune pragma statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_PRUNE_PRAGMA: &str = include_str!("../../sql/index/queries/files/prune_pragma.sql");
/// SQL text for the files prune pragma 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_PRUNE_PRAGMA_2: &str =
    include_str!("../../sql/index/queries/files/prune_pragma_2.sql");
/// SQL text for the files prune delete 3 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_PRUNE_DELETE_3: &str =
    include_str!("../../sql/index/queries/files/prune_delete_3.sql");
/// SQL text for the files prune pragma 3 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_PRUNE_PRAGMA_3: &str =
    include_str!("../../sql/index/queries/files/prune_pragma_3.sql");
/// SQL text for the files remove file delete statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_REMOVE_FILE_DELETE: &str =
    include_str!("../../sql/index/queries/files/remove_file_delete.sql");
/// SQL text for the files remove file delete 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_REMOVE_FILE_DELETE_2: &str =
    include_str!("../../sql/index/queries/files/remove_file_delete_2.sql");
/// SQL text for the files checkpoint pragma statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_CHECKPOINT_PRAGMA: &str =
    include_str!("../../sql/index/queries/files/checkpoint_pragma.sql");
/// SQL text for the files observe volume delete statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OBSERVE_VOLUME_DELETE: &str =
    include_str!("../../sql/index/queries/files/observe_volume_delete.sql");
/// SQL text for the files observe volume delete 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OBSERVE_VOLUME_DELETE_2: &str =
    include_str!("../../sql/index/queries/files/observe_volume_delete_2.sql");
/// SQL text for the files remove all tree rows delete statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_REMOVE_ALL_TREE_ROWS_DELETE: &str =
    include_str!("../../sql/index/queries/files/remove_all_tree_rows_delete.sql");
/// SQL text for the files remove all tree rows delete 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_REMOVE_ALL_TREE_ROWS_DELETE_2: &str =
    include_str!("../../sql/index/queries/files/remove_all_tree_rows_delete_2.sql");
/// SQL text for the files compact pragma statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_COMPACT_PRAGMA: &str =
    include_str!("../../sql/index/queries/files/compact_pragma.sql");
/// SQL text for the files stats select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_STATS_SELECT: &str = include_str!("../../sql/index/queries/files/stats_select.sql");
/// SQL text for the files stats pragma statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_STATS_PRAGMA: &str = include_str!("../../sql/index/queries/files/stats_pragma.sql");
/// SQL text for the files load chunks bounded select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_LOAD_CHUNKS_BOUNDED_SELECT: &str =
    include_str!("../../sql/index/queries/files/load_chunks_bounded_select.sql");
/// Bounded chunk payloads for a batch of file identities.
pub const FILES_LOAD_CHUNKS_BATCH: &str =
    include_str!("../../sql/index/queries/files/load_chunks_batch.sql");
/// SQL text for the files visit chunks select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_VISIT_CHUNKS_SELECT: &str =
    include_str!("../../sql/index/queries/files/visit_chunks_select.sql");
/// SQL text for the files visit chunks select 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_VISIT_CHUNKS_SELECT_2: &str =
    include_str!("../../sql/index/queries/files/visit_chunks_select_2.sql");
/// SQL text for the files store chunks stream insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_STORE_CHUNKS_STREAM_INSERT: &str =
    include_str!("../../sql/index/queries/files/store_chunks_stream_insert.sql");
/// SQL text for the files store chunks stream delete statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_STORE_CHUNKS_STREAM_DELETE: &str =
    include_str!("../../sql/index/queries/files/store_chunks_stream_delete.sql");
/// SQL text for the files store chunks stream insert 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_STORE_CHUNKS_STREAM_INSERT_2: &str =
    include_str!("../../sql/index/queries/files/store_chunks_stream_insert_2.sql");
/// SQL text for the files drop update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_DROP_UPDATE: &str = include_str!("../../sql/index/queries/files/drop_update.sql");
/// SQL text for the files open configured pragma statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OPEN_CONFIGURED_PRAGMA: &str =
    include_str!("../../sql/index/queries/files/open_configured_pragma.sql");
/// SQL text for the files open configured pragma 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OPEN_CONFIGURED_PRAGMA_2: &str =
    include_str!("../../sql/index/queries/files/open_configured_pragma_2.sql");
/// SQL text for the files open configured select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OPEN_CONFIGURED_SELECT: &str =
    include_str!("../../sql/index/queries/files/open_configured_select.sql");
/// SQL text for the files open configured pragma 3 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OPEN_CONFIGURED_PRAGMA_3: &str =
    include_str!("../../sql/index/queries/files/open_configured_pragma_3.sql");
/// SQL text for the files open configured update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OPEN_CONFIGURED_UPDATE: &str =
    include_str!("../../sql/index/queries/files/open_configured_update.sql");
/// SQL text for the files open configured select 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OPEN_CONFIGURED_SELECT_2: &str =
    include_str!("../../sql/index/queries/files/open_configured_select_2.sql");
/// SQL text for the files open configured pragma 4 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OPEN_CONFIGURED_PRAGMA_4: &str =
    include_str!("../../sql/index/queries/files/open_configured_pragma_4.sql");
/// SQL text for the files open configured update 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_OPEN_CONFIGURED_UPDATE_2: &str =
    include_str!("../../sql/index/queries/files/open_configured_update_2.sql");
/// SQL text for the files begin run update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_BEGIN_RUN_UPDATE: &str =
    include_str!("../../sql/index/queries/files/begin_run_update.sql");
/// SQL text for the files begin run select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_BEGIN_RUN_SELECT: &str =
    include_str!("../../sql/index/queries/files/begin_run_select.sql");
/// SQL text for the access select profile statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const ACCESS_SELECT_PROFILE: &str =
    include_str!("../../sql/index/queries/access/select_profile.sql");
/// SQL text for the access select batch statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const ACCESS_SELECT_BATCH: &str =
    include_str!("../../sql/index/queries/access/select_batch.sql");
/// SQL text for the tree mark seen statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const TREE_MARK_SEEN: &str = include_str!("../../sql/index/queries/tree_mark_seen.sql");
/// SQL text for the files load hashes batch statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_LOAD_HASHES_BATCH: &str =
    include_str!("../../sql/index/queries/files/load_hashes_batch.sql");
/// SQL text for the access store profile statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const ACCESS_STORE_PROFILE: &str =
    include_str!("../../sql/index/queries/access/store_profile.sql");
/// SQL text for the access update profile statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const ACCESS_UPDATE_PROFILE: &str =
    include_str!("../../sql/index/queries/access/update_profile.sql");
/// SQL text for the access update same time statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const ACCESS_UPDATE_SAME_TIME: &str =
    include_str!("../../sql/index/queries/access/update_same_time.sql");
/// SQL text for the access update read counters statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const ACCESS_UPDATE_READ_COUNTERS: &str =
    include_str!("../../sql/index/queries/access/update_read_counters.sql");
/// Guarded update for a simple validated read profile.
pub const ACCESS_UPDATE_SIMPLE_READ: &str =
    include_str!("../../sql/index/queries/access/update_simple_read.sql");
/// Guarded update for a validated read with an advancing timestamp.
pub const ACCESS_UPDATE_ADVANCING_READ: &str =
    include_str!("../../sql/index/queries/access/update_advancing_read.sql");
/// SQL text for the access record accesses inner select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const ACCESS_RECORD_ACCESSES_INNER_SELECT: &str =
    include_str!("../../sql/index/queries/access/record_accesses_inner_select.sql");
/// Embedded SQL for `index.performance.performance_snapshot_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PERFORMANCE_PERFORMANCE_SNAPSHOT_SELECT: &str =
    include_str!("../../sql/index/queries/performance/performance_snapshot_select.sql");
/// Embedded SQL for `index.performance.record_performance_insert`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PERFORMANCE_RECORD_PERFORMANCE_INSERT: &str =
    include_str!("../../sql/index/queries/performance/record_performance_insert.sql");
/// Embedded SQL for `index.performance.record_performance_delete`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PERFORMANCE_RECORD_PERFORMANCE_DELETE: &str =
    include_str!("../../sql/index/queries/performance/record_performance_delete.sql");
/// Embedded SQL for `index.performance.record_performance_delete_2`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PERFORMANCE_RECORD_PERFORMANCE_DELETE_2: &str =
    include_str!("../../sql/index/queries/performance/record_performance_delete_2.sql");
/// Embedded SQL for `index.performance.latest_performance_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PERFORMANCE_LATEST_PERFORMANCE_SELECT: &str =
    include_str!("../../sql/index/queries/performance/latest_performance_select.sql");
/// Embedded SQL for `index.plans.plan_state_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_PLAN_STATE_SELECT: &str =
    include_str!("../../sql/index/queries/plans/plan_state_select.sql");
/// Embedded SQL for `index.plans.plan_member_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_PLAN_MEMBER_SELECT: &str =
    include_str!("../../sql/index/queries/plans/plan_member_select.sql");
/// Embedded SQL for `index.plans.plan_stamp_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_PLAN_STAMP_SELECT: &str =
    include_str!("../../sql/index/queries/plans/plan_stamp_select.sql");
/// Embedded SQL for `index.plans.plan_members_page_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_PLAN_MEMBERS_PAGE_SELECT: &str =
    include_str!("../../sql/index/queries/plans/plan_members_page_select.sql");
/// Embedded SQL for `index.plans.plan_members_page_select_2`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_PLAN_MEMBERS_PAGE_SELECT_2: &str =
    include_str!("../../sql/index/queries/plans/plan_members_page_select_2.sql");
/// Embedded SQL for `index.plans.unhashed_plan_members_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_UNHASHED_PLAN_MEMBERS_SELECT: &str =
    include_str!("../../sql/index/queries/plans/unhashed_plan_members_select.sql");
/// Embedded SQL for `index.plans.plan_size_count_up_to_two_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_PLAN_SIZE_COUNT_UP_TO_TWO_SELECT: &str =
    include_str!("../../sql/index/queries/plans/plan_size_count_up_to_two_select.sql");
/// Embedded SQL for `index.plans.visit_plan_candidates_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_VISIT_PLAN_CANDIDATES_SELECT: &str =
    include_str!("../../sql/index/queries/plans/visit_plan_candidates_select.sql");
/// Embedded SQL for `index.plans.write_plan_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_WRITE_PLAN_SELECT: &str =
    include_str!("../../sql/index/queries/plans/write_plan_select.sql");
/// Embedded SQL for `index.plans.write_plan_delete`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_WRITE_PLAN_DELETE: &str =
    include_str!("../../sql/index/queries/plans/write_plan_delete.sql");
/// Embedded SQL for `index.plans.write_plan_insert`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_WRITE_PLAN_INSERT: &str =
    include_str!("../../sql/index/queries/plans/write_plan_insert.sql");
/// Embedded SQL for `index.plans.write_plan_delete_2`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_WRITE_PLAN_DELETE_2: &str =
    include_str!("../../sql/index/queries/plans/write_plan_delete_2.sql");
/// Embedded SQL for `index.plans.write_plan_insert_2`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_WRITE_PLAN_INSERT_2: &str =
    include_str!("../../sql/index/queries/plans/write_plan_insert_2.sql");
/// Embedded SQL for `index.plans.write_plan_update`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const PLANS_WRITE_PLAN_UPDATE: &str =
    include_str!("../../sql/index/queries/plans/write_plan_update.sql");
/// Delete the materialized groups for a replaced plan.
pub const PLANS_DELETE_PLAN_GROUPS: &str =
    include_str!("../../sql/index/queries/plans/delete_plan_groups.sql");
/// Build the materialized groups for a replaced plan.
pub const PLANS_BUILD_PLAN_GROUPS: &str =
    include_str!("../../sql/index/queries/plans/build_plan_groups.sql");
/// Check whether another plan still has members.
pub const PLANS_HAS_PLAN_MEMBERS: &str =
    include_str!("../../sql/index/queries/plans/has_plan_members.sql");
/// SQL text for the queue store snapshot insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_STORE_SNAPSHOT_INSERT: &str =
    include_str!("../../sql/runtime/queries/queue/store_snapshot_insert.sql");
/// SQL text for the queue store snapshot select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_STORE_SNAPSHOT_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/store_snapshot_select.sql");
/// SQL text for the queue store snapshot update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_STORE_SNAPSHOT_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/store_snapshot_update.sql");
/// SQL text for the queue store snapshot update 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_STORE_SNAPSHOT_UPDATE_2: &str =
    include_str!("../../sql/runtime/queries/queue/store_snapshot_update_2.sql");
/// SQL text for the queue active select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_ACTIVE_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/active_select.sql");
/// SQL text for the queue snapshot select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_SNAPSHOT_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/snapshot_select.sql");
/// SQL text for the queue set enabled update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_SET_ENABLED_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/set_enabled_update.sql");
/// SQL text for the queue set paused update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_SET_PAUSED_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/set_paused_update.sql");
/// SQL text for the queue status select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_STATUS_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/status_select.sql");
/// SQL text for the queue jobs select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_JOBS_SELECT: &str = include_str!("../../sql/runtime/queries/queue/jobs_select.sql");
/// SQL text for the queue recover update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_RECOVER_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/recover_update.sql");
/// SQL text for the queue reconcile select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_RECONCILE_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/reconcile_select.sql");
/// SQL text for the queue reconcile delete statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_RECONCILE_DELETE: &str =
    include_str!("../../sql/runtime/queries/queue/reconcile_delete.sql");
/// SQL text for the queue reconcile delete 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_RECONCILE_DELETE_2: &str =
    include_str!("../../sql/runtime/queries/queue/reconcile_delete_2.sql");
/// SQL text for the queue reconcile insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_RECONCILE_INSERT: &str =
    include_str!("../../sql/runtime/queries/queue/reconcile_insert.sql");
/// SQL text for the queue discover insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_DISCOVER_INSERT: &str =
    include_str!("../../sql/runtime/queries/queue/discover_insert.sql");
/// SQL text for the queue next directory select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_NEXT_DIRECTORY_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/next_directory_select.sql");
/// SQL text for the queue expand delete statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_EXPAND_DELETE: &str =
    include_str!("../../sql/runtime/queries/queue/expand_delete.sql");
/// SQL text for the queue expand insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_EXPAND_INSERT: &str =
    include_str!("../../sql/runtime/queries/queue/expand_insert.sql");
/// SQL text for the queue expand update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_EXPAND_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/expand_update.sql");
/// SQL text for the queue candidates select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_CANDIDATES_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/candidates_select.sql");
/// SQL text for the queue has pending select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_HAS_PENDING_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/has_pending_select.sql");
/// SQL text for the queue enqueue with cooldown select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_ENQUEUE_WITH_COOLDOWN_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/enqueue_with_cooldown_select.sql");
/// SQL text for the queue enqueue with cooldown insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_ENQUEUE_WITH_COOLDOWN_INSERT: &str =
    include_str!("../../sql/runtime/queries/queue/enqueue_with_cooldown_insert.sql");
/// SQL text for the queue record observation insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_RECORD_OBSERVATION_INSERT: &str =
    include_str!("../../sql/runtime/queries/queue/record_observation_insert.sql");
/// SQL text for the queue hint priority insert statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_HINT_PRIORITY_INSERT: &str =
    include_str!("../../sql/runtime/queries/queue/hint_priority_insert.sql");
/// SQL text for the queue hint priority update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_HINT_PRIORITY_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/hint_priority_update.sql");
/// SQL text for the queue hint priority delete statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_HINT_PRIORITY_DELETE: &str =
    include_str!("../../sql/runtime/queries/queue/hint_priority_delete.sql");
/// SQL text for the queue hint priority delete 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_HINT_PRIORITY_DELETE_2: &str =
    include_str!("../../sql/runtime/queries/queue/hint_priority_delete_2.sql");
/// SQL text for the queue claim select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_CLAIM_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/claim_select.sql");
/// SQL text for the queue claim update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_CLAIM_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/claim_update.sql");
/// SQL text for the queue finish update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_FINISH_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/finish_update.sql");
/// SQL text for the queue finish update 2 statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_FINISH_UPDATE_2: &str =
    include_str!("../../sql/runtime/queries/queue/finish_update_2.sql");
/// SQL text for the queue cancel update statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_CANCEL_UPDATE: &str =
    include_str!("../../sql/runtime/queries/queue/cancel_update.sql");
/// SQL text for the queue is cancelled select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_IS_CANCELLED_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/is_cancelled_select.sql");
/// SQL text for the queue should stop select statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_SHOULD_STOP_SELECT: &str =
    include_str!("../../sql/runtime/queries/queue/should_stop_select.sql");
/// Embedded SQL for `diagnostics.inspect.schema_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const INSPECT_SCHEMA_SELECT: &str =
    include_str!("../../sql/diagnostics/queries/inspect/schema_select.sql");
/// Embedded SQL for `diagnostics.inspect.tables_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const INSPECT_TABLES_SELECT: &str =
    include_str!("../../sql/diagnostics/queries/inspect/tables_select.sql");
/// Embedded SQL for `diagnostics.inspect.stats_pragma`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const INSPECT_STATS_PRAGMA: &str =
    include_str!("../../sql/diagnostics/queries/inspect/stats_pragma.sql");
/// Embedded SQL for `diagnostics.inspect.stats_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const INSPECT_STATS_SELECT: &str =
    include_str!("../../sql/diagnostics/queries/inspect/stats_select.sql");
/// Embedded SQL for `diagnostics.inspect.render_schema_select`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const INSPECT_RENDER_SCHEMA_SELECT: &str =
    include_str!("../../sql/diagnostics/queries/inspect/render_schema_select.sql");
/// SQL text for the files read row statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_READ_ROW: &str = include_str!("../../sql/index/queries/files/read_row.sql");
/// Embedded SQL for `diagnostics.inspect.table_columns`; see the [registry](crate::sql::REGISTRY) for bindings.
pub const INSPECT_TABLE_COLUMNS: &str =
    include_str!("../../sql/diagnostics/queries/table_columns.sql");
/// SQL text for the files chunk params state statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_CHUNK_PARAMS_STATE: &str =
    include_str!("../../sql/index/queries/files/chunk_params_state.sql");
/// SQL text for the files chunk params record statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const FILES_CHUNK_PARAMS_RECORD: &str =
    include_str!("../../sql/index/queries/files/chunk_params_record.sql");
