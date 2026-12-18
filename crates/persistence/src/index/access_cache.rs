//! Bounded admission for validated access profiles. The caller owns database
//! version checks and only publishes writes after a successful commit.
use std::collections::{HashMap, HashSet, VecDeque, hash_map::RandomState};
use std::hash::BuildHasher;
use veliqo_domain::{access::AccessProfile, filesystem::FileId};

const CAPACITY: usize = 8192;
// Keep the sketch wider than the cache and age it before one-hit scans
// saturate the doorkeeper. Its size remains independent of the index size.
const WIDTH: usize = 16_384;
const AGE: u64 = 65_536;
// Four probes keep one-hit scan keys out of the frequency rows even near
// the end of an aging window. A single-bit door saturates under such scans.
const DOOR_BITS: usize = WIDTH * 64;
const PROBATION: usize = CAPACITY / 10;
const SAMPLE_KEYS: usize = 128;
const SAMPLES_PER_BATCH: usize = 16;
const IDLE_BATCHES: u8 = 8;

/// Admission policy for the process-local access profile cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccessCachePolicy {
    /// Read directly from SQLite without retaining profiles.
    Bypass,
    /// Admit repeated keys using an aged frequency sketch and FIFO eviction.
    #[default]
    TinyLfu,
    /// Use a small probation FIFO, a main FIFO with second chances and a ghost queue.
    S3Fifo,
}

/// Process-local cache counters. They do not describe SQLite page-cache hits.
#[derive(Debug, Clone, Copy, Default)]
pub struct AccessCacheStats {
    /// Requests bypassing the cache after workload sampling or by policy.
    pub bypassed: u64,
    /// Requests served from a validated cached profile.
    pub hits: u64,
    /// Requests requiring a database lookup.
    pub misses: u64,
    /// Profiles admitted to the cache.
    pub admissions: u64,
    /// Profiles removed by the capacity limit.
    pub evictions: u64,
    /// Cache clears caused by database changes.
    pub invalidations: u64,
    /// Number of retained profiles.
    pub entries: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Queue {
    Small,
    Main,
}

struct Entry {
    profile: AccessProfile,
    frequency: u8,
    queue: Queue,
}

struct Sketch {
    rows: [[u8; WIDTH]; 4],
    door: [u64; DOOR_BITS / 64],
    samples: u64,
}

impl Default for Sketch {
    fn default() -> Self {
        Self {
            rows: [[0; WIDTH]; 4],
            door: [0; DOOR_BITS / 64],
            samples: 0,
        }
    }
}

impl Sketch {
    fn door_slots(hash: u64) -> [usize; 4] {
        let start = (hash >> 44) as usize;
        let step = ((hash >> 24) as usize & (DOOR_BITS - 1)) | 1;
        std::array::from_fn(|i| start.wrapping_add(i.wrapping_mul(step)) & (DOOR_BITS - 1))
    }

    fn door_contains(&self, hash: u64) -> bool {
        Self::door_slots(hash)
            .into_iter()
            .all(|bit| self.door[bit / 64] & (1_u64 << (bit % 64)) != 0)
    }

    fn slots(hash: u64) -> [usize; 4] {
        let a = hash as usize;
        let b = (hash >> 32) as usize | 1;
        std::array::from_fn(|i| a.wrapping_add(i.wrapping_mul(b)) & (WIDTH - 1))
    }

    fn observe(&mut self, hash: u64) {
        self.samples += 1;
        if self.samples == AGE {
            for row in &mut self.rows {
                for count in row {
                    *count /= 2;
                }
            }
            self.door.fill(0);
            self.samples = 0;
        }
        if !self.door_contains(hash) {
            for bit in Self::door_slots(hash) {
                self.door[bit / 64] |= 1_u64 << (bit % 64);
            }
            return;
        }
        for (row, slot) in self.rows.iter_mut().zip(Self::slots(hash)) {
            row[slot] = row[slot].saturating_add(1).min(15);
        }
    }

    fn estimate(&self, hash: u64) -> u8 {
        let door = u8::from(self.door_contains(hash));
        self.rows
            .iter()
            .zip(Self::slots(hash))
            .map(|(row, slot)| row[slot])
            .min()
            .unwrap_or(0)
            + door
    }
}

pub(super) struct ProfileCache {
    policy: AccessCachePolicy,
    hash: RandomState,
    sketch: Option<Box<Sketch>>,
    entries: HashMap<FileId, Entry>,
    small: VecDeque<FileId>,
    main: VecDeque<FileId>,
    ghost: HashMap<FileId, u64>,
    ghost_order: VecDeque<(FileId, u64)>,
    ghost_generation: u64,
    sampled: HashSet<u64>,
    sample_order: VecDeque<u64>,
    sample_round: usize,
    active: bool,
    last_hits: u64,
    idle_batches: u8,
    version: Option<(i64, u64)>,
    stats: AccessCacheStats,
}

impl ProfileCache {
    pub(super) fn new(policy: AccessCachePolicy) -> Self {
        Self {
            policy,
            hash: RandomState::new(),
            sketch: None,
            entries: HashMap::new(),
            small: VecDeque::new(),
            main: VecDeque::new(),
            ghost: HashMap::new(),
            ghost_order: VecDeque::new(),
            ghost_generation: 0,
            version: None,
            sampled: HashSet::new(),
            sample_order: VecDeque::new(),
            sample_round: 0,
            active: false,
            last_hits: 0,
            idle_batches: 0,
            stats: AccessCacheStats::default(),
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.policy != AccessCachePolicy::Bypass
    }

    /// Sample batches while bypassing to detect reuse without hashing or
    /// retaining every key in a scan. The sample is advisory and bounded.
    pub(super) fn begin_batch(&mut self, ids: &[FileId]) -> bool {
        if ids.is_empty() {
            return false;
        }
        if self.enabled() && self.active {
            if self.stats.hits == self.last_hits {
                self.idle_batches = self.idle_batches.saturating_add(1);
                if self.idle_batches >= IDLE_BATCHES {
                    self.active = false;
                    self.sampled.clear();
                    self.sample_order.clear();
                }
            } else {
                self.idle_batches = 0;
            }
            self.last_hits = self.stats.hits;
        }
        if self.enabled() && !self.active {
            let stride = ids.len().div_ceil(SAMPLES_PER_BATCH - 1);
            // Rotate the sampling offset so periodic workloads cannot hide
            // reuse behind a fixed stride.
            let offset = self.sample_round % stride;
            self.sample_round = self.sample_round.wrapping_add(1);
            for id in std::iter::once(&ids[0]).chain(ids.iter().skip(offset.max(1)).step_by(stride))
            {
                let hash = self.hash.hash_one(id);
                if !self.sampled.insert(hash) {
                    self.active = true;
                    self.idle_batches = 0;
                    self.last_hits = self.stats.hits;
                } else {
                    self.sample_order.push_back(hash);
                    if self.sample_order.len() > SAMPLE_KEYS
                        && let Some(old) = self.sample_order.pop_front()
                    {
                        self.sampled.remove(&old);
                    }
                }
            }
        }
        if !self.enabled() || !self.active {
            self.stats.bypassed = self.stats.bypassed.saturating_add(ids.len() as u64);
            false
        } else {
            true
        }
    }

    pub(super) fn sync(&mut self, version: i64, changes: u64) {
        let next = (version, changes);
        if self.version.is_some_and(|old| old != next) {
            self.entries.clear();
            self.small.clear();
            self.main.clear();
            self.ghost.clear();
            self.ghost_order.clear();
            self.sampled.clear();
            self.sample_order.clear();
            self.active = false;
            self.idle_batches = 0;
            self.sketch = None;
            self.stats.invalidations = self.stats.invalidations.saturating_add(1);
        }
        self.version = Some(next);
    }

    /// Advance the local version only after this cache's transaction commits.
    pub(super) fn committed(&mut self, changes: u64) {
        if let Some((version, _)) = self.version {
            self.version = Some((version, changes));
        }
    }

    pub(super) fn get(&mut self, id: FileId) -> Option<AccessProfile> {
        if !self.enabled() {
            return None;
        }
        let hash = self.hash.hash_one(id);
        if self.policy == AccessCachePolicy::TinyLfu {
            self.sketch.get_or_insert_with(Box::default).observe(hash);
        }
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.frequency = entry.frequency.saturating_add(1).min(3);
            self.stats.hits = self.stats.hits.saturating_add(1);
            Some(entry.profile)
        } else {
            self.stats.misses = self.stats.misses.saturating_add(1);
            None
        }
    }

    pub(super) fn insert(&mut self, profile: AccessProfile) {
        if !self.enabled() {
            return;
        }
        let id = profile.file.id;
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.profile = profile;
            return;
        }
        if self.policy == AccessCachePolicy::TinyLfu {
            let Some(sketch) = self.sketch.as_ref() else {
                return;
            };
            let frequency = sketch.estimate(self.hash.hash_one(id));
            if frequency < 2 {
                return;
            }
            if self.entries.len() == CAPACITY {
                let Some(victim) = self.main.front().copied() else {
                    return;
                };
                if frequency < sketch.estimate(self.hash.hash_one(victim)) {
                    return;
                }
                self.main.pop_front();
                self.entries.remove(&victim);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
            }
            self.main.push_back(id);
            self.entries.insert(
                id,
                Entry {
                    profile,
                    frequency: 0,
                    queue: Queue::Main,
                },
            );
        } else {
            // A ghost hit skips probation. Keep the ghost queue bounded even
            // when keys are reused before reaching its tail.
            if self.ghost.remove(&id).is_some() {
                self.trim_main();
                self.main.push_back(id);
                self.entries.insert(
                    id,
                    Entry {
                        profile,
                        frequency: 0,
                        queue: Queue::Main,
                    },
                );
            } else {
                if self.small.len() >= PROBATION {
                    self.trim_small();
                }
                self.small.push_back(id);
                self.entries.insert(
                    id,
                    Entry {
                        profile,
                        frequency: 0,
                        queue: Queue::Small,
                    },
                );
            }
        }
        self.stats.admissions = self.stats.admissions.saturating_add(1);
    }

    fn trim_small(&mut self) {
        if let Some(id) = self.small.pop_front() {
            if self
                .entries
                .get(&id)
                .is_some_and(|entry| entry.frequency > 0)
            {
                self.trim_main();
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.queue = Queue::Main;
                    entry.frequency = 0;
                }
                self.main.push_back(id);
            } else {
                self.entries.remove(&id);
                self.ghost_generation = self.ghost_generation.wrapping_add(1);
                let generation = self.ghost_generation;
                self.ghost.insert(id, generation);
                self.ghost_order.push_back((id, generation));
                if self.ghost_order.len() > CAPACITY
                    && let Some((old, generation)) = self.ghost_order.pop_front()
                    && self.ghost.get(&old) == Some(&generation)
                {
                    self.ghost.remove(&old);
                }
                self.stats.evictions = self.stats.evictions.saturating_add(1);
            }
        }
    }

    fn trim_main(&mut self) {
        while self.main.len() >= CAPACITY - PROBATION {
            let Some(id) = self.main.pop_front() else {
                break;
            };
            if let Some(entry) = self.entries.get_mut(&id)
                && entry.frequency > 0
            {
                entry.frequency -= 1;
                self.main.push_back(id);
                continue;
            }
            self.entries.remove(&id);
            self.stats.evictions = self.stats.evictions.saturating_add(1);
        }
    }

    pub(super) fn stats(&self) -> AccessCacheStats {
        AccessCacheStats {
            entries: self.entries.len(),
            ..self.stats
        }
    }
}

#[cfg(test)]
#[path = "access_cache_tests.rs"]
mod tests;
