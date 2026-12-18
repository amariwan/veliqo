//! Versioned, read-only content plans. A checkpoint is supplied by the event
//! reader. It is never authority to mutate a file. Writers use a revision
//! comparison so two processes cannot silently overwrite one another.
use super::{ChunkIndex, db_error, invalid};
mod merkle;
use crate::sql::{METRICS, SqlConnectionExt, index::QueryId};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use veliqo_domain::filesystem::FileId;
use veliqo_domain::fingerprint::FileFingerprint;

pub(super) const TABLES: &str = include_str!("../../sql/index/schema/content_plans.sql");
pub(super) const GROUP_TABLES: &str = include_str!("../../sql/index/schema/content_groups.sql");
pub(super) const GROUP_MIGRATION: &str = include_str!("../../sql/index/migrations/version_9.sql");
pub(super) const MERKLE_TABLES: &str = include_str!("../../sql/index/schema/content_merkle.sql");
pub(super) const MERKLE_MIGRATION: &str = include_str!("../../sql/index/migrations/version_10.sql");

/// A digest of the complete scope, policy and plan format version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlanScope(pub [u8; 32]);

impl PlanScope {
    /// Bind a plan to a canonical root, volume identity and complete policy.
    pub fn for_root(
        root: &Path,
        volume_identity: &str,
        id: FileId,
        min_size: u64,
        excludes: &[std::ffi::OsString],
    ) -> Self {
        let mut hash = blake3::Hasher::new();
        hash.update(b"veliqo-content-plan");
        hash.update(&3u32.to_le_bytes());
        let mut part = |bytes: &[u8]| {
            hash.update(&(bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        part(std::env::consts::OS.as_bytes());
        part(root.as_os_str().as_encoded_bytes());
        part(volume_identity.as_bytes());
        part(&id.volume.to_le_bytes());
        part(&id.file.to_le_bytes());
        part(&min_size.to_le_bytes());
        let mut excludes: Vec<_> = excludes
            .iter()
            .map(|name| name.as_encoded_bytes())
            .collect();
        excludes.sort_unstable();
        excludes.dedup();
        for exclude in excludes {
            part(exclude);
        }
        Self(*hash.finalize().as_bytes())
    }
}

/// The revision changes on every committed checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanState {
    /// Stored revision used to identify the plan.
    pub revision: i64,
    /// Opaque checkpoint associated with the stored plan.
    pub checkpoint: Vec<u8>,
    /// Number of files in the group.
    pub members: u64,
    /// Encoded payload bytes, excluding SQLite pages and indexes.
    pub logical_bytes: u64,
}

/// An immutable header for a stored plan at one committed revision.
/// The scope must already be known. This does not inspect the filesystem.
#[derive(Debug, Clone)]
pub struct PlanSnapshotHeader {
    scope: PlanScope,
    state: Arc<PlanState>,
    fingerprint: Option<[u8; 32]>,
}

impl PlanSnapshotHeader {
    /// Scope of this stored observation.
    pub fn scope(&self) -> PlanScope {
        self.scope
    }

    /// State at the time the header was read.
    pub fn state(&self) -> &PlanState {
        &self.state
    }

    /// Stored Merkle root, if available. It cannot authorize a mutation.
    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        self.fingerprint
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// A file participating in a planned operation.
pub struct PlanMember {
    /// Path recorded for this planned member.
    pub path: PathBuf,
    /// File fingerprint recorded for this plan member.
    pub fingerprint: FileFingerprint,
    /// Singletons may remain unhashed until another file has the same size.
    pub digest: Option<[u8; 32]>,
}

/// An immutable, bounded view of requested paths at one committed revision.
/// This is stored observation data, never authority to mutate a file.
#[derive(Debug, Clone)]
pub struct PlanReadSnapshot {
    scope: PlanScope,
    revision: i64,
    entries: Arc<HashMap<Vec<u8>, Option<PlanMember>>>,
}

impl PlanReadSnapshot {
    /// Scope from which these observations were read.
    pub fn scope(&self) -> PlanScope {
        self.scope
    }

    /// Revision shared by all entries in this snapshot.
    pub fn revision(&self) -> i64 {
        self.revision
    }

    /// Look up a requested path without locking. The outer option indicates
    /// whether the path was requested; the inner option whether it existed.
    pub fn get(&self, path: &Path) -> Option<Option<&PlanMember>> {
        self.entries
            .get(path_bytes(path).as_ref())
            .map(Option::as_ref)
    }
}

fn encode_stamp(stamp: &FileFingerprint) -> io::Result<[u8; 64]> {
    let (Some((ms, mn)), Some((cs, cn))) = (stamp.modified, stamp.change) else {
        return Err(invalid("content plan requires complete change evidence"));
    };
    let mut bytes = [0; 64];
    bytes[0..8].copy_from_slice(&stamp.id.volume.to_le_bytes());
    bytes[8..24].copy_from_slice(&stamp.id.file.to_le_bytes());
    bytes[24..32].copy_from_slice(&stamp.length.to_le_bytes());
    for (chunk, value) in bytes[32..]
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip([ms, mn, cs, cn])
    {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    Ok(bytes)
}

fn decode_stamp(bytes: &[u8]) -> io::Result<FileFingerprint> {
    let bytes: &[u8; 64] = bytes
        .try_into()
        .map_err(|_| invalid("invalid plan stamp"))?;
    let number = |start: usize| {
        let mut part = [0; 8];
        part.copy_from_slice(&bytes[start..start + 8]);
        i64::from_le_bytes(part)
    };
    let mut file = [0; 16];
    file.copy_from_slice(&bytes[8..24]);
    Ok(FileFingerprint {
        id: FileId {
            volume: number(0) as u64,
            file: u128::from_le_bytes(file),
        },
        length: number(24) as u64,
        modified: Some((number(32), number(40))),
        change: Some((number(48), number(56))),
    })
}

fn encode_path(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.to_string_lossy().as_bytes().to_vec()
    }
}

fn path_bytes(path: &Path) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::borrow::Cow::Borrowed(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::borrow::Cow::Owned(encode_path(path))
    }
}

fn decode_path(bytes: &[u8]) -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes.to_vec()).into())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let (pairs, remainder) = bytes.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(invalid("invalid plan path"));
        }
        let wide: Vec<u16> = pairs.iter().copied().map(u16::from_le_bytes).collect();
        Ok(std::ffi::OsString::from_wide(&wide).into())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Ok(std::str::from_utf8(bytes)
            .map_err(|_| invalid("invalid plan path"))?
            .into())
    }
}

type EncodedMember = (Vec<u8>, Vec<u8>, Option<Vec<u8>>);

fn member(row: &rusqlite::Row<'_>) -> rusqlite::Result<EncodedMember> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn decode_member(row: EncodedMember) -> io::Result<PlanMember> {
    let (path, stamp, digest) = row;
    let digest = digest
        .map(|d| d.try_into().map_err(|_| invalid("invalid plan digest")))
        .transpose()?;
    Ok(PlanMember {
        path: decode_path(&path)?,
        fingerprint: decode_stamp(&stamp)?,
        digest,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MerkleMode {
    Maintain,
    Defer,
    Build,
}

struct PlanWrite<'a> {
    scope: PlanScope,
    expected: Option<i64>,
    checkpoint: &'a [u8],
    replace: bool,
    removals: &'a [PathBuf],
    merkle_mode: MerkleMode,
}

impl ChunkIndex {
    /// Open the state and optional Merkle root in one SQLite read.
    /// The header remains at that revision after subsequent writes. Incomplete
    /// or legacy plans may have no root; callers must check the checkpoint.
    pub fn plan_snapshot_header(&self, scope: PlanScope) -> io::Result<Option<PlanSnapshotHeader>> {
        struct HeaderRow {
            revision: i64,
            checkpoint: Vec<u8>,
            members: i64,
            bytes: i64,
            fingerprint: Option<Vec<u8>>,
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let mut query = connection
            .prepare_cached(
                "SELECT p.revision,p.checkpoint,p.members,p.logical_bytes,m.hash
                 FROM content_plans p LEFT JOIN content_merkle_roots m ON m.scope=p.scope
                 WHERE p.scope=?1",
            )
            .map_err(db_error)?;
        let row = query
            .query_row(params![scope.0.as_slice()], |row| {
                Ok(HeaderRow {
                    revision: row.get(0)?,
                    checkpoint: row.get(1)?,
                    members: row.get(2)?,
                    bytes: row.get(3)?,
                    fingerprint: row.get(4)?,
                })
            })
            .optional()
            .map_err(db_error)?;
        let Some(HeaderRow {
            revision,
            checkpoint,
            members,
            bytes,
            fingerprint,
        }) = row
        else {
            return Ok(None);
        };
        let state = PlanState {
            revision,
            checkpoint,
            members: u64::try_from(members).map_err(|_| invalid("invalid plan member count"))?,
            logical_bytes: u64::try_from(bytes).map_err(|_| invalid("invalid plan size"))?,
        };
        let fingerprint = fingerprint
            .map(|hash| {
                hash.try_into()
                    .map_err(|_| invalid("invalid content Merkle hash"))
            })
            .transpose()?;
        Ok(Some(PlanSnapshotHeader {
            scope,
            state: Arc::new(state),
            fingerprint,
        }))
    }

    /// Read at most 1024 requested paths in one SQLite read transaction.
    /// Clones share immutable data and subsequent lookups need no database lock.
    /// Returns None when the scope does not exist.
    pub fn plan_read_snapshot(
        &self,
        scope: PlanScope,
        paths: &[PathBuf],
    ) -> io::Result<Option<PlanReadSnapshot>> {
        if paths.len() > super::BATCH_ROWS
            || paths
                .iter()
                .try_fold(0usize, |total, path| {
                    total.checked_add(path.as_os_str().len())
                })
                .is_none_or(|bytes| bytes > 16 * 1024 * 1024)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "plan snapshot exceeds path or byte limit",
            ));
        }
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(db_error)?;
        let revision: Option<i64> = tx
            .query_row(
                "SELECT revision FROM content_plans WHERE scope=?1",
                params![scope.0.as_slice()],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let Some(revision) = revision else {
            tx.commit().map_err(db_error)?;
            return Ok(None);
        };
        let mut entries = HashMap::with_capacity(paths.len());
        {
            let mut query = tx
                .prepare_cached(crate::sql::statements::PLANS_PLAN_MEMBER_SELECT)
                .map_err(db_error)?;
            for path in paths {
                let key = encode_path(path);
                let entry = query
                    .query_row(params![scope.0.as_slice(), key.as_slice()], member)
                    .optional()
                    .map_err(db_error)?
                    .map(decode_member)
                    .transpose()?;
                entries.insert(key, entry);
            }
        }
        tx.commit().map_err(db_error)?;
        Ok(Some(PlanReadSnapshot {
            scope,
            revision,
            entries: Arc::new(entries),
        }))
    }

    /// Read the fingerprint of the stored observation. It is never proof of
    /// live filesystem state. Legacy plans may not have a tree yet.
    pub fn plan_fingerprint(&self, scope: PlanScope) -> io::Result<Option<[u8; 32]>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let bytes: Option<Vec<u8>> = connection
            .query_row(
                "SELECT hash FROM content_merkle_roots WHERE scope=?1",
                params![scope.0.as_slice()],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        bytes
            .map(|b| {
                b.try_into()
                    .map_err(|_| invalid("invalid content Merkle hash"))
            })
            .transpose()
    }

    /// Fingerprint the stored descendants of an absolute directory path.
    /// The path must use the same spelling and separators as the plan. No
    /// filesystem access is performed. None means the plan has no tree;
    /// an empty directory range has a stable, distinct fingerprint.
    pub fn plan_directory_fingerprint(
        &self,
        scope: PlanScope,
        directory: &Path,
    ) -> io::Result<Option<[u8; 32]>> {
        if !directory.is_absolute() {
            return Err(invalid("content directory must be absolute"));
        }
        let separator = encode_path(Path::new(std::path::MAIN_SEPARATOR_STR));
        let mut start = encode_path(directory);
        if !start.ends_with(&separator) {
            start.extend_from_slice(&separator);
        }
        let mut end = start.clone();
        let last = end
            .iter()
            .rposition(|byte| *byte != u8::MAX)
            .ok_or_else(|| invalid("invalid content directory prefix"))?;
        end[last] += 1;
        end.truncate(last + 1);
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(db_error)?;
        let fingerprint = merkle::Tree::open(&tx, scope)?
            .map(|tree| tree.fingerprint_range(&start, &end))
            .transpose()?;
        tx.commit().map_err(db_error)?;
        Ok(fingerprint)
    }

    /// Build a tree for a legacy plan in one transaction. This reads all
    /// stored members once and rejects a concurrently changed revision.
    pub fn rebuild_plan_fingerprint(&self, scope: PlanScope, expected: i64) -> io::Result<()> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let revision: Option<i64> = tx
            .query_row(
                "SELECT revision FROM content_plans WHERE scope=?1",
                params![scope.0.as_slice()],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_error)?;
        if revision != Some(expected) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "content plan revision changed",
            ));
        }
        merkle::Tree::rebuild(&tx, scope)?;
        tx.commit().map_err(db_error)
    }

    /// Read the saved state for the scope, or return None if it does not exist.
    pub fn plan_state(&self, scope: PlanScope) -> io::Result<Option<PlanState>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        connection
            .query_registered(
                crate::sql::index::QueryId::PlansPlanStateSelect,
                params![scope.0.as_slice()],
                |row| {
                    Ok(PlanState {
                        revision: row.get(0)?,
                        checkpoint: row.get(1)?,
                        members: row.get::<_, i64>(2)? as u64,
                        logical_bytes: row.get::<_, i64>(3)? as u64,
                    })
                },
            )
            .optional()
            .map_err(db_error)
    }

    /// Read the saved member for the scope and path, or return None if absent.
    pub fn plan_member(&self, scope: PlanScope, path: &Path) -> io::Result<Option<PlanMember>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        connection
            .query_registered(
                crate::sql::index::QueryId::PlansPlanMemberSelect,
                params![scope.0.as_slice(), encode_path(path)],
                member,
            )
            .optional()
            .map_err(db_error)?
            .map(decode_member)
            .transpose()
    }

    /// Compare live entries without allocating stored paths or digests.
    pub fn plan_fingerprints_for_paths(
        &self,
        scope: PlanScope,
        paths: &[&Path],
    ) -> io::Result<Vec<Option<FileFingerprint>>> {
        if paths.len() > super::BATCH_ROWS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "plan lookup batch exceeds 1024",
            ));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let mut query = connection
            .prepare_cached(crate::sql::statements::PLANS_PLAN_STAMP_SELECT)
            .map_err(db_error)?;
        METRICS.timed(QueryId::PlansPlanStampSelect, || {
            paths
                .iter()
                .map(|path| {
                    let bytes = path_bytes(path);
                    let mut rows = query
                        .query(params![scope.0.as_slice(), bytes.as_ref()])
                        .map_err(db_error)?;
                    let Some(row) = rows.next().map_err(db_error)? else {
                        return Ok(None);
                    };
                    let stamp = row
                        .get_ref(0)
                        .map_err(db_error)?
                        .as_blob()
                        .map_err(|_| invalid("invalid plan stamp"))?;
                    decode_stamp(stamp).map(Some)
                })
                .collect()
        })
    }

    /// Look up a bounded batch while holding the connection and statement once.
    pub fn plan_members_for_paths(
        &self,
        scope: PlanScope,
        paths: &[PathBuf],
    ) -> io::Result<Vec<Option<PlanMember>>> {
        if paths.len() > super::BATCH_ROWS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "plan lookup batch exceeds 1024",
            ));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let mut query = connection
            .prepare_cached(crate::sql::statements::PLANS_PLAN_MEMBER_SELECT)
            .map_err(db_error)?;
        paths
            .iter()
            .map(|path| {
                METRICS
                    .timed(QueryId::PlansPlanMemberSelect, || {
                        query.query_row(params![scope.0.as_slice(), encode_path(path)], member)
                    })
                    .optional()
                    .map_err(db_error)?
                    .map(decode_member)
                    .transpose()
            })
            .collect()
    }

    /// Page in encoded path order. The cursor is exclusive and is independent
    /// of filesystem enumeration order.
    pub fn plan_members_page(
        &self,
        scope: PlanScope,
        after: Option<&Path>,
        limit: usize,
        duplicates_without_digest: bool,
    ) -> io::Result<Vec<PlanMember>> {
        if limit == 0 || limit > 16_384 {
            return Err(invalid("invalid plan page size"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let sql = if duplicates_without_digest {
            crate::sql::statements::PLANS_PLAN_MEMBERS_PAGE_SELECT
        } else {
            crate::sql::statements::PLANS_PLAN_MEMBERS_PAGE_SELECT_2
        };
        let mut query = connection.prepare_cached(sql).map_err(db_error)?;
        let id = if duplicates_without_digest {
            QueryId::PlansPlanMembersPageSelect
        } else {
            QueryId::PlansPlanMembersPageSelect2
        };
        METRICS.timed(id, || -> io::Result<Vec<PlanMember>> {
            let rows = query
                .query_map(
                    params![
                        scope.0.as_slice(),
                        after.map(encode_path).unwrap_or_default(),
                        limit as i64
                    ],
                    member,
                )
                .map_err(db_error)?;
            rows.map(|row| decode_member(row.map_err(db_error)?))
                .collect()
        })
    }

    /// The invariant is that only a size singleton may lack a digest.
    /// The covering index makes this query independent of the total file count.
    pub fn unhashed_plan_members(
        &self,
        scope: PlanScope,
        size: u64,
    ) -> io::Result<Vec<PlanMember>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let mut query = connection
            .prepare_cached(crate::sql::statements::PLANS_UNHASHED_PLAN_MEMBERS_SELECT)
            .map_err(db_error)?;
        METRICS.timed(QueryId::PlansUnhashedPlanMembersSelect, || {
            let rows = query
                .query_map(params![scope.0.as_slice(), size as i64], member)
                .map_err(db_error)?;
            rows.map(|r| decode_member(r.map_err(db_error)?)).collect()
        })
    }

    /// Count size members up to a small threshold without scanning a large bucket.
    pub fn plan_size_count_up_to_two(&self, scope: PlanScope, size: u64) -> io::Result<usize> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        connection
            .query_registered(
                crate::sql::index::QueryId::PlansPlanSizeCountUpToTwoSelect,
                params![scope.0.as_slice(), size as i64],
                |row| row.get(0),
            )
            .map_err(db_error)
    }

    /// Streams candidate members in (size, digest, path) order. The callback
    /// must not call back into this index while the connection is locked.
    pub fn visit_plan_candidates(
        &self,
        scope: PlanScope,
        mut visit: impl FnMut(u64, [u8; 32], PlanMember) -> io::Result<()>,
    ) -> io::Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let mut query = connection
            .prepare_cached(crate::sql::statements::PLANS_VISIT_PLAN_CANDIDATES_SELECT)
            .map_err(db_error)?;
        METRICS.timed(
            QueryId::PlansVisitPlanCandidatesSelect,
            || -> io::Result<()> {
                let mut rows = query.query(params![scope.0.as_slice()]).map_err(db_error)?;
                while let Some(row) = rows.next().map_err(db_error)? {
                    let size: i64 = row.get(0).map_err(db_error)?;
                    let digest: Vec<u8> = row.get(1).map_err(db_error)?;
                    let digest: [u8; 32] = digest
                        .try_into()
                        .map_err(|_| invalid("invalid plan digest"))?;
                    let entry = decode_member((
                        row.get(2).map_err(db_error)?,
                        row.get(3).map_err(db_error)?,
                        Some(digest.to_vec()),
                    ))?;
                    visit(size as u64, digest, entry)?;
                }
                Ok(())
            },
        )
    }

    /// Replace a plan or apply a delta atomically. An absent expected revision
    /// means creation; an existing revision is required even for replacement.
    /// Entries are streamed and a failed producer rolls the whole write back.
    pub fn write_plan(
        &self,
        scope: PlanScope,
        expected: Option<i64>,
        checkpoint: &[u8],
        replace: bool,
        removals: &[PathBuf],
        entries: impl IntoIterator<Item = io::Result<PlanMember>>,
    ) -> io::Result<PlanState> {
        self.write_plan_inner(
            PlanWrite {
                scope,
                expected,
                checkpoint,
                replace,
                removals,
                merkle_mode: MerkleMode::Maintain,
            },
            entries,
        )
    }

    /// Start a replacement whose checkpoint must mark it incomplete. No
    /// fingerprint is available until finish_plan_build commits.
    pub fn begin_plan_build(
        &self,
        scope: PlanScope,
        expected: Option<i64>,
        checkpoint: &[u8],
        entries: impl IntoIterator<Item = io::Result<PlanMember>>,
    ) -> io::Result<PlanState> {
        self.write_plan_inner(
            PlanWrite {
                scope,
                expected,
                checkpoint,
                replace: true,
                removals: &[],
                merkle_mode: MerkleMode::Defer,
            },
            entries,
        )
    }

    /// Atomically build the fingerprint and publish the completed checkpoint.
    pub fn finish_plan_build(
        &self,
        scope: PlanScope,
        expected: i64,
        checkpoint: &[u8],
    ) -> io::Result<PlanState> {
        self.write_plan_inner(
            PlanWrite {
                scope,
                expected: Some(expected),
                checkpoint,
                replace: false,
                removals: &[],
                merkle_mode: MerkleMode::Build,
            },
            [],
        )
    }

    fn write_plan_inner(
        &self,
        write: PlanWrite<'_>,
        entries: impl IntoIterator<Item = io::Result<PlanMember>>,
    ) -> io::Result<PlanState> {
        let PlanWrite {
            scope,
            expected,
            checkpoint,
            replace,
            removals,
            merkle_mode,
        } = write;
        if checkpoint.is_empty() || checkpoint.len() > 4096 {
            return Err(invalid("invalid content plan checkpoint"));
        }
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| io::Error::other("index lock poisoned"))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let old: Option<(i64, i64, i64)> = tx
            .query_registered(
                crate::sql::index::QueryId::PlansWritePlanSelect,
                params![scope.0.as_slice()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(db_error)?;
        if old.map(|s| s.0) != expected || (!replace && old.is_none()) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "content plan revision changed",
            ));
        }
        let revision = expected
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| invalid("plan revision exhausted"))?;
        let (mut count, mut bytes) = old.map(|s| (s.1, s.2)).unwrap_or_default();
        // DDL is transactional in SQLite. No other writer can observe the
        // temporary absence of these triggers or the index. Readers retain
        // their previous WAL snapshot, and any error rolls the DDL back.
        let mut tree = if replace {
            None
        } else {
            merkle::Tree::open(&tx, scope)?
        };
        let mut rebuild_size_index = false;
        if replace {
            if merkle_mode == MerkleMode::Defer {
                tx.execute(
                    "DELETE FROM content_merkle_nodes WHERE scope=?1",
                    params![scope.0.as_slice()],
                )
                .map_err(db_error)?;
                tx.execute(
                    "DELETE FROM content_merkle_roots WHERE scope=?1",
                    params![scope.0.as_slice()],
                )
                .map_err(db_error)?;
            }
            tx.execute_batch(
                "DROP TRIGGER content_group_insert; DROP TRIGGER content_group_delete;",
            )
            .map_err(db_error)?;
            tx.execute_registered(
                crate::sql::index::QueryId::PlansWritePlanDelete,
                params![scope.0.as_slice()],
            )
            .map_err(db_error)?;
            tx.execute_registered(QueryId::PlansDeletePlanGroups, params![scope.0.as_slice()])
                .map_err(db_error)?;
            let has_members: bool = tx
                .query_registered(QueryId::PlansHasPlanMembers, [], |row| row.get(0))
                .map_err(db_error)?;
            if !has_members {
                tx.execute_batch("DROP INDEX content_size;")
                    .map_err(db_error)?;
                rebuild_size_index = true;
            }
            count = 0;
            bytes = 0;
        }
        tx.execute_registered(
            crate::sql::index::QueryId::PlansWritePlanInsert,
            params![scope.0.as_slice(), revision, checkpoint],
        )
        .map_err(db_error)?;
        let mut delete = tx
            .prepare_cached(crate::sql::statements::PLANS_WRITE_PLAN_DELETE_2)
            .map_err(db_error)?;
        let mut insert = tx
            .prepare_cached(crate::sql::statements::PLANS_WRITE_PLAN_INSERT_2)
            .map_err(db_error)?;
        let mut remove = |path: &Path| -> io::Result<Option<i64>> {
            METRICS
                .timed(QueryId::PlansWritePlanDelete2, || {
                    delete.query_row(params![scope.0.as_slice(), encode_path(path)], |row| {
                        row.get(0)
                    })
                })
                .optional()
                .map_err(db_error)
        };
        for path in removals {
            if let Some(size) = remove(path)? {
                count -= 1;
                bytes -= size;
                if let Some(tree) = tree.as_mut() {
                    tree.set(&encode_path(path), None)?;
                }
            }
        }
        // Keep the prepared statements scoped to the transaction.
        for entry in entries {
            let entry = entry?;
            let stamp = encode_stamp(&entry.fingerprint)?;
            let size = i64::try_from(entry.fingerprint.length)
                .map_err(|_| invalid("content plan file size exceeds SQLite range"))?;
            if !replace && let Some(size) = remove(&entry.path)? {
                count -= 1;
                bytes -= size;
            }
            let path = encode_path(&entry.path);
            let digest = entry.digest.as_ref().map(|d| d.as_slice());
            METRICS
                .timed(QueryId::PlansWritePlanInsert2, || {
                    insert.execute(params![
                        scope.0.as_slice(),
                        &path,
                        size,
                        stamp.as_slice(),
                        digest
                    ])
                })
                .map_err(db_error)?;
            if let Some(tree) = tree.as_mut() {
                tree.set(&path, Some((stamp.as_slice(), digest)))?;
            }
            count += 1;
            bytes = bytes
                .checked_add(path.len() as i64 + 72 + if digest.is_some() { 32 } else { 0 })
                .ok_or_else(|| invalid("plan size overflow"))?;
            // Stop consuming the producer as soon as the budget is exceeded.
            // The transaction rolls back without committing a partial plan.
            if self.max_entries.is_some_and(|max| count as u64 > max)
                || self.max_bytes.is_some_and(|max| bytes as u64 > max)
            {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    "content plan exceeds index budget",
                ));
            }
        }
        drop(insert);
        drop(delete);
        if replace {
            if rebuild_size_index {
                tx.execute_batch(TABLES).map_err(db_error)?;
            }
            tx.execute_registered(QueryId::PlansBuildPlanGroups, params![scope.0.as_slice()])
                .map_err(db_error)?;
            tx.execute_batch(GROUP_TABLES).map_err(db_error)?;
        }
        if self.max_entries.is_some_and(|max| count as u64 > max)
            || self.max_bytes.is_some_and(|max| bytes as u64 > max)
        {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "content plan exceeds index budget",
            ));
        }
        if (replace && merkle_mode == MerkleMode::Maintain) || merkle_mode == MerkleMode::Build {
            merkle::Tree::rebuild(&tx, scope)?;
        } else if let Some(tree) = tree.as_ref() {
            tree.commit_root()?;
        }
        drop(tree);
        tx.execute_registered(
            crate::sql::index::QueryId::PlansWritePlanUpdate,
            params![scope.0.as_slice(), count, bytes],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        Ok(PlanState {
            revision,
            checkpoint: checkpoint.to_vec(),
            members: count as u64,
            logical_bytes: bytes as u64,
        })
    }
}

#[cfg(test)]
#[path = "plans_tests.rs"]
mod tests;
