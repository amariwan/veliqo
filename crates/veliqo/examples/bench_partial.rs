//! Compare whole-file and native partial deduplication on disposable fixtures.
//! See docs/native-partial-deduplication.md for measurement boundaries.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod bench {
    use std::{
        fs::{self, File},
        io::{self, Read, Seek, SeekFrom, Write},
        os::unix::{
            ffi::OsStrExt,
            fs::{FileExt, MetadataExt},
        },
        path::{Path, PathBuf},
        process::Command,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use veliqo::{
        CancellationToken, OptimizeConfig, Optimizer,
        core::chunking::{Chunk, Chunker, Params},
        domain::{
            filesystem::{FilesystemBackend, StorageExtent, Support},
            fingerprint::{ChunkCache, ChunkFingerprint, FileFingerprint},
        },
        persistence::index::{ChunkIndex, IndexConfig},
        system::NativeBackend,
    };

    const BUFFER: usize = 64 * 1024;
    const MIB: u64 = 1024 * 1024;
    const CASES: [&str; 6] = [
        "documents",
        "source",
        "backup",
        "binary",
        "model",
        "disk-image",
    ];

    fn random(state: &mut u64) -> u8 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state as u8
    }

    fn generate(path: &Path, case: &str, length: u64) -> io::Result<()> {
        let mut file = File::create(path)?;
        let mut state = 0x7ab9_5e31_4a02_9d13;
        let mut remaining = length;
        let mut record = 0u64;
        let mut buffer = vec![0; BUFFER];
        while remaining > 0 {
            let count = remaining.min(BUFFER as u64) as usize;
            if matches!(case, "documents" | "source") {
                let mut text = String::new();
                while text.len() < count {
                    if case == "documents" {
                        text.push_str(&format!(
                            "Section {record}: storage review {:08x}. The report records changes and decisions.\n",
                            state as u32
                        ));
                    } else {
                        text.push_str(&format!(
                            "pub fn item_{record}() -> u32 {{ {} }} // snapshot {:08x}\n",
                            record % 997,
                            state as u32
                        ));
                    }
                    random(&mut state);
                    record += 1;
                }
                file.write_all(&text.as_bytes()[..count])?;
            } else {
                for byte in &mut buffer[..count] {
                    *byte = random(&mut state);
                }
                file.write_all(&buffer[..count])?;
            }
            remaining -= count as u64;
        }
        file.sync_all()
    }

    fn copy_bytes(input: &mut File, output: &mut File, mut length: u64) -> io::Result<()> {
        let mut buffer = [0; BUFFER];
        while length > 0 {
            let count = length.min(BUFFER as u64) as usize;
            input.read_exact(&mut buffer[..count])?;
            output.write_all(&buffer[..count])?;
            length -= count as u64;
        }
        Ok(())
    }

    // Copy with read/write so fixture creation cannot silently reflink.
    fn variant(
        source: &Path,
        target: &Path,
        at: u64,
        remove: u64,
        insert: usize,
    ) -> io::Result<()> {
        let mut input = File::open(source)?;
        let length = input.metadata()?.len();
        let mut output = File::create(target)?;
        copy_bytes(&mut input, &mut output, at)?;
        input.seek(SeekFrom::Current(remove as i64))?;
        let mut state = 0x5ca1_ab1e_423f_9871;
        let text = target
            .extension()
            .is_some_and(|ext| ext == "txt" || ext == "rs");
        let bytes: Vec<u8> = (0..insert)
            .map(|_| {
                let value = random(&mut state);
                if text { b'a' + value % 26 } else { value }
            })
            .collect();
        output.write_all(&bytes)?;
        copy_bytes(&mut input, &mut output, length - at - remove)?;
        output.sync_all()
    }

    fn fixtures(root: &Path, case: &str, size: u64) -> io::Result<Vec<PathBuf>> {
        fs::create_dir(root)?;
        let extension = match case {
            "source" => "rs",
            "documents" => "txt",
            _ => "bin",
        };
        let source = root.join(format!("snapshot-v1.{extension}"));
        let length = if case == "disk-image" { size * 8 } else { size };
        generate(&source, case, length)?;
        let at = (length / 3 / 4096) * 4096;
        let second = root.join(format!("snapshot-v2.{extension}"));
        let (remove, insert) = match case {
            "binary" => (0, 4096),
            "disk-image" => (4096, 4096),
            _ => (4096, 4096),
        };
        variant(&source, &second, at, remove, insert)?;
        let mut paths = vec![source.clone(), second];
        if case == "backup" || case == "documents" || case == "binary" {
            let third = root.join(format!("snapshot-v3.{extension}"));
            if case == "binary" {
                // A nonaligned deletion cannot be shared at shifted offsets.
                variant(&source, &third, at, 37, 0)?;
            } else if case == "backup" {
                variant(&source, &third, 0, 0, 0)?;
            } else {
                variant(&source, &third, (at / 2 / 4096) * 4096, 4096, 4096)?;
            }
            paths.push(third);
            if case == "backup" {
                let fourth = root.join(format!("snapshot-v4.{extension}"));
                variant(&source, &fourth, (at / 2 / 4096) * 4096, 4096, 4096)?;
                paths.push(fourth);
            }
        }
        let old = SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
        for path in &paths {
            File::options()
                .write(true)
                .open(path)?
                .set_times(fs::FileTimes::new().set_modified(old))?;
        }
        Ok(paths)
    }

    fn hash_file(path: &Path) -> io::Result<[u8; 32]> {
        let mut file = File::open(path)?;
        let mut hash = blake3::Hasher::new();
        let mut buffer = [0; BUFFER];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        Ok(*hash.finalize().as_bytes())
    }

    // Exhaustively compare aligned blocks in the fresh fixture. Hashes only
    // select candidates; a byte comparison resolves collisions. Count only
    // unshared, allocated target blocks with a matching block in an earlier
    // file. This is a potential bound, not a prediction of kernel acceptance.
    fn aligned_reference(paths: &[PathBuf]) -> io::Result<Option<u64>> {
        const MAX_BLOCKS: u64 = 1_048_576;
        let Some(path) = paths.first() else {
            return Ok(None);
        };
        let Some(alignment) = NativeBackend.dedupe_range_alignment(path)? else {
            return Ok(None);
        };
        if !(1..=65536).contains(&alignment) {
            return Ok(None);
        }
        let files = paths
            .iter()
            .map(File::open)
            .collect::<io::Result<Vec<_>>>()?;
        let mut layouts: Vec<Vec<StorageExtent>> = Vec::with_capacity(files.len());
        let mut blocks = 0u64;
        for file in &files {
            let Some(layout) = NativeBackend.storage_extents(file)? else {
                return Ok(None);
            };
            let length = file.metadata()?.len();
            blocks = blocks.saturating_add(length / alignment);
            if blocks > MAX_BLOCKS || layout.len() > MAX_BLOCKS as usize {
                return Ok(None);
            }
            let mut end = 0;
            for extent in &layout {
                if extent.offset < end {
                    return Ok(None);
                }
                let Some(next) = extent.offset.checked_add(extent.length) else {
                    return Ok(None);
                };
                end = next;
            }
            layouts.push(layout);
        }
        reference_for_layouts(&files, &layouts, alignment).map(Some)
    }

    fn reference_for_layouts(
        files: &[File],
        layouts: &[Vec<StorageExtent>],
        alignment: u64,
    ) -> io::Result<u64> {
        use std::collections::HashMap;
        let mut first = HashMap::<[u8; 32], (usize, u64)>::new();
        let mut collisions = HashMap::<[u8; 32], Vec<(usize, u64)>>::new();
        let mut block = vec![0; alignment as usize];
        let mut candidate = vec![0; alignment as usize];
        let mut potential = 0u64;
        for (file_index, file) in files.iter().enumerate() {
            let length = file.metadata()?.len();
            let mut extent_index = 0;
            for offset in (0..length / alignment).map(|i| i * alignment) {
                while extent_index < layouts[file_index].len()
                    && layouts[file_index][extent_index].offset
                        + layouts[file_index][extent_index].length
                        <= offset
                {
                    extent_index += 1;
                }
                let Some(extent) = layouts[file_index].get(extent_index) else {
                    break;
                };
                if extent.offset > offset || extent.offset + extent.length < offset + alignment {
                    continue;
                }
                file.read_exact_at(&mut block, offset)?;
                let digest = *blake3::hash(&block).as_bytes();
                let location = (file_index, offset);
                let Some(&initial) = first.get(&digest) else {
                    first.insert(digest, location);
                    continue;
                };
                let mut matched = None;
                for &(source, source_offset) in
                    std::iter::once(&initial).chain(collisions.get(&digest).into_iter().flatten())
                {
                    files[source].read_exact_at(&mut candidate, source_offset)?;
                    if candidate == block {
                        matched = Some(source);
                        break;
                    }
                }
                match matched {
                    Some(source) if source != file_index && !extent.shared => {
                        potential = potential.saturating_add(alignment);
                    }
                    Some(_) => {}
                    None => collisions.entry(digest).or_default().push(location),
                }
            }
        }
        Ok(potential)
    }

    #[cfg(test)]
    #[path = "bench_partial_tests.rs"]
    mod tests;

    fn chunk_index(paths: &[PathBuf], db: &Path) -> io::Result<()> {
        let params = Params::default();
        let index = ChunkIndex::open(&IndexConfig::new(db.to_path_buf()), params.fingerprint())?;
        let start = Instant::now();
        let mut total = 0u64;
        let mut records = 0usize;
        let mut keys = Vec::new();
        for path in paths {
            let stamp = NativeBackend.stamp_path(path)?;
            let key = FileFingerprint::from_stamp(&stamp)
                .ok_or_else(|| io::Error::other("no stable cache identity"))?;
            let mut file = NativeBackend.open_read(path)?;
            let mut chunker = Chunker::new(params);
            let mut buffer = [0; BUFFER];
            let mut pending = Vec::with_capacity(BUFFER + params.max_size as usize);
            let mut chunks = Vec::new();
            let mut base = 0u64;
            loop {
                let count = file.read(&mut buffer)?;
                pending.extend_from_slice(&buffer[..count]);
                let mut end = base;
                let mut emit = |chunk: Chunk| {
                    let offset = (chunk.offset - base) as usize;
                    let stop = offset + chunk.length as usize;
                    chunks.push(ChunkFingerprint {
                        offset: chunk.offset,
                        length: chunk.length,
                        hash: *blake3::hash(&pending[offset..stop]).as_bytes(),
                    });
                    end = chunk.end();
                };
                if count == 0 {
                    chunker.finish(&mut emit);
                } else {
                    chunker.push(&buffer[..count], &mut emit);
                }
                pending.drain(..(end - base) as usize);
                base = end;
                if count == 0 {
                    break;
                }
                if chunks.len() > veliqo::persistence::index::MAX_CHUNKS_PER_FILE {
                    return Err(io::Error::other("benchmark index limit exceeded"));
                }
            }
            if NativeBackend.stamp_file(&file)? != stamp || NativeBackend.stamp_path(path)? != stamp
            {
                return Err(io::Error::other("fixture changed during chunking"));
            }
            total += stamp.length;
            records += chunks.len();
            index.store_chunks(&key, &chunks)?;
            keys.push(key);
        }
        index.checkpoint()?;
        let cold = start.elapsed();
        let start = Instant::now();
        for key in &keys {
            if index
                .load_chunks_bounded(key, veliqo::persistence::index::MAX_CHUNKS_PER_FILE)?
                .is_none()
            {
                return Err(io::Error::other("missing cached chunks"));
            }
        }
        let warm = start.elapsed();
        let stats = index.stats()?;
        println!(
            "{}",
            serde_json::json!({
                "phase": "chunk-index", "bytes": total, "chunks": records,
                "cold_ms": cold.as_secs_f64()*1000.0,
                "mib_per_second": total as f64 / MIB as f64 / cold.as_secs_f64(),
                "warm_read_ms": warm.as_secs_f64()*1000.0,
                "index_database_bytes": stats.database_bytes,
                "index_bytes_per_chunk": stats.database_bytes as f64 / records.max(1) as f64
            })
        );
        Ok(())
    }

    fn layout(paths: &[PathBuf]) -> io::Result<(u64, Option<u64>, Option<u64>)> {
        let mut allocated = 0u64;
        let mut shared = Some(0u64);
        let mut extents = Some(0u64);
        for path in paths {
            let file = NativeBackend.open_read(path)?;
            allocated += file.metadata()?.blocks() * 512;
            let map = NativeBackend.storage_extents(&file)?;
            match map {
                Some(map) => {
                    if let Some(total) = &mut extents {
                        *total += map.len() as u64;
                    }
                    if let Some(total) = &mut shared {
                        *total += map
                            .iter()
                            .filter(|e| e.shared)
                            .map(|e| e.length)
                            .sum::<u64>();
                    }
                }
                None => {
                    shared = None;
                    extents = None;
                }
            }
        }
        Ok((allocated, shared, extents))
    }

    // Measure the union of mapped data blocks in this isolated filesystem.
    // FIEMAP addresses are compared only within this one filesystem. Metadata
    // and references held by snapshots are not included in this measurement.
    #[cfg(target_os = "linux")]
    fn mapped_data_bytes(paths: &[PathBuf]) -> io::Result<Option<u64>> {
        use std::os::fd::AsRawFd;
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Extent {
            logical: u64,
            physical: u64,
            length: u64,
            reserved64: [u64; 2],
            flags: u32,
            reserved: [u32; 3],
        }
        #[repr(C)]
        struct Page {
            start: u64,
            length: u64,
            flags: u32,
            mapped: u32,
            count: u32,
            reserved: u32,
            extents: [Extent; 128],
        }
        let mut intervals = Vec::new();
        for path in paths {
            let file = File::open(path)?;
            file.sync_all()?;
            let length = file.metadata()?.len();
            let mut cursor = 0u64;
            while cursor < length {
                let mut page = Page {
                    start: cursor,
                    length: length - cursor,
                    flags: 0,
                    mapped: 0,
                    count: 128,
                    reserved: 0,
                    extents: [Extent::default(); 128],
                };
                // FS_IOC_FIEMAP fills the initialized repr(C) page.
                if unsafe {
                    libc::ioctl(file.as_raw_fd(), 0xc020_660bu64 as libc::c_ulong, &mut page)
                } < 0
                {
                    return Ok(None);
                }
                if page.mapped > page.count {
                    return Ok(None);
                }
                if page.mapped == 0 {
                    break;
                }
                let mut last = false;
                for extent in &page.extents[..page.mapped as usize] {
                    // Reject encoded, inline, delayed, unwritten and unknown mappings.
                    if extent.flags & !(0x1 | 0x1000 | 0x2000) != 0
                        || extent.physical == 0
                        || extent.length == 0
                    {
                        return Ok(None);
                    }
                    let Some(end) = extent.physical.checked_add(extent.length) else {
                        return Ok(None);
                    };
                    let Some(logical_end) = extent.logical.checked_add(extent.length) else {
                        return Ok(None);
                    };
                    if logical_end <= cursor || intervals.len() >= 524_288 {
                        return Ok(None);
                    }
                    intervals.push((extent.physical, end));
                    cursor = logical_end;
                    last = extent.flags & 1 != 0;
                }
                if last {
                    break;
                }
            }
        }
        intervals.sort_unstable();
        let mut total = 0u64;
        let mut end = 0u64;
        for (start, stop) in intervals {
            if stop > end {
                total = total.saturating_add(stop - start.max(end));
                end = stop;
            }
        }
        Ok(Some(total))
    }

    #[cfg(not(target_os = "linux"))]
    fn mapped_data_bytes(_: &[PathBuf]) -> io::Result<Option<u64>> {
        Ok(None)
    }

    fn latency(paths: &[PathBuf]) -> io::Result<(u128, u128)> {
        let mut samples = Vec::with_capacity(256);
        let mut files: Vec<_> = paths.iter().map(File::open).collect::<io::Result<_>>()?;
        let mut state = 0x6f32_72e1_514b_209d;
        let mut buffer = [0; 4096];
        for i in 0..256 {
            let file = &mut files[i % paths.len()];
            let len = file.metadata()?.len();
            let mut value = 0u64;
            for _ in 0..8 {
                value = (value << 8) | u64::from(random(&mut state));
            }
            let offset = (value % (len / 4096).max(1)) * 4096;
            let start = Instant::now();
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut buffer)?;
            samples.push(start.elapsed().as_nanos());
        }
        samples.sort_unstable();
        Ok((samples[127], samples[243]))
    }

    // Only sync an explicitly designated isolated test filesystem.
    fn sync_volume(root: &Path) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        if std::env::var_os("VELIQO_BENCH_ISOLATED").as_deref() == Some("1".as_ref()) {
            use std::os::fd::AsRawFd;
            let file = File::open(root)?;
            // syncfs operates on the filesystem of this open directory.
            if unsafe { libc::syncfs(file.as_raw_fd()) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = root;
        Ok(())
    }

    fn free(root: &Path) -> io::Result<Option<u64>> {
        if std::env::var_os("VELIQO_BENCH_ISOLATED").as_deref() != Some("1".as_ref()) {
            return Ok(None);
        }
        let path = std::ffi::CString::new(root.as_os_str().as_bytes())
            .map_err(|_| io::Error::other("invalid benchmark path"))?;
        // statvfs initializes the provided structure on success.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
            return Err(io::Error::last_os_error());
        }
        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        let available = stat.f_bavail.saturating_mul(stat.f_frsize);
        #[cfg(target_os = "macos")]
        let available = u64::from(stat.f_bavail).saturating_mul(stat.f_frsize);
        #[cfg(all(target_os = "linux", target_pointer_width = "32"))]
        let available = u64::from(stat.f_bavail).saturating_mul(u64::from(stat.f_frsize));
        Ok(Some(available))
    }

    fn worker(root: &Path, scratch: &Path) -> io::Result<()> {
        let size = std::env::var("VELIQO_BENCH_MIB")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(16)
            .clamp(1, 256)
            * MIB;
        let selected = std::env::var("VELIQO_BENCH_CASE").ok();
        if selected
            .as_ref()
            .is_some_and(|case| !CASES.contains(&case.as_str()))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown benchmark case",
            ));
        }
        for case in CASES
            .into_iter()
            .filter(|case| selected.as_deref().is_none_or(|s| s == *case))
        {
            for partial in [false, true] {
                let data = root.join(format!(
                    "{case}-{}",
                    if partial { "partial" } else { "whole" }
                ));
                let paths = fixtures(&data, case, size)?;
                let expected: Vec<_> = paths
                    .iter()
                    .map(|p| hash_file(p))
                    .collect::<io::Result<_>>()?;
                let (read_p50, read_p95) = latency(&paths)?;
                sync_volume(root)?;
                let before = layout(&paths)?;
                let mapped_before = mapped_data_bytes(&paths)?;
                let free_before = free(root)?;
                let reference = aligned_reference(&paths)?;
                if partial && std::env::var_os("VELIQO_BENCH_DIAGNOSTICS").is_some() {
                    use veliqo::core::{partial, portable};
                    let scan = portable::scan(
                        std::slice::from_ref(&data),
                        &[],
                        1,
                        &NativeBackend,
                        &|| false,
                    );
                    let whole = portable::plan(&scan, &NativeBackend, &|| false);
                    let plan = partial::plan_with_options(
                        &scan,
                        &whole,
                        &NativeBackend,
                        &partial::Options {
                            now: Some(SystemTime::now()),
                            ..Default::default()
                        },
                        &|| false,
                    );
                    eprintln!(
                        "case={case} whole={:?} targets={:?} planned={} skipped={} capped={} errors={}",
                        whole.groups,
                        plan.targets
                            .iter()
                            .map(|t| (
                                t.source,
                                t.target,
                                t.ranges.len(),
                                t.ranges.iter().map(|r| r.length).sum::<u64>()
                            ))
                            .collect::<Vec<_>>(),
                        plan.planned_bytes,
                        plan.skipped_unprofitable,
                        plan.capped,
                        plan.read_errors
                    );
                }
                let supported = if partial {
                    NativeBackend.dedupe_range_alignment(&paths[0])?.is_some()
                } else {
                    NativeBackend.capabilities(&paths[0])?.deduplication != Support::Unsupported
                };
                let mut shared = 0;
                let mut whole = 0;
                let mut planned = 0;
                let start = Instant::now();
                if supported {
                    let config = OptimizeConfig {
                        paths: vec![data.clone()],
                        compress: false,
                        dedupe: true,
                        partial_dedupe: partial,
                        min_size: 1,
                        use_cache: false,
                        ..Default::default()
                    };
                    let report = Optimizer::new().optimize(&config, &CancellationToken::new())?;
                    if report.interrupted {
                        return Err(io::Error::other("benchmark interrupted"));
                    }
                    shared = report.actions.range_shared_bytes;
                    whole = report.actions.cloned_bytes;
                    planned = report.actions.range_planned_bytes;
                }
                let elapsed = start.elapsed();
                for (path, expected) in paths.iter().zip(expected) {
                    if hash_file(path)? != expected {
                        return Err(io::Error::other("content changed"));
                    }
                }
                sync_volume(root)?;
                let after = layout(&paths)?;
                let mapped_after = mapped_data_bytes(&paths)?;
                let mapped_savings = mapped_before
                    .zip(mapped_after)
                    .map(|(a, b)| a as i64 - b as i64);
                let reference_fraction = reference
                    .filter(|&bytes| bytes != 0)
                    .zip(mapped_savings)
                    .map(|(bytes, saved)| saved as f64 / bytes as f64);
                let free_after = free(root)?;
                let (after_p50, after_p95) = latency(&paths)?;
                let delta = free_before
                    .zip(free_after)
                    .map(|(a, b)| b as i64 - a as i64);
                println!(
                    "{}",
                    serde_json::json!({
                        "case": case, "mode": if partial { "partial" } else { "whole" },
                        "native_supported": supported, "wall_ms": elapsed.as_secs_f64()*1000.0,
                        "kernel_range_shared_logical_bytes": shared, "whole_shared_logical_bytes": whole,
                        "range_planned_bytes": planned,
                        "allocated_blocks_bytes_before": before.0, "allocated_blocks_bytes_after": after.0,
                        "mapped_shared_logical_bytes_before": before.1, "mapped_shared_logical_bytes_after": after.1,
                        "mapped_extent_count_before": before.2, "mapped_extent_count_after": after.2,
                    "unique_mapped_data_bytes_before": mapped_before,
                    "unique_mapped_data_bytes_after": mapped_after,
                        "mapped_data_savings_bytes": mapped_savings,
                        "aligned_cross_file_reference_bytes": reference,
                        "mapped_reference_fraction": reference_fraction,
                        "isolated_volume_free_delta_bytes": delta,
                        "warm_read_p50_ns_before": read_p50, "warm_read_p95_ns_before": read_p95,
                        "warm_read_p50_ns_after": after_p50, "warm_read_p95_ns_after": after_p95,
                        "contents_verified": true
                    })
                );
                if partial {
                    chunk_index(&paths, &scratch.join(format!("{case}.sqlite")))?;
                }
                fs::remove_dir_all(&data)?;
                sync_volume(root)?;
            }
        }
        Ok(())
    }

    pub fn run() -> io::Result<()> {
        let args: Vec<_> = std::env::args_os().collect();
        if args.get(1).is_some_and(|s| s == "--worker") {
            let root = args
                .get(2)
                .ok_or_else(|| io::Error::other("missing root"))?;
            let scratch = args
                .get(3)
                .ok_or_else(|| io::Error::other("missing scratch"))?;
            return worker(Path::new(root), Path::new(scratch));
        }
        let base = std::env::var_os("VELIQO_BENCH_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let name = format!("veliqo-bench-{}-{stamp}", std::process::id());
        let root = base.join(&name);
        let scratch = std::env::temp_dir().join(&name);
        fs::create_dir(&root)?;
        if let Err(error) = fs::create_dir(&scratch) {
            fs::remove_dir(&root)?;
            return Err(error);
        }
        let result = (|| {
            let home = scratch.join("home");
            fs::create_dir(&home)?;
            let status = Command::new(std::env::current_exe()?)
                .arg("--worker")
                .arg(&root)
                .arg(&scratch)
                .env("HOME", &home)
                .env("XDG_CACHE_HOME", home.join("cache"))
                .env("XDG_STATE_HOME", home.join("state"))
                .status()?;
            if status.success() {
                Ok(())
            } else {
                Err(io::Error::other("benchmark worker failed"))
            }
        })();
        let cleanup_root = fs::remove_dir_all(&root);
        let cleanup_scratch = fs::remove_dir_all(&scratch);
        result.and(cleanup_root).and(cleanup_scratch)
    }
}

fn main() -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return bench::run();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        eprintln!("This benchmark requires Linux or macOS.");
        Ok(())
    }
}
