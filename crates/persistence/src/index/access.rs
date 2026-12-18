//! Batched, disposable access intelligence in the content index.
use super::access_cache::ProfileCache;
use super::{BATCH_ROWS, ChunkIndex, KeyParts, db_error};
use crate::sql::{METRICS, SqlConnectionExt, index::QueryId};
use rusqlite::{
    Connection, OptionalExtension, Row, Statement, TransactionBehavior, params, params_from_iter,
    types::ToSql,
};
use std::{
    collections::{HashMap, hash_map::RandomState},
    hash::BuildHasher,
    io,
    sync::Arc,
};
use veliqo_domain::access::{AccessObservation, AccessProfile};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::fingerprint::FileFingerprint;

#[cfg(test)]
#[path = "../../../core/test_support/sandbox.rs"]
pub(super) mod sandbox;

const SELECT_PROFILE: &str = crate::sql::statements::ACCESS_SELECT_PROFILE;

const LOOKUP_TILE: usize = 64;
/// Maximum number of requested identities in one immutable snapshot.
pub const MAX_ACCESS_SNAPSHOT: usize = 8192;

fn decode_profile(row: &Row<'_>, id: FileId, offset: usize) -> rusqlite::Result<AccessProfile> {
    Ok(AccessProfile {
        file: FileFingerprint {
            id,
            length: row.get::<_, i64>(offset)? as u64,
            modified: Some((row.get(offset + 1)?, row.get(offset + 2)?)),
            change: Some((row.get(offset + 3)?, row.get(offset + 4)?)),
        },
        first_seen: row.get(offset + 5)?,
        last_seen: row.get(offset + 6)?,
        last_read: row.get(offset + 7)?,
        last_write: row.get(offset + 8)?,
        reads: row.get(offset + 9)?,
        writes: row.get(offset + 10)?,
        sequential_reads: row.get(offset + 11)?,
        random_reads: row.get(offset + 12)?,
        read_bytes: row.get(offset + 13)?,
        write_bytes: row.get(offset + 14)?,
    })
}

fn read_profile(statement: &mut Statement<'_>, id: FileId) -> io::Result<Option<AccessProfile>> {
    let profile = METRICS
        .timed(QueryId::AccessSelectProfile, || {
            statement.query_row(
                params![id.volume as i64, id.file.to_le_bytes().as_slice()],
                |row| decode_profile(row, id, 0),
            )
        })
        .optional()
        .map_err(db_error)?;
    Ok(profile.filter(AccessProfile::is_consistent))
}

const STORE_PROFILE: &str = crate::sql::statements::ACCESS_STORE_PROFILE;

// Existing identities need no rewrite of the fingerprint. If the timestamp
// also stayed constant, leave the last_seen index untouched.
const UPDATE_PROFILE: &str = crate::sql::statements::ACCESS_UPDATE_PROFILE;
const UPDATE_SAME_TIME: &str = crate::sql::statements::ACCESS_UPDATE_SAME_TIME;
const UPDATE_READ_COUNTERS: &str = crate::sql::statements::ACCESS_UPDATE_READ_COUNTERS;

fn only_read_counters_changed(previous: AccessProfile, current: AccessProfile) -> bool {
    let mut expected = previous;
    expected.reads = current.reads;
    expected.read_bytes = current.read_bytes;
    expected == current
}

fn update_profile(
    statement: &mut Statement<'_>,
    profile: &AccessProfile,
    same_time: bool,
) -> io::Result<()> {
    let file = profile.file.id.file.to_le_bytes();
    let volume = profile.file.id.volume as i64;
    let changed = if same_time {
        METRICS.timed(QueryId::AccessUpdateSameTime, || {
            statement.execute(params![
                volume,
                file.as_slice(),
                profile.first_seen,
                profile.last_read,
                profile.last_write,
                profile.reads,
                profile.writes,
                profile.sequential_reads,
                profile.random_reads,
                profile.read_bytes as i64,
                profile.write_bytes as i64
            ])
        })
    } else {
        METRICS.timed(QueryId::AccessUpdateProfile, || {
            statement.execute(params![
                volume,
                file.as_slice(),
                profile.first_seen,
                profile.last_seen,
                profile.last_read,
                profile.last_write,
                profile.reads,
                profile.writes,
                profile.sequential_reads,
                profile.random_reads,
                profile.read_bytes as i64,
                profile.write_bytes as i64
            ])
        })
    }
    .map_err(db_error)?;
    if changed != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing access profile",
        ));
    }
    Ok(())
}

fn store_profile(statement: &mut Statement<'_>, profile: &AccessProfile) -> io::Result<()> {
    let parts = KeyParts::new(&profile.file);
    METRICS
        .timed(QueryId::AccessStoreProfile, || {
            statement.execute(params![
                parts.volume,
                KeyParts::file_bytes(&profile.file).as_slice(),
                parts.length,
                parts.mtime_s,
                parts.mtime_ns,
                parts.ctime_s,
                parts.ctime_ns,
                profile.first_seen,
                profile.last_seen,
                profile.last_read,
                profile.last_write,
                profile.reads,
                profile.writes,
                profile.sequential_reads,
                profile.random_reads,
                profile.read_bytes as i64,
                profile.write_bytes as i64,
            ])
        })
        .map_err(db_error)?;
    Ok(())
}

struct ProfileWriter<'a> {
    insert: rusqlite::CachedStatement<'a>,
    update: rusqlite::CachedStatement<'a>,
    same_time: rusqlite::CachedStatement<'a>,
    read_counters: rusqlite::CachedStatement<'a>,
}

impl<'a> ProfileWriter<'a> {
    fn new(connection: &'a Connection) -> io::Result<Self> {
        Ok(Self {
            insert: connection.prepare_cached(STORE_PROFILE).map_err(db_error)?,
            update: connection
                .prepare_cached(UPDATE_PROFILE)
                .map_err(db_error)?,
            same_time: connection
                .prepare_cached(UPDATE_SAME_TIME)
                .map_err(db_error)?,
            read_counters: connection
                .prepare_cached(UPDATE_READ_COUNTERS)
                .map_err(db_error)?,
        })
    }

    fn record(
        &mut self,
        previous: Option<AccessProfile>,
        event: AccessObservation,
    ) -> io::Result<Option<AccessProfile>> {
        // A validated profile read at its last read time changes only counters.
        if let Some(mut profile) = previous
            && event.kind == veliqo_domain::access::AccessKind::Read
            && event.bytes > 0
            && profile.file == event.file
            && profile.last_seen == event.at_unix_seconds
            && profile.last_read == Some(event.at_unix_seconds)
        {
            profile.reads = profile.reads.saturating_add(1);
            profile.read_bytes = profile
                .read_bytes
                .saturating_add(event.bytes)
                .min(i64::MAX as u64);
            let key = profile.file.id.file.to_le_bytes();
            let count = METRICS
                .timed(QueryId::AccessUpdateReadCounters, || {
                    self.read_counters.execute(params![
                        profile.file.id.volume as i64,
                        key.as_slice(),
                        profile.reads,
                        profile.read_bytes as i64
                    ])
                })
                .map_err(db_error)?;
            if count != 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "missing access profile",
                ));
            }
            return Ok(Some(profile));
        }
        let updated = AccessProfile::observe(previous, event);
        if let Some(profile) = updated {
            self.write(previous, profile)?;
        }
        Ok(updated)
    }

    fn write(&mut self, original: Option<AccessProfile>, profile: AccessProfile) -> io::Result<()> {
        if let Some(previous) = original.filter(|old| old.file == profile.file) {
            if only_read_counters_changed(previous, profile) {
                let key = profile.file.id.file.to_le_bytes();
                let count = METRICS
                    .timed(QueryId::AccessUpdateReadCounters, || {
                        self.read_counters.execute(params![
                            profile.file.id.volume as i64,
                            key.as_slice(),
                            profile.reads,
                            profile.read_bytes as i64
                        ])
                    })
                    .map_err(db_error)?;
                if count != 1 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "missing access profile",
                    ));
                }
            } else {
                let same_time = previous.last_seen == profile.last_seen;
                update_profile(
                    if same_time {
                        &mut self.same_time
                    } else {
                        &mut self.update
                    },
                    &profile,
                    same_time,
                )?;
            }
        } else {
            store_profile(&mut self.insert, &profile)?;
        }
        Ok(())
    }
}

// For a scan of distinct identities, keep each indexed read and write adjacent.
// This avoids retaining a batch of full profiles or revisiting database pages.
fn record_uncached_unique(
    transaction: &rusqlite::Transaction<'_>,
    events: &[AccessObservation],
) -> io::Result<usize> {
    record_ordered_unique(transaction, events, None).map(|(recorded, _)| recorded)
}

// SQLite retains bindings across resets. Reuse the non-identity bindings
// while they match, which is common for scans of similarly sized files.
// Each statement tracks its own bindings and starts with all fields unbound.
struct ReadUpdate<'a> {
    statement: rusqlite::CachedStatement<'a>,
    bound: Option<(KeyParts, i64, i64)>,
}

impl<'a> ReadUpdate<'a> {
    fn new(connection: &'a Connection, sql: &str) -> io::Result<Self> {
        Ok(Self {
            statement: connection.prepare_cached(sql).map_err(db_error)?,
            bound: None,
        })
    }

    fn execute(
        &mut self,
        parts: KeyParts,
        key: &[u8],
        time: i64,
        bytes: i64,
    ) -> rusqlite::Result<usize> {
        let binding = (parts, time, bytes);
        if self.bound != Some(binding) {
            self.statement.raw_bind_parameter(1, parts.volume)?;
            self.statement.raw_bind_parameter(3, parts.length)?;
            self.statement.raw_bind_parameter(4, parts.mtime_s)?;
            self.statement.raw_bind_parameter(5, parts.mtime_ns)?;
            self.statement.raw_bind_parameter(6, parts.ctime_s)?;
            self.statement.raw_bind_parameter(7, parts.ctime_ns)?;
            self.statement.raw_bind_parameter(8, time)?;
            self.statement.raw_bind_parameter(9, bytes)?;
            self.bound = Some(binding);
        }
        self.statement.raw_bind_parameter(2, key)?;
        self.statement.raw_execute()
    }
}

// The SQL predicate checks the complete fingerprint and the consistent
// subset of profiles; any other row takes the normal validated path.
fn try_simple_read(
    statement: &mut ReadUpdate<'_>,
    event: AccessObservation,
    query: QueryId,
) -> io::Result<bool> {
    use veliqo_domain::access::AccessKind;
    let valid_stamp = |stamp: Option<(i64, i64)>| {
        stamp.is_some_and(|(_, nanos)| (0..1_000_000_000).contains(&nanos))
    };
    if event.kind != AccessKind::Read
        || event.bytes == 0
        || event.at_unix_seconds < 0
        || event.file.length > i64::MAX as u64
        || !valid_stamp(event.file.modified)
        || !valid_stamp(event.file.change)
    {
        return Ok(false);
    }
    let parts = KeyParts::new(&event.file);
    let key = KeyParts::file_bytes(&event.file);
    let bytes = event.bytes.min(i64::MAX as u64) as i64;
    let changed = METRICS
        .timed(query, || {
            statement.execute(parts, &key, event.at_unix_seconds, bytes)
        })
        .map_err(db_error)?;
    Ok(changed == 1)
}

// Distinct batches need no identity map or intermediate profile array.
fn record_ordered_unique(
    transaction: &rusqlite::Transaction<'_>,
    events: &[AccessObservation],
    mut cache: Option<&mut ProfileCache>,
) -> io::Result<(usize, Vec<AccessProfile>)> {
    let mut read = transaction
        .prepare_cached(SELECT_PROFILE)
        .map_err(db_error)?;
    let mut writer = ProfileWriter::new(transaction)?;
    let mut simple = if cache.is_none() {
        Some(ReadUpdate::new(
            transaction,
            crate::sql::statements::ACCESS_UPDATE_SIMPLE_READ,
        )?)
    } else {
        None
    };
    let mut advancing = if cache.is_none() {
        Some(ReadUpdate::new(
            transaction,
            crate::sql::statements::ACCESS_UPDATE_ADVANCING_READ,
        )?)
    } else {
        None
    };
    let mut prefer_advancing = false;
    let mut recorded = 0;
    let mut attempts = 0;
    let mut successes = 0;
    let mut published = Vec::new();
    for event in events {
        if let (Some(same), Some(advance)) = (simple.as_mut(), advancing.as_mut()) {
            attempts += 1;
            let matched = if prefer_advancing {
                try_simple_read(advance, *event, QueryId::AccessUpdateAdvancingRead)?
            } else if try_simple_read(same, *event, QueryId::AccessUpdateSimpleRead)? {
                true
            } else {
                let matched = try_simple_read(advance, *event, QueryId::AccessUpdateAdvancingRead)?;
                prefer_advancing = matched;
                matched
            };
            if matched {
                successes += 1;
                recorded += 1;
                continue;
            }
            // Stop probing after a short run of misses on new or changed files.
            if attempts >= 4 && successes * 2 < attempts {
                simple = None;
                advancing = None;
            }
        }
        let cached = cache
            .as_deref_mut()
            .and_then(|cache| cache.get(event.file.id));
        let previous = match cached {
            Some(profile) => Some(profile),
            None => read_profile(&mut read, event.file.id)?,
        };
        if let Some(profile) = writer.record(previous, *event)? {
            if cache.is_some() {
                published.push(profile);
            }
            recorded += 1;
        }
    }
    Ok((recorded, published))
}

/// Read identities in indexed tiles. The binding buffers live on the stack;
/// even a miss does not allocate a key or a SQLite result.
fn read_profiles(
    connection: &Connection,
    ids: &[FileId],
) -> io::Result<Vec<Option<AccessProfile>>> {
    let mut result = vec![None; ids.len()];
    if ids.len() == 1 {
        let mut statement = connection
            .prepare_cached(SELECT_PROFILE)
            .map_err(db_error)?;
        result[0] = read_profile(&mut statement, ids[0])?;
        return Ok(result);
    }
    for (tile, output) in ids.chunks(LOOKUP_TILE).zip(result.chunks_mut(LOOKUP_TILE)) {
        let mut volumes = [None; LOOKUP_TILE];
        let mut files = [[0_u8; 16]; LOOKUP_TILE];
        for (i, id) in tile.iter().enumerate() {
            volumes[i] = Some(id.volume as i64);
            files[i] = id.file.to_le_bytes();
        }
        let bindings =
            (0..LOOKUP_TILE).flat_map(|i| [&volumes[i] as &dyn ToSql, &files[i] as &dyn ToSql]);
        let mut statement = connection
            .prepare_cached(crate::sql::statements::ACCESS_SELECT_BATCH)
            .map_err(db_error)?;
        METRICS.timed(QueryId::AccessSelectBatch, || -> io::Result<()> {
            let mut rows = statement
                .query(params_from_iter(bindings))
                .map_err(db_error)?;
            while let Some(row) = rows.next().map_err(db_error)? {
                let position: usize = row.get(0).map_err(db_error)?;
                let id = *tile.get(position).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid profile position")
                })?;
                let profile = decode_profile(row, id, 1).map_err(db_error)?;
                if profile.is_consistent() {
                    output[position] = Some(profile);
                }
            }
            Ok(())
        })?;
    }
    Ok(result)
}

// A batch spanning multiple SQL statements must see a single database view.
fn read_consistent_profiles(
    connection: &mut Connection,
    ids: &[FileId],
) -> io::Result<Vec<Option<AccessProfile>>> {
    if ids.len() <= LOOKUP_TILE {
        return read_profiles(connection, ids);
    }
    let transaction = connection.transaction().map_err(db_error)?;
    let profiles = read_profiles(&transaction, ids)?;
    transaction.commit().map_err(db_error)?;
    Ok(profiles)
}

// A compact immutable directory. Probing is bounded even for adversarial
// identities; overflow uses the standard keyed hash map. The seed is unique to
// each snapshot and equality always checks the complete identity.
struct SnapshotTable {
    seed: u64,
    slots: Vec<u32>,
    profiles: Vec<AccessProfile>,
    overflow: HashMap<FileId, AccessProfile>,
}

impl SnapshotTable {
    const PROBES: usize = 16;

    fn new(capacity: usize) -> Self {
        Self {
            seed: RandomState::new().hash_one(0_u64),
            slots: vec![0; (capacity.saturating_mul(2)).max(2).next_power_of_two()],
            profiles: Vec::with_capacity(capacity),
            overflow: HashMap::new(),
        }
    }

    #[inline]
    fn start(&self, id: FileId) -> usize {
        let mut x = (id.file as u64)
            ^ ((id.file >> 64) as u64).rotate_left(23)
            ^ id.volume.rotate_left(41)
            ^ self.seed;
        x ^= x >> 30;
        x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
        (x ^ (x >> 31)) as usize & (self.slots.len() - 1)
    }

    fn insert(&mut self, profile: AccessProfile) {
        let id = profile.file.id;
        let start = self.start(id);
        let mask = self.slots.len() - 1;
        for offset in 0..Self::PROBES.min(self.slots.len()) {
            let slot = (start + offset) & mask;
            let index = self.slots[slot];
            if index == 0 {
                self.profiles.push(profile);
                self.slots[slot] = self.profiles.len() as u32;
                return;
            }
            if self.profiles[index as usize - 1].file.id == id {
                self.profiles[index as usize - 1] = profile;
                return;
            }
        }
        self.overflow.insert(id, profile);
    }

    #[inline]
    fn get(&self, id: FileId) -> Option<&AccessProfile> {
        let start = self.start(id);
        let mask = self.slots.len() - 1;
        for offset in 0..Self::PROBES.min(self.slots.len()) {
            let index = self.slots[(start + offset) & mask];
            if index == 0 {
                return None;
            }
            let profile = &self.profiles[index as usize - 1];
            if profile.file.id == id {
                return Some(profile);
            }
        }
        self.overflow.get(&id)
    }
}

/// Immutable, bounded point-in-time view. Lookups allocate nothing and do not
/// access SQLite. Call `is_current` at a batch boundary before reusing it.
/// A snapshot is advisory and never authorizes filesystem mutations.
#[derive(Clone)]
pub struct AccessSnapshot {
    profiles: Arc<SnapshotTable>,
    owner: Arc<()>,
    data_version: i64,
    local_changes: u64,
}

impl AccessSnapshot {
    /// Return the underlying value.
    pub fn get(&self, file: &FileFingerprint) -> Option<&AccessProfile> {
        self.profiles
            .get(file.id)
            .filter(|profile| profile.file == *file)
    }

    /// Validate against the same connection. Other connections' commits and
    /// local writes invalidate the snapshot, including unrelated changes.
    pub fn is_current(&self, index: &ChunkIndex) -> io::Result<bool> {
        if !Arc::ptr_eq(&self.owner, &index.snapshot_owner) {
            return Ok(false);
        }
        let connection = index.lock();
        Ok(connection.total_changes() == self.local_changes
            && data_version(&connection)? == self.data_version)
    }
}

pub(super) fn data_version(connection: &Connection) -> io::Result<i64> {
    connection
        .pragma_query_value(None, "data_version", |row| row.get(0))
        .map_err(db_error)
}

fn record_general(
    transaction: &rusqlite::Transaction<'_>,
    events: &[AccessObservation],
    now: i64,
    cache: &mut ProfileCache,
) -> io::Result<(usize, Vec<AccessProfile>)> {
    if events.is_empty() {
        return Ok((0, Vec::new()));
    }
    if events.iter().all(|event| event.at_unix_seconds <= now)
        && events
            .windows(2)
            .all(|pair| pair[0].file.id < pair[1].file.id)
    {
        let ids: Vec<_> = events.iter().map(|event| event.file.id).collect();
        let use_cache = cache.begin_batch(&ids);
        return record_ordered_unique(transaction, events, use_cache.then_some(cache));
    }
    let mut positions = HashMap::with_capacity(events.len());
    let mut ids = Vec::with_capacity(events.len());
    for event in events.iter().filter(|event| event.at_unix_seconds <= now) {
        positions.entry(event.file.id).or_insert_with(|| {
            let position = ids.len();
            ids.push(event.file.id);
            position
        });
    }
    // For writes, cached point lookups outperform the tiled query at high
    // occupancy. Read-only batches use the tiled query to reduce SQL calls.
    let use_cache = cache.begin_batch(&ids);
    if !use_cache && ids.len() == events.len() {
        return Ok((record_uncached_unique(transaction, events)?, Vec::new()));
    }
    let mut profiles: Vec<_> = if use_cache {
        ids.iter().map(|id| cache.get(*id)).collect()
    } else {
        vec![None; ids.len()]
    };
    if ids.len() >= LOOKUP_TILE {
        let mut statement = transaction
            .prepare_cached(SELECT_PROFILE)
            .map_err(db_error)?;
        for (profile, id) in profiles.iter_mut().zip(&ids) {
            if profile.is_none() {
                *profile = read_profile(&mut statement, *id)?;
            }
        }
    } else {
        let missing: Vec<_> = ids
            .iter()
            .zip(&profiles)
            .filter_map(|(id, profile)| profile.is_none().then_some(*id))
            .collect();
        let mut loaded = read_profiles(transaction, &missing)?.into_iter();
        for profile in &mut profiles {
            if profile.is_none() {
                *profile = loaded.next().flatten();
            }
        }
    }
    let mut recorded = 0;
    let mut published = Vec::new();
    {
        let mut writer = ProfileWriter::new(transaction)?;
        let mut write_change =
            |original: Option<AccessProfile>, profile: AccessProfile| -> io::Result<()> {
                writer.write(original, profile)?;
                if use_cache {
                    published.push(profile);
                }
                Ok(())
            };
        if ids.len() == events.len() {
            // Every event has a distinct identity and was accepted by the
            // time filter. The read order is the original event order.
            for (original, event) in profiles.iter().zip(events) {
                if let Some(profile) = AccessProfile::observe(*original, *event) {
                    write_change(*original, profile)?;
                    recorded += 1;
                }
            }
        } else {
            let originals = profiles.clone();
            let mut dirty = vec![false; ids.len()];
            for event in events.iter().filter(|event| event.at_unix_seconds <= now) {
                let position = positions[&event.file.id];
                if let Some(profile) = AccessProfile::observe(profiles[position], *event) {
                    profiles[position] = Some(profile);
                    dirty[position] = true;
                    recorded += 1;
                }
            }
            for ((profile, original), changed) in profiles.into_iter().zip(originals).zip(dirty) {
                if changed && let Some(profile) = profile {
                    write_change(original, profile)?;
                }
            }
        }
    }
    Ok((recorded, published))
}

impl ChunkIndex {
    /// Record at most 1024 observations atomically. Stale or invalid events
    /// are rejected and excluded from the returned count.
    pub fn record_accesses(&self, events: &[AccessObservation]) -> io::Result<usize> {
        self.record_accesses_inner(events, None)
    }

    /// Record observations only while the registered volume identity still
    /// matches. The identity check and the profile writes share one transaction.
    pub fn record_volume_accesses(
        &self,
        volume: u64,
        identity: &str,
        events: &[AccessObservation],
    ) -> io::Result<usize> {
        if identity.is_empty()
            || identity.len() > 256
            || events.iter().any(|e| e.file.id.volume != volume)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid access volume",
            ));
        }
        self.record_accesses_inner(events, Some((volume, identity)))
    }

    fn record_accesses_inner(
        &self,
        events: &[AccessObservation],
        volume: Option<(u64, &str)>,
    ) -> io::Result<usize> {
        if events.len() > BATCH_ROWS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "access batch exceeds 1024",
            ));
        }
        if events.is_empty() {
            return Ok(0);
        }
        let mut connection = self.lock();
        // Reserve the writer before reading. Two processes must not both
        // observe the same old counters and then overwrite one another.
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        if let Some((volume, identity)) = volume {
            let matches: bool = transaction
                .query_registered(
                    crate::sql::index::QueryId::AccessRecordAccessesInnerSelect,
                    params![volume as i64, identity.as_bytes()],
                    |row| row.get(0),
                )
                .map_err(db_error)?;
            if !matches {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "volume identity changed",
                ));
            }
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs()
            .min(i64::MAX as u64) as i64;
        // The connection lock always precedes the cache lock. The immediate
        // transaction prevents another writer changing profiles after sync.
        let mut cache = self
            .access_cache
            .lock()
            .map_err(|_| io::Error::other("access profile cache lock poisoned"))?;
        if cache.enabled() {
            cache.sync(data_version(&transaction)?, transaction.total_changes());
        }
        let (recorded, published) = record_general(&transaction, events, now, &mut cache)?;
        transaction.commit().map_err(db_error)?;
        cache.committed(connection.total_changes());
        for profile in published {
            cache.insert(profile);
        }
        Ok(recorded)
    }

    /// Look up an ordered, bounded batch. A changed fingerprint is a miss.
    pub fn load_access_profiles(
        &self,
        files: &[FileFingerprint],
    ) -> io::Result<Vec<Option<AccessProfile>>> {
        if files.len() > BATCH_ROWS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "access batch exceeds 1024",
            ));
        }
        let ids: Vec<_> = files.iter().map(|file| file.id).collect();
        let mut connection = self.lock();
        let mut cache = self
            .access_cache
            .lock()
            .map_err(|_| io::Error::other("access profile cache lock poisoned"))?;
        let profiles = if cache.enabled() {
            let version = data_version(&connection)?;
            cache.sync(version, connection.total_changes());
            if !cache.begin_batch(&ids) {
                let profiles = read_consistent_profiles(&mut connection, &ids)?;
                // This path reads directly from SQLite, without mixing in
                // any process-local values.
                return Ok(profiles
                    .into_iter()
                    .zip(files)
                    .map(|(profile, file)| profile.filter(|profile| profile.file == *file))
                    .collect());
            }
            let mut profiles: Vec<_> = ids.iter().map(|id| cache.get(*id)).collect();
            // A batch can contain the same cold identity many times. Read it
            // once, then scatter the result back to its original positions.
            let mut positions = HashMap::new();
            let mut missing = Vec::new();
            for (id, profile) in ids.iter().zip(&profiles) {
                if profile.is_none() {
                    positions.entry(*id).or_insert_with(|| {
                        let position = missing.len();
                        missing.push(*id);
                        position
                    });
                }
            }
            let loaded = read_profiles(&connection, &missing)?;
            for (id, profile) in ids.iter().zip(&mut profiles) {
                if profile.is_none() {
                    *profile = positions.get(id).and_then(|position| loaded[*position]);
                }
            }
            let after = data_version(&connection)?;
            if after == version {
                for profile in loaded.iter().flatten() {
                    cache.insert(*profile);
                }
                profiles
            } else {
                // A different connection committed while this batch was
                // read. Discard all cached values and read one fresh view.
                cache.sync(after, connection.total_changes());
                let transaction = connection.unchecked_transaction().map_err(db_error)?;
                let fresh = read_profiles(&transaction, &ids)?;
                transaction.commit().map_err(db_error)?;
                fresh
            }
        } else {
            cache.begin_batch(&ids);
            read_consistent_profiles(&mut connection, &ids)?
        };
        Ok(profiles
            .into_iter()
            .zip(files)
            .map(|(profile, file)| profile.filter(|profile| profile.file == *file))
            .collect())
    }

    /// Return process-local profile cache counters without reading SQLite.
    pub fn access_cache_stats(&self) -> super::AccessCacheStats {
        self.access_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stats()
    }

    /// Build a consistent bounded snapshot. Retry when another connection
    /// commits during construction instead of publishing a mixed view.
    pub fn access_snapshot(&self, files: &[FileFingerprint]) -> io::Result<AccessSnapshot> {
        if files.len() > MAX_ACCESS_SNAPSHOT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "access snapshot exceeds 8192",
            ));
        }
        let mut connection = self.lock();
        for _ in 0..3 {
            let version = data_version(&connection)?;
            let changes = connection.total_changes();
            let transaction = connection.transaction().map_err(db_error)?;
            let mut profiles = SnapshotTable::new(files.len());
            for batch in files.chunks(BATCH_ROWS) {
                let ids: Vec<_> = batch.iter().map(|file| file.id).collect();
                for (file, profile) in batch.iter().zip(read_profiles(&transaction, &ids)?) {
                    if let Some(profile) = profile.filter(|profile| profile.file == *file) {
                        profiles.insert(profile);
                    }
                }
            }
            transaction.commit().map_err(db_error)?;
            if data_version(&connection)? == version && connection.total_changes() == changes {
                return Ok(AccessSnapshot {
                    profiles: Arc::new(profiles),
                    owner: Arc::clone(&self.snapshot_owner),
                    data_version: version,
                    local_changes: changes,
                });
            }
        }
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "index changed while building snapshot",
        ))
    }
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
