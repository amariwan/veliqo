//! Durable runtime state. SQLite transactions define the crash boundary.
use crate::sql::{METRICS, SqlConnectionExt, index::QueryId};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

fn db_error(error: rusqlite::Error) -> io::Error {
    io::Error::other(error)
}

/// Resolve the platform directory used for persistent state.
pub fn state_directory() -> io::Result<PathBuf> {
    super::default_cache_path()
        .and_then(|path| path.parent().map(|p| p.join("runtime")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no user state directory"))
}

/// Create the directory and its parents if needed.
pub fn ensure_directory(path: &Path) -> io::Result<()> {
    if !path.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(path)?;
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "state directory must be a real directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and does not change process state.
        let owner = unsafe { libc::geteuid() };
        if metadata.uid() != owner || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "state directory must be owned by the current user and have mode 0700",
            ));
        }
    }
    Ok(())
}

fn open_database(path: &Path) -> io::Result<Connection> {
    // macOS commonly exposes temporary directories through /var -> /private/var.
    // SQLite's NOFOLLOW also rejects symlinks in ancestors. Resolve the parent
    // without following the database file itself, which must remain protected.
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "database has no parent"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "database has no filename"))?;
    let path = fs::canonicalize(parent)?.join(name);
    Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(db_error)
}

/// A separate SQLite file provides an OS-released lock, even after a crash.
/// Never delete lock files: replacing a locked inode would defeat exclusion.
pub struct ProcessLock {
    _connection: Connection,
}

impl ProcessLock {
    /// Acquire the process lock at the given path. Returns an error if another owner holds it.
    pub fn acquire(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            ensure_directory(parent)?;
        }
        let connection = open_database(path)?;
        connection.busy_timeout(Duration::ZERO).map_err(db_error)?;
        connection
            .execute_batch(include_str!("../sql/runtime/queries/process_lock.sql"))
            .map_err(|error| {
                if matches!(
                    error.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                ) {
                    io::Error::new(io::ErrorKind::WouldBlock, "runtime lock is held")
                } else {
                    db_error(error)
                }
            })?;
        Ok(Self {
            _connection: connection,
        })
    }
}

#[derive(Debug, Clone)]
/// A point-in-time view of persisted runtime state.
pub struct Snapshot {
    /// Persistent identifier of this configuration snapshot.
    pub id: i64,
    /// Serialized runtime configuration.
    pub config: String,
    /// Optional serialized policy configuration.
    pub policy: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Persisted lifecycle state of a runtime job.
pub enum JobState {
    /// The job is waiting for a worker.
    Queued,
    /// A worker has claimed the job.
    Running,
    /// The job is waiting for its next attempt.
    Retry,
    /// Work completed.
    Completed,
    /// Work stopped after cancellation.
    Cancelled,
    /// Work failed.
    Failed,
}

impl std::fmt::Display for JobState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Retry => "retry",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        })
    }
}

#[derive(Debug, Clone)]
/// A queued runtime task and its scheduling information.
pub struct Job {
    /// Persistent identifier of this job.
    pub id: i64,
    /// Root path assigned to the queued job.
    pub path: String,
    /// Identifier of the configuration snapshot for this job.
    pub snapshot: i64,
    /// Number of attempts already made.
    pub attempts: u32,
}

#[derive(Debug, Clone)]
/// Public view of a runtime job.
pub struct JobInfo {
    /// Persistent identifier of this job.
    pub id: i64,
    /// Root path assigned to the persisted job.
    pub path: String,
    /// Current persisted job state.
    pub state: JobState,
    /// Number of attempts recorded for the job.
    pub attempts: u32,
    /// Earliest scheduled execution time.
    pub due: i64,
    /// Last recorded error, if any.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy)]
/// Runtime status and activity information.
pub struct Status {
    /// Whether autonomous processing is enabled.
    pub enabled: bool,
    /// Whether the runtime is paused.
    pub paused: bool,
    /// Number of queued jobs.
    pub queued: u64,
    /// Number of running jobs.
    pub running: u64,
    /// Number of completed work items.
    pub completed: u64,
    /// Number of failed jobs.
    pub failed: u64,
    /// Number of cancelled jobs.
    pub cancelled: u64,
}

const QUEUE_APPLICATION_ID: i64 = crate::sql::migrations::QUEUE_APPLICATION_ID;
const QUEUE_VERSION: i64 = crate::sql::migrations::QUEUE_VERSION;

type SchemaObject = (String, String, String, Option<String>);

fn schema_objects(connection: &Connection) -> rusqlite::Result<Vec<SchemaObject>> {
    let mut statement = connection.prepare(crate::sql::statements::INSPECT_RENDER_SCHEMA_SELECT)?;
    METRICS.timed(QueryId::InspectRenderSchemaSelect, || {
        statement
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect()
    })
}

/// Rejects foreign or future databases before changing their journal mode.
fn initialize_queue(connection: &Connection) -> io::Result<()> {
    connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(db_error)?;
    connection
        .pragma_update(None, "synchronous", "FULL")
        .map_err(db_error)?;
    let transaction =
        Transaction::new_unchecked(connection, TransactionBehavior::Immediate).map_err(db_error)?;
    let application: i64 = transaction
        .pragma_query_value(None, "application_id", |row| row.get(0))
        .map_err(db_error)?;
    let version: i64 = transaction
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(db_error)?;
    let objects = schema_objects(&transaction).map_err(db_error)?;
    match (application, version) {
        (QUEUE_APPLICATION_ID, QUEUE_VERSION) => {}
        (0, 0) => {
            if !objects.is_empty() {
                let reference = Connection::open_in_memory().map_err(db_error)?;
                reference
                    .execute_batch(crate::sql::runtime::SCHEMA)
                    .map_err(db_error)?;
                if objects != schema_objects(&reference).map_err(db_error)? {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "foreign runtime database",
                    ));
                }
            } else {
                transaction
                    .execute_batch(crate::sql::runtime::SCHEMA)
                    .map_err(db_error)?;
            }
            transaction
                .execute_batch(crate::sql::runtime::FINALIZE)
                .map_err(db_error)?;
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported runtime database",
            ));
        }
    }
    transaction.commit().map_err(db_error)?;
    let mode: String = connection
        .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
        .map_err(db_error)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(io::Error::other("runtime database did not enter WAL mode"));
    }
    Ok(())
}

/// Persistent queue used to coordinate runtime jobs.
pub struct Queue {
    connection: Connection,
}

impl Queue {
    /// Open the runtime queue in the state directory, creating or migrating its database as needed.
    pub fn open(directory: &Path) -> io::Result<Self> {
        ensure_directory(directory)?;
        let connection = open_database(&directory.join("runtime.sqlite"))?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(db_error)?;
        initialize_queue(&connection)?;
        connection.set_prepared_statement_cache_capacity(64);
        Ok(Self { connection })
    }

    /// Validate before calling. Snapshot and active pointer change in one transaction.
    pub fn configure(
        &mut self,
        digest: &str,
        config: &str,
        policy: Option<&str>,
        enabled: bool,
    ) -> io::Result<()> {
        self.store_snapshot(digest, config, policy, Some(enabled))
    }

    /// Switch snapshots without changing the current enable state.
    pub fn reload(&mut self, digest: &str, config: &str, policy: Option<&str>) -> io::Result<()> {
        self.store_snapshot(digest, config, policy, None)
    }

    fn store_snapshot(
        &mut self,
        digest: &str,
        config: &str,
        policy: Option<&str>,
        enabled: Option<bool>,
    ) -> io::Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        tx.execute_registered(
            crate::sql::index::QueryId::QueueStoreSnapshotInsert,
            params![digest, config, policy],
        )
        .map_err(db_error)?;
        let id: i64 = tx
            .query_registered(
                crate::sql::index::QueryId::QueueStoreSnapshotSelect,
                [digest],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        tx.execute_registered(
            crate::sql::index::QueryId::QueueStoreSnapshotUpdate,
            params![id, enabled],
        )
        .map_err(db_error)?;
        tx.execute_registered(crate::sql::index::QueryId::QueueStoreSnapshotUpdate2, [id])
            .map_err(db_error)?;
        tx.commit().map_err(db_error)
    }

    /// Read the active configuration snapshot, if one has been selected.
    pub fn active(&self) -> io::Result<Option<Snapshot>> {
        self.connection
            .query_registered(crate::sql::index::QueryId::QueueActiveSelect, [], |r| {
                Ok(Snapshot {
                    id: r.get(0)?,
                    config: r.get(1)?,
                    policy: r.get(2)?,
                })
            })
            .optional()
            .map_err(db_error)
    }

    /// Read the configuration snapshot identified by its database ID.
    pub fn snapshot(&self, id: i64) -> io::Result<Snapshot> {
        self.connection
            .query_registered(crate::sql::index::QueryId::QueueSnapshotSelect, [id], |r| {
                Ok(Snapshot {
                    id: r.get(0)?,
                    config: r.get(1)?,
                    policy: r.get(2)?,
                })
            })
            .map_err(db_error)
    }

    /// Persist whether automatic scheduling is enabled.
    pub fn set_enabled(&self, enabled: bool) -> io::Result<()> {
        self.connection
            .execute_registered(crate::sql::index::QueryId::QueueSetEnabledUpdate, [enabled])
            .map_err(db_error)?;
        Ok(())
    }

    /// Persist whether the scheduler is paused.
    pub fn set_paused(&self, paused: bool) -> io::Result<()> {
        self.connection
            .execute_registered(crate::sql::index::QueryId::QueueSetPausedUpdate, [paused])
            .map_err(db_error)?;
        Ok(())
    }

    /// Return the current status.
    pub fn status(&self) -> io::Result<Status> {
        self.connection
            .query_registered(crate::sql::index::QueryId::QueueStatusSelect, [], |r| {
                Ok(Status {
                    enabled: r.get(0)?,
                    paused: r.get(1)?,
                    queued: r.get(2)?,
                    running: r.get(3)?,
                    completed: r.get(4)?,
                    failed: r.get(5)?,
                    cancelled: r.get(6)?,
                })
            })
            .map_err(db_error)
    }

    /// Recent jobs, including their identifiers for cancellation.
    pub fn jobs(&self, limit: u32) -> io::Result<Vec<JobInfo>> {
        let mut statement = self
            .connection
            .prepare_cached(crate::sql::statements::QUEUE_JOBS_SELECT)
            .map_err(db_error)?;
        METRICS
            .timed(
                QueryId::QueueJobsSelect,
                || -> rusqlite::Result<Vec<JobInfo>> {
                    statement
                        .query_map([limit.min(10_000)], |r| {
                            let state: String = r.get(2)?;
                            let state = match state.as_str() {
                                "queued" => JobState::Queued,
                                "running" => JobState::Running,
                                "retry" => JobState::Retry,
                                "completed" => JobState::Completed,
                                "cancelled" => JobState::Cancelled,
                                "failed" => JobState::Failed,
                                _ => return Err(rusqlite::Error::InvalidQuery),
                            };
                            Ok(JobInfo {
                                id: r.get(0)?,
                                path: r.get(1)?,
                                state,
                                attempts: r.get(3)?,
                                due: r.get(4)?,
                                error: r.get(5)?,
                            })
                        })?
                        .collect()
                },
            )
            .map_err(db_error)
    }

    /// Only call while holding the runtime process lock. Interrupted work is
    /// re-planned by the optimizer; no file mutations are replayed from the queue.
    pub fn recover(&self, now: i64) -> io::Result<usize> {
        self.connection
            .execute_registered(crate::sql::index::QueryId::QueueRecoverUpdate, [now])
            .map_err(db_error)
    }

    /// Coalesce duplicate pending paths; a change during execution creates a successor.
    pub fn enqueue(&self, path: &str, snapshot: i64, due: i64, limit: u32) -> io::Result<bool> {
        self.enqueue_with_cooldown(path, snapshot, due, limit, 0)
    }

    /// Begin a reconciliation only after the previous frontier has drained.
    pub fn reconcile(&mut self, roots: &[PathBuf], snapshot: i64) -> io::Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let pending: bool = tx
            .query_registered(
                crate::sql::index::QueryId::QueueReconcileSelect,
                [snapshot],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if !pending {
            tx.execute_registered(crate::sql::index::QueryId::QueueReconcileDelete, [snapshot])
                .map_err(db_error)?;
            tx.execute_registered(
                crate::sql::index::QueryId::QueueReconcileDelete2,
                [snapshot],
            )
            .map_err(db_error)?;
            for root in roots {
                let path = root
                    .to_str()
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non UTF-8 root"))?;
                tx.execute_registered(
                    crate::sql::index::QueryId::QueueReconcileInsert,
                    params![path, snapshot],
                )
                .map_err(db_error)?;
            }
        }
        tx.commit().map_err(db_error)
    }

    /// Record a directory discovered for the supplied snapshot.
    pub fn discover(&self, path: &str, snapshot: i64) -> io::Result<()> {
        self.connection
            .execute_registered(
                crate::sql::index::QueryId::QueueDiscoverInsert,
                params![path, snapshot],
            )
            .map_err(db_error)?;
        Ok(())
    }

    /// Return the next directory awaiting discovery for this snapshot, if any.
    pub fn next_directory(&self, snapshot: i64) -> io::Result<Option<String>> {
        self.connection
            .query_registered(
                crate::sql::index::QueryId::QueueNextDirectorySelect,
                [snapshot],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)
    }

    /// Commit children, file sizes and the completed directory as one crash boundary.
    pub fn expand(
        &mut self,
        path: &str,
        snapshot: i64,
        children: &[String],
        files: &[(String, u64)],
    ) -> io::Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        for child in children {
            tx.execute_registered(
                crate::sql::index::QueryId::QueueReconcileInsert,
                params![child, snapshot],
            )
            .map_err(db_error)?;
        }
        tx.execute_registered(
            crate::sql::index::QueryId::QueueExpandDelete,
            params![path, snapshot],
        )
        .map_err(db_error)?;
        for (file, bytes) in files {
            if let Ok(bytes) = i64::try_from(*bytes)
                && bytes > 0
            {
                tx.execute_registered(
                    crate::sql::index::QueryId::QueueExpandInsert,
                    params![file, path, snapshot, bytes],
                )
                .map_err(db_error)?;
            }
        }
        tx.execute_registered(
            crate::sql::index::QueryId::QueueExpandUpdate,
            params![path, snapshot],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)
    }

    /// Size is only a discovery hint. The optimizer must still verify contents
    /// and identity before sharing any blocks.
    pub fn candidates(&self, parent: &str, snapshot: i64) -> io::Result<Vec<(String, u64)>> {
        let mut statement = self
            .connection
            .prepare_cached(crate::sql::statements::QUEUE_CANDIDATES_SELECT)
            .map_err(db_error)?;
        METRICS
            .timed(
                QueryId::QueueCandidatesSelect,
                || -> rusqlite::Result<Vec<(String, u64)>> {
                    statement
                        .query_map(params![snapshot, parent], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
                        })?
                        .collect()
                },
            )
            .map_err(db_error)
    }

    /// Check whether work is pending for the path and snapshot.
    pub fn has_pending(&self, path: &str, snapshot: i64) -> io::Result<bool> {
        self.connection
            .query_registered(
                crate::sql::index::QueryId::QueueHasPendingSelect,
                params![path, snapshot],
                |r| r.get(0),
            )
            .map_err(db_error)
    }

    /// Delay repeated work, especially paths that yielded no savings.
    pub fn enqueue_with_cooldown(
        &self,
        path: &str,
        snapshot: i64,
        due: i64,
        limit: u32,
        cooldown: u64,
    ) -> io::Result<bool> {
        let last: Option<(i64, u32)> = self
            .connection
            .query_registered(
                crate::sql::index::QueryId::QueueEnqueueWithCooldownSelect,
                params![path, snapshot],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        let due = last.map_or(due, |(completed, zero_runs)| {
            let delay = cooldown.saturating_mul(1u64 << zero_runs.min(6)).min(86400);
            due.max(completed.saturating_add(delay as i64))
        });
        let n = self
            .connection
            .execute_registered(
                crate::sql::index::QueryId::QueueEnqueueWithCooldownInsert,
                params![path, snapshot, due, limit],
            )
            .map_err(db_error)?;
        Ok(n != 0)
    }

    /// Record the measured outcome for future ordering and cooldown decisions.
    pub fn record_observation(
        &self,
        id: i64,
        priority: i64,
        saved: u64,
        now: i64,
    ) -> io::Result<()> {
        self.connection
            .execute_registered(
                crate::sql::index::QueryId::QueueRecordObservationInsert,
                params![id, priority, u32::from(saved == 0), now],
            )
            .map_err(db_error)?;
        Ok(())
    }

    /// Advisory priority from a verified content-index result. This does not
    /// create a completed job or change its cooldown.
    pub fn hint_priority(
        &self,
        path: &str,
        snapshot: i64,
        priority: i64,
        expires: i64,
        now: i64,
    ) -> io::Result<()> {
        if expires < now {
            return Ok(());
        }
        // The first statement acquires the writer lock. Pruning and insertion
        // share a crash boundary; most updates need no retention scan.
        let tx = self.connection.unchecked_transaction().map_err(db_error)?;
        let inserted = tx
            .execute_registered(
                crate::sql::index::QueryId::QueueHintPriorityInsert,
                params![path, snapshot, priority, expires],
            )
            .map_err(db_error)?;
        if inserted == 0 {
            tx.execute_registered(
                crate::sql::index::QueryId::QueueHintPriorityUpdate,
                params![path, snapshot, priority, expires],
            )
            .map_err(db_error)?;
        } else {
            let id = tx.last_insert_rowid();
            if id % 64 == 0 {
                tx.execute_registered(crate::sql::index::QueryId::QueueHintPriorityDelete, [now])
                    .map_err(db_error)?;
                if id > 16384 {
                    // Keep the most recently inserted hints. Expiry is still
                    // checked at read time, even between pruning passes.
                    tx.execute_registered(
                        crate::sql::index::QueryId::QueueHintPriorityDelete2,
                        [id - 16384],
                    )
                    .map_err(db_error)?;
                }
            }
        }
        tx.commit().map_err(db_error)
    }

    /// Atomically claim the next due job at the supplied time. Returns None if no job is ready.
    pub fn claim(&mut self, now: i64) -> io::Result<Option<Job>> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let job = tx
            .query_registered(crate::sql::index::QueryId::QueueClaimSelect, [now], |r| {
                Ok(Job {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    snapshot: r.get(2)?,
                    attempts: r.get(3)?,
                })
            })
            .optional()
            .map_err(db_error)?;
        if let Some(job) = &job {
            tx.execute_registered(
                crate::sql::index::QueryId::QueueClaimUpdate,
                params![now, job.id],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        Ok(job)
    }

    /// Record a job result and its next due time. Running is not a valid finishing state.
    pub fn finish(
        &self,
        id: i64,
        state: JobState,
        due: i64,
        error: Option<&str>,
    ) -> io::Result<()> {
        let state = match state {
            JobState::Queued => "queued",
            JobState::Running => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot finish as running",
                ));
            }
            JobState::Retry => "retry",
            JobState::Completed => "completed",
            JobState::Cancelled => "cancelled",
            JobState::Failed => "failed",
        };
        // A successor may already occupy the unique pending key.
        let n = self
            .connection
            .execute_registered(
                crate::sql::index::QueryId::QueueFinishUpdate,
                params![state, due, error, id],
            )
            .map_err(db_error)?;
        if n == 0 && matches!(state, "retry" | "queued") {
            self.connection
                .execute_registered(crate::sql::index::QueryId::QueueFinishUpdate2, [id])
                .map_err(db_error)?;
        }
        Ok(())
    }

    /// Request cancellation of pending work.
    pub fn cancel(&self, id: i64) -> io::Result<bool> {
        self.connection
            .execute_registered(crate::sql::index::QueryId::QueueCancelUpdate, [id])
            .map(|n| n != 0)
            .map_err(db_error)
    }

    /// Return whether cancellation has been requested.
    pub fn is_cancelled(&self, id: i64) -> io::Result<bool> {
        self.connection
            .query_registered(
                crate::sql::index::QueryId::QueueIsCancelledSelect,
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }

    /// Check whether the worker should stop processing this job.
    pub fn should_stop(&self, id: i64) -> io::Result<bool> {
        self.connection
            .query_registered(
                crate::sql::index::QueryId::QueueShouldStopSelect,
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
