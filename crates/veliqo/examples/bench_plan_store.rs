//! Synthetic, bounded-memory index scaling and packed-shard experiment.
//! Run with cargo run --release -p veliqo --example bench_plan_store.
//! VELIQO_BENCH_SIZES accepts comma-separated row counts. No user files are read.
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    fs,
    hash::{BuildHasher, Hash, Hasher},
    hint::black_box,
    io,
    mem::size_of,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const RECORD_BYTES: usize = 112;
const HEADER_BYTES: usize = 32;
const MAGIC: u32 = 0x5650_5331;

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset + 8)?.try_into().ok()?,
    ))
}
use veliqo::{
    domain::{filesystem::FileId, fingerprint::FileFingerprint},
    persistence::{ChunkIndex, IndexConfig, PlanMember, PlanScope},
};

fn path(id: usize) -> PathBuf {
    Path::new("/fixture")
        .join(format!("d{:06}", id / 125))
        .join(format!("f{id:09}.bin"))
}

fn member(id: usize) -> PlanMember {
    let mut digest = [0; 32];
    digest[..8].copy_from_slice(&((id / 2) as u64).to_le_bytes());
    PlanMember {
        path: path(id),
        fingerprint: FileFingerprint {
            id: FileId {
                volume: 1,
                file: id as u128 + 1,
            },
            length: 9984,
            modified: Some((100, 1)),
            change: Some((100, 2)),
        },
        digest: Some(digest),
    }
}

fn hash_path_sip(path: &Path) -> u64 {
    let mut hash = DefaultHasher::new();
    path.as_os_str().as_encoded_bytes().hash(&mut hash);
    hash.finish()
}

fn hash_path_fold(path: &Path) -> u64 {
    let mut hash = foldhash::fast::FixedState::with_seed(42).build_hasher();
    hash.write(path.as_os_str().as_encoded_bytes());
    hash.finish()
}

fn hash_function(id: u32) -> io::Result<fn(&Path) -> u64> {
    match id {
        0 => Ok(hash_path_sip),
        1 => Ok(hash_path_fold),
        _ => Err(io::Error::other("unknown packed hash algorithm")),
    }
}

// Experimental immutable shard. The prefix dictionary and suffix arena
// avoid storing repeated directory names. Slots refer to fixed-size records.
struct Record {
    prefix: u32,
    offset: u32,
    length: u32,
    fingerprint: FileFingerprint,
    digest: Option<[u8; 32]>,
}

struct PackedShard {
    prefixes: Vec<Vec<u8>>,
    suffixes: Vec<u8>,
    records: Vec<Record>,
    slots: Vec<u32>,
    hash_id: u32,
    hash: fn(&Path) -> u64,
}

impl PackedShard {
    fn build(count: usize, hash_id: u32) -> io::Result<Self> {
        let hash = hash_function(hash_id)?;
        let mut shard = Self {
            prefixes: Vec::new(),
            suffixes: Vec::new(),
            records: Vec::with_capacity(count),
            slots: vec![0; (count * 2).next_power_of_two()],
            hash_id,
            hash,
        };
        let mut prefixes = HashMap::<PathBuf, u32>::new();
        for id in 0..count {
            let item = member(id);
            let parent = item
                .path
                .parent()
                .ok_or_else(|| io::Error::other("missing parent"))?;
            let prefix = match prefixes.get(parent) {
                Some(id) => *id,
                None => {
                    let id = u32::try_from(shard.prefixes.len()).map_err(io::Error::other)?;
                    shard
                        .prefixes
                        .push(parent.as_os_str().as_encoded_bytes().to_vec());
                    prefixes.insert(parent.to_path_buf(), id);
                    id
                }
            };
            let name = item
                .path
                .file_name()
                .ok_or_else(|| io::Error::other("missing name"))?
                .as_encoded_bytes();
            let offset = u32::try_from(shard.suffixes.len()).map_err(io::Error::other)?;
            let length = u32::try_from(name.len()).map_err(io::Error::other)?;
            shard.suffixes.extend_from_slice(name);
            let mut slot = (shard.hash)(&item.path) as usize & (shard.slots.len() - 1);
            while shard.slots[slot] != 0 {
                slot = (slot + 1) & (shard.slots.len() - 1);
            }
            shard.slots[slot] = u32::try_from(id + 1).map_err(io::Error::other)?;
            shard.records.push(Record {
                prefix,
                offset,
                length,
                fingerprint: item.fingerprint,
                digest: item.digest,
            });
        }
        Ok(shard)
    }

    fn get(&self, path: &Path) -> Option<&Record> {
        let parent = path.parent()?.as_os_str().as_encoded_bytes();
        let name = path.file_name()?.as_encoded_bytes();
        let mut slot = (self.hash)(path) as usize & (self.slots.len() - 1);
        for _ in 0..self.slots.len() {
            let id = self.slots[slot];
            if id == 0 {
                return None;
            }
            let record = &self.records[id as usize - 1];
            let start = record.offset as usize;
            if self.prefixes[record.prefix as usize] == parent
                && &self.suffixes[start..start + record.length as usize] == name
            {
                return Some(record);
            }
            slot = (slot + 1) & (self.slots.len() - 1);
        }
        None
    }

    fn allocated_bytes(&self) -> usize {
        self.prefixes.capacity() * size_of::<Vec<u8>>()
            + self.prefixes.iter().map(Vec::capacity).sum::<usize>()
            + self.suffixes.capacity()
            + self.records.capacity() * size_of::<Record>()
            + self.slots.capacity() * size_of::<u32>()
    }

    fn write_snapshot(&self, path: &Path) -> io::Result<()> {
        use std::io::{BufWriter, Write};
        let mut file = BufWriter::new(fs::File::create_new(path)?);
        let prefix_bytes: usize = self.prefixes.iter().map(Vec::len).sum();
        let number = |n: usize| u32::try_from(n).map_err(io::Error::other);
        for value in [
            MAGIC,
            1,
            number(self.prefixes.len())?,
            number(prefix_bytes)?,
            number(self.suffixes.len())?,
            number(self.records.len())?,
            number(self.slots.len())?,
            self.hash_id,
        ] {
            file.write_all(&value.to_le_bytes())?;
        }
        let mut offset = 0usize;
        for prefix in &self.prefixes {
            file.write_all(&number(offset)?.to_le_bytes())?;
            file.write_all(&number(prefix.len())?.to_le_bytes())?;
            offset += prefix.len();
        }
        for prefix in &self.prefixes {
            file.write_all(prefix)?;
        }
        file.write_all(&self.suffixes)?;
        for record in &self.records {
            for value in [record.prefix, record.offset, record.length] {
                file.write_all(&value.to_le_bytes())?;
            }
            let stamp = record.fingerprint;
            let (ms, mn) = stamp
                .modified
                .ok_or_else(|| io::Error::other("missing timestamp"))?;
            let (cs, cn) = stamp
                .change
                .ok_or_else(|| io::Error::other("missing timestamp"))?;
            file.write_all(&stamp.id.volume.to_le_bytes())?;
            file.write_all(&stamp.id.file.to_le_bytes())?;
            file.write_all(&stamp.length.to_le_bytes())?;
            for value in [ms, mn, cs, cn] {
                file.write_all(&value.to_le_bytes())?;
            }
            file.write_all(&record.digest.unwrap_or_default())?;
            file.write_all(&u32::from(record.digest.is_some()).to_le_bytes())?;
        }
        for slot in &self.slots {
            file.write_all(&slot.to_le_bytes())?;
        }
        file.flush()
    }
}

// Research-only format. Offsets and lengths are checked before reading.
struct MappedShard {
    map: memmap2::Mmap,
    prefix_count: usize,
    prefix_data: usize,
    suffix_data: usize,
    records: usize,
    record_count: usize,
    slots: usize,
    slot_count: usize,
    hash: fn(&Path) -> u64,
}

impl MappedShard {
    fn open_owned_fixture(path: &Path) -> io::Result<Self> {
        let file = fs::File::open(path)?;
        // SAFETY: this benchmark creates a private fixture, closes its only
        // writer before mapping, and never modifies or truncates it while mapped.
        let map = unsafe { memmap2::MmapOptions::new().map(&file)? };
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid packed fixture");
        if read_u32(&map, 0) != Some(MAGIC) || read_u32(&map, 4) != Some(1) {
            return Err(invalid());
        }
        let field = |offset| {
            read_u32(&map, offset)
                .map(|v| v as usize)
                .ok_or_else(invalid)
        };
        let prefix_count = field(8)?;
        let prefix_bytes = field(12)?;
        let suffix_bytes = field(16)?;
        let record_count = field(20)?;
        let slot_count = field(24)?;
        let hash = hash_function(read_u32(&map, 28).ok_or_else(invalid)?)?;
        if !slot_count.is_power_of_two() {
            return Err(invalid());
        }
        let end = |base: usize, count: usize, width: usize| {
            count
                .checked_mul(width)
                .and_then(|n| base.checked_add(n))
                .ok_or_else(invalid)
        };
        let prefix_data = end(HEADER_BYTES, prefix_count, 8)?;
        let suffix_data = end(prefix_data, prefix_bytes, 1)?;
        let records = end(suffix_data, suffix_bytes, 1)?;
        let slots = end(records, record_count, RECORD_BYTES)?;
        if end(slots, slot_count, 4)? != map.len() {
            return Err(invalid());
        }
        Ok(Self {
            map,
            prefix_count,
            prefix_data,
            suffix_data,
            records,
            record_count,
            slots,
            slot_count,
            hash,
        })
    }

    fn get(&self, path: &Path) -> Option<(FileFingerprint, Option<[u8; 32]>)> {
        let parent = path.parent()?.as_os_str().as_encoded_bytes();
        let name = path.file_name()?.as_encoded_bytes();
        let mut slot = (self.hash)(path) as usize & (self.slot_count - 1);
        for _ in 0..self.slot_count {
            let id = read_u32(&self.map, self.slots + slot * 4)? as usize;
            if id == 0 {
                return None;
            }
            if id > self.record_count {
                return None;
            }
            let rec = self.records + (id - 1) * RECORD_BYTES;
            let prefix = read_u32(&self.map, rec)? as usize;
            let offset = read_u32(&self.map, rec + 4)? as usize;
            let length = read_u32(&self.map, rec + 8)? as usize;
            if prefix >= self.prefix_count {
                return None;
            }
            let p = HEADER_BYTES + prefix * 8;
            let p_offset = read_u32(&self.map, p)? as usize;
            let p_length = read_u32(&self.map, p + 4)? as usize;
            let p_start = self.prefix_data.checked_add(p_offset)?;
            let p_end = p_start.checked_add(p_length)?;
            let n_start = self.suffix_data.checked_add(offset)?;
            let n_end = n_start.checked_add(length)?;
            if p_end > self.suffix_data || n_end > self.records {
                return None;
            }
            if self.map.get(p_start..p_end)? == parent && self.map.get(n_start..n_end)? == name {
                let stamp = rec + 12;
                let volume = read_u64(&self.map, stamp)?;
                let file =
                    u128::from_le_bytes(self.map.get(stamp + 8..stamp + 24)?.try_into().ok()?);
                let length = read_u64(&self.map, stamp + 24)?;
                let modified = Some((
                    read_u64(&self.map, stamp + 32)? as i64,
                    read_u64(&self.map, stamp + 40)? as i64,
                ));
                let change = Some((
                    read_u64(&self.map, stamp + 48)? as i64,
                    read_u64(&self.map, stamp + 56)? as i64,
                ));
                let digest = match read_u32(&self.map, rec + 108)? {
                    0 => None,
                    1 => Some(self.map.get(rec + 76..rec + 108)?.try_into().ok()?),
                    _ => return None,
                };
                return Some((
                    FileFingerprint {
                        id: FileId { volume, file },
                        length,
                        modified,
                        change,
                    },
                    digest,
                ));
            }
            slot = (slot + 1) & (self.slot_count - 1);
        }
        None
    }
}

fn lookup(store: &ChunkIndex, scope: PlanScope, paths: &[PathBuf]) -> io::Result<f64> {
    let start = Instant::now();
    for path in paths {
        let item = store
            .plan_member(scope, black_box(path))?
            .ok_or_else(|| io::Error::other("missing SQLite member"))?;
        black_box((item.fingerprint, item.digest));
    }
    Ok(start.elapsed().as_nanos() as f64 / paths.len() as f64)
}

// Compare the previous planner-selected access path with the production query
// on the same database. All synthetic members have a digest, so both queries
// must return no singleton to promote.
fn compare_singleton_lookup(file: &Path, scope: PlanScope) -> io::Result<()> {
    use rusqlite::{Connection, OpenFlags, params};

    const PREVIOUS: &str = "SELECT path, stamp, digest FROM content_members \
        WHERE scope=?1 AND size=?2 AND digest IS NULL LIMIT 2";
    const CURRENT: &str =
        include_str!("../../persistence/sql/index/queries/plans/unhashed_plan_members_select.sql");
    let connection = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(io::Error::other)?;
    for (name, sql, iterations) in [("previous", PREVIOUS, 1), ("current", CURRENT, 10_000)] {
        let mut query = connection.prepare(sql).map_err(io::Error::other)?;
        let start = Instant::now();
        for _ in 0..iterations {
            let mut rows = query
                .query(params![scope.0.as_slice(), 9984])
                .map_err(io::Error::other)?;
            if rows.next().map_err(io::Error::other)?.is_some() {
                return Err(io::Error::other("unexpected unhashed member"));
            }
        }
        println!(
            "singleton_lookup={name} iterations={iterations} ns_per_lookup={:.1}",
            start.elapsed().as_nanos() as f64 / iterations as f64
        );
    }
    Ok(())
}

fn run(root: &Path, count: usize) -> io::Result<()> {
    if count == 0 {
        return Err(io::Error::other("row count must be positive"));
    }
    let file = root.join(format!("index-{count}.sqlite"));
    let mut config = IndexConfig::new(file.clone());
    config.max_entries = None;
    config.max_bytes = None;
    let scope = PlanScope([1; 32]);
    let store = ChunkIndex::open(&config, 1)?;
    let start = Instant::now();
    let mut state = store.write_plan(
        scope,
        None,
        &[0],
        true,
        &[],
        (0..count).map(|id| Ok(member(id))),
    )?;
    let insert_ms = start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    for _ in 0..10_000 {
        black_box(store.plan_fingerprint(scope)?);
    }
    let root_ns = start.elapsed().as_nanos() as f64 / 10_000.0;
    println!("rows={count} stored_root_read_ns={root_ns:.1}");
    let start = Instant::now();
    for _ in 0..10_000 {
        black_box(store.plan_snapshot_header(scope)?);
    }
    let header_ns = start.elapsed().as_nanos() as f64 / 10_000.0;
    println!("rows={count} stored_header_open_ns={header_ns:.1}");
    if std::env::var_os("VELIQO_BENCH_SINGLETON_COMPARE").is_some() {
        compare_singleton_lookup(&file, scope)?;
    }
    let queries: Vec<_> = (0..100_000usize)
        .map(|n| path(n.wrapping_mul(2_654_435_761) % count))
        .collect();
    let sqlite_ns = lookup(&store, scope, &queries)?;
    let start = Instant::now();
    let snapshot = store
        .plan_read_snapshot(scope, &queries[..1024])?
        .ok_or_else(|| io::Error::other("missing snapshot"))?;
    let snapshot_open_us = start.elapsed().as_nanos() as f64 / 1000.0;
    let start = Instant::now();
    for i in 0..100_000 {
        let item = snapshot
            .get(black_box(&queries[i % 1024]))
            .flatten()
            .ok_or_else(|| io::Error::other("missing snapshot member"))?;
        black_box((item.fingerprint, item.digest));
    }
    let snapshot_ns = start.elapsed().as_nanos() as f64 / 100_000.0;
    let start = Instant::now();
    let barrier = std::sync::Barrier::new(5);
    std::thread::scope(|threads| -> io::Result<()> {
        let mut readers = Vec::new();
        for _ in 0..4 {
            let snapshot = &snapshot;
            let queries = &queries;
            let barrier = &barrier;
            readers.push(threads.spawn(move || -> io::Result<()> {
                barrier.wait();
                for i in 0..100_000 {
                    let item = snapshot
                        .get(black_box(&queries[i % 1024]))
                        .flatten()
                        .ok_or_else(|| io::Error::other("missing concurrent member"))?;
                    black_box((item.fingerprint, item.digest));
                }
                Ok(())
            }));
        }
        barrier.wait();
        let mut changed = member(0);
        changed.fingerprint.change = Some((102, 1));
        state = store.write_plan(scope, Some(state.revision), &[0], false, &[], [Ok(changed)])?;
        for reader in readers {
            reader
                .join()
                .map_err(|_| io::Error::other("snapshot reader panicked"))??;
        }
        Ok(())
    })?;
    let concurrent_ms = start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "rows={count} snapshot_open_1024_us={snapshot_open_us:.1} snapshot_lookup_ns={snapshot_ns:.1} concurrent_4_readers_1_write_ms={concurrent_ms:.3}"
    );
    let packed = if count == 50_000 {
        let mut results = Vec::new();
        for hash_id in [0, 1] {
            let start = Instant::now();
            let shard = PackedShard::build(count, hash_id)?;
            let build_ms = start.elapsed().as_secs_f64() * 1000.0;
            let snapshot = root.join(format!("packed-{hash_id}.snapshot"));
            let start = Instant::now();
            shard.write_snapshot(&snapshot)?;
            let write_ms = start.elapsed().as_secs_f64() * 1000.0;
            let mapped = MappedShard::open_owned_fixture(&snapshot)?;
            for path in queries.iter().take(1000) {
                let expected = store
                    .plan_member(scope, path)?
                    .ok_or_else(|| io::Error::other("missing member"))?;
                let actual = shard
                    .get(path)
                    .ok_or_else(|| io::Error::other("missing packed member"))?;
                if expected.fingerprint != actual.fingerprint
                    || expected.digest != actual.digest
                    || mapped.get(path) != Some((expected.fingerprint, expected.digest))
                {
                    return Err(io::Error::other("packed lookup mismatch"));
                }
            }
            let start = Instant::now();
            for path in &queries {
                let record = shard
                    .get(black_box(path))
                    .ok_or_else(|| io::Error::other("missing packed member"))?;
                black_box((record.fingerprint, record.digest));
            }
            let packed_ns = start.elapsed().as_nanos() as f64 / queries.len() as f64;
            let start = Instant::now();
            for path in &queries {
                black_box(
                    mapped
                        .get(black_box(path))
                        .ok_or_else(|| io::Error::other("missing mapped member"))?,
                );
            }
            let mapped_ns = start.elapsed().as_nanos() as f64 / queries.len() as f64;
            results.push((
                hash_id,
                build_ms,
                shard.allocated_bytes(),
                packed_ns,
                write_ms,
                mapped.map.len(),
                mapped_ns,
            ));
            drop(mapped);
            fs::remove_file(snapshot)?;
        }
        Some(results)
    } else {
        None
    };
    let mut deltas = Vec::new();
    for n in [1, 100, 1000] {
        let updates: Vec<_> = (0..n.min(count))
            .map(|id| {
                let mut item = member(id);
                item.fingerprint.change = Some((101, n as i64));
                Ok(item)
            })
            .collect();
        let start = Instant::now();
        state = store.write_plan(scope, Some(state.revision), &[0], false, &[], updates)?;
        deltas.push((n.min(count), start.elapsed().as_secs_f64() * 1000.0));
    }
    drop(store);
    let bytes = fs::metadata(&file)?.len();
    config.mmap_bytes = 256 * 1024 * 1024;
    let store = ChunkIndex::open(&config, 1)?;
    let mmap_ns = lookup(&store, scope, &queries)?;
    println!(
        "rows={count} insert_ms={insert_ms:.3} sqlite_bytes={bytes} sqlite_lookup_ns={sqlite_ns:.1} mmap_lookup_ns={mmap_ns:.1} delta_ms={deltas:?} packed={packed:?}"
    );
    drop(store);
    fs::remove_file(file)?;
    Ok(())
}

fn main() -> io::Result<()> {
    let sizes = std::env::var("VELIQO_BENCH_SIZES")
        .unwrap_or_else(|_| "50000,100000,1000000,10000000".into());
    let sizes = sizes
        .split(',')
        .map(|s| s.parse::<usize>().map_err(io::Error::other))
        .collect::<io::Result<Vec<_>>>()?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "veliqo-plan-store-bench-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir(&root)?;
    let result = sizes.into_iter().try_for_each(|count| run(&root, count));
    let cleanup = fs::remove_dir_all(&root);
    result.and(cleanup)
}
