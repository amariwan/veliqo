//! Compare read-only persistent plans with the existing planner on the same files.
//! Run with VELIQO_BENCH_FILES=50000 cargo run --release -p veliqo --example bench_content_plan.
//! The dataset and databases are created in a new temporary directory. Set
//! VELIQO_BENCH_READ_ONLY_FIXTURE to benchmark an existing directory read only.
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use veliqo::{
    content_plan::{self, Options},
    core::portable,
    persistence::{ChunkIndex, IndexConfig, PlanScope, PlanState},
    system::NativeBackend,
};

fn elapsed(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn payload(seed: u64, length: usize) -> Vec<u8> {
    let mut state = seed | 1;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 0xff) as u8
        })
        .collect()
}

fn candidate_signature(index: &ChunkIndex, scope: PlanScope) -> io::Result<(u64, blake3::Hash)> {
    let mut hash = blake3::Hasher::new();
    let mut count = 0;
    index.visit_plan_candidates(scope, |size, digest, member| {
        let path = member.path.as_os_str().as_encoded_bytes();
        hash.update(&size.to_le_bytes());
        hash.update(&digest);
        hash.update(&(path.len() as u64).to_le_bytes());
        hash.update(path);
        count += 1;
        Ok(())
    })?;
    Ok((count, hash.finalize()))
}

fn check_equivalent(
    left: &ChunkIndex,
    left_scope: PlanScope,
    right: &ChunkIndex,
    right_scope: PlanScope,
) -> io::Result<u64> {
    let mut after: Option<PathBuf> = None;
    let mut members = 0;
    loop {
        let a = left.plan_members_page(left_scope, after.as_deref(), 4096, false)?;
        let b = right.plan_members_page(right_scope, after.as_deref(), 4096, false)?;
        if a.len() != b.len()
            || a.iter()
                .zip(&b)
                .any(|(x, y)| x.path != y.path || x.fingerprint != y.fingerprint)
        {
            return Err(io::Error::other("plan members differ"));
        }
        let Some(last) = a.last() else { break };
        members += a.len() as u64;
        after = Some(last.path.clone());
    }
    if candidate_signature(left, left_scope)? != candidate_signature(right, right_scope)? {
        return Err(io::Error::other("plan candidates differ"));
    }
    Ok(members)
}

fn independent_snapshot(
    root: &Path,
    data: &Path,
    options: &Options,
) -> io::Result<(ChunkIndex, PlanState)> {
    let mut config = IndexConfig::new(root.join("delta-base.sqlite"));
    config.max_entries = None;
    config.max_bytes = None;
    let index = ChunkIndex::open(&config, 1)?;
    let state = content_plan::refresh(&index, data, options)?.state;
    Ok((index, state))
}

fn run(root: &Path, files: usize) -> io::Result<()> {
    let scale = std::env::var_os("VELIQO_BENCH_SCALE").is_some();
    let sample_count = if scale { 1 } else { 15 };
    // Reused fixtures are strictly read-only. Only the newly created scratch
    // directory holds the database and is removed by this program.
    let reused = std::env::var_os("VELIQO_BENCH_READ_ONLY_FIXTURE");
    let data = if let Some(path) = &reused {
        if !scale {
            return Err(io::Error::other("fixture reuse requires scale mode"));
        }
        let data = fs::canonicalize(path)?;
        if !data.is_dir() {
            return Err(io::Error::other("fixture is not a directory"));
        }
        println!("fixture_reused=true");
        data
    } else {
        let data = root.join("data");
        fs::create_dir(&data)?;
        let data = fs::canonicalize(data)?;
        let per_dir = files.div_ceil(400).clamp(1, 1000);
        let mut bytes = 0u64;
        let start = Instant::now();
        for index in 0..files {
            let dir = data.join(format!("d{:04}", index / per_dir));
            if index % per_dir == 0 {
                fs::create_dir(&dir)?;
            }
            let length = if scale {
                64 + (index % 8) * 8
            } else {
                8192 + (index % 8) * 512
            };
            let content = payload((index / 8) as u64, length);
            fs::write(dir.join(format!("f{index:06}.bin")), &content)?;
            bytes += content.len() as u64;
        }
        println!(
            "files={files} bytes={bytes} fixture_ms={:.1}",
            elapsed(start)
        );
        data
    };
    let mut config = IndexConfig::new(root.join("plan.sqlite"));
    config.max_entries = None;
    config.max_bytes = None;
    let index = ChunkIndex::open(&config, 1)?;
    let options = Options {
        min_size: 1,
        excludes: vec![],
    };
    let start = Instant::now();
    let plan = content_plan::refresh(&index, &data, &options)?;
    let expected = if reused.is_some() && std::env::var_os("VELIQO_BENCH_FILES").is_none() {
        plan.state.members
    } else {
        files as u64
    };
    if plan.state.members != expected {
        return Err(io::Error::other("incorrect initial member count"));
    }
    println!(
        "initial_ms={:.3} kind={:?} members={} logical_index_bytes={}",
        elapsed(start),
        plan.kind,
        plan.state.members,
        plan.state.logical_bytes
    );
    let mut samples = Vec::new();
    for _ in 0..sample_count {
        let start = Instant::now();
        let warm = content_plan::refresh(&index, &data, &options)?;
        samples.push(elapsed(start));
        if warm.state.members != expected {
            return Err(io::Error::other("incorrect member count"));
        }
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "warm_refresh_median_ms={:.3} max_ms={:.3}",
        samples[sample_count / 2],
        samples[sample_count - 1]
    );
    let start = Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(content_plan::open_snapshot(&index, &data, &options)?);
    }
    println!(
        "snapshot_open_ns={:.1}",
        start.elapsed().as_nanos() as f64 / 1000.0
    );
    let (_, current) = content_plan::open_snapshot(&index, &data, &options)?;
    let start = Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(content_plan::apply_snapshot_delta(
            &index,
            &data,
            &options,
            current.revision,
            &[],
        )?);
    }
    println!(
        "empty_snapshot_delta_ns={:.1}",
        start.elapsed().as_nanos() as f64 / 1000.0
    );
    if !scale {
        let start = Instant::now();
        let scan = portable::scan(std::slice::from_ref(&data), &[], 1, &NativeBackend, &|| {
            false
        });
        let scan_ms = elapsed(start);
        let start = Instant::now();
        let baseline = portable::plan_bounded(
            &scan,
            &NativeBackend,
            &|| false,
            portable::available_workers(),
        );
        println!(
            "live_baseline_scan_ms={scan_ms:.3} plan_ms={:.3} groups={} errors={}",
            elapsed(start),
            baseline.groups.len(),
            baseline.hash_errors
        );
    }
    let start = Instant::now();
    let mut candidates = 0u64;
    index.visit_plan_candidates(plan.scope, |_, _, _| {
        candidates += 1;
        Ok(())
    })?;
    println!(
        "candidate_listing_ms={:.3} paths={candidates}",
        elapsed(start)
    );
    // Both incremental approaches start from the same observation and see
    // the same single-file change. Keep the extra baseline out of scale runs.
    let delta_base = if !scale && files > 0 && reused.is_none() {
        Some(independent_snapshot(root, &data, &options)?)
    } else {
        None
    };
    let mut refresh_ms = None;
    let mut delta_ms = None;
    if files > 0 && reused.is_none() {
        let changed = data.join("d0000").join("f000000.bin");
        // A unique size exercises deferred hashing for the changed singleton.
        let length = if scale { 8192 } else { 2 * 1024 * 1024 + 19 };
        fs::write(&changed, payload(12345, length))?;
        let start = Instant::now();
        let delta = content_plan::refresh(&index, &data, &options)?;
        let measured = elapsed(start);
        refresh_ms = Some(measured);
        println!(
            "changed_refresh_ms={:.3} kind={:?} changed_paths={}",
            measured, delta.kind, delta.changed_paths
        );
        let (delta_index, revision) = if let Some((base, state)) = &delta_base {
            (base, state.revision)
        } else {
            // Scale runs avoid the second baseline index.
            fs::write(&changed, payload(45678, length))?;
            (&index, delta.state.revision)
        };
        let start = Instant::now();
        let (_, updated) = content_plan::apply_snapshot_delta(
            delta_index,
            &data,
            &options,
            revision,
            std::slice::from_ref(&changed),
        )?;
        let measured = elapsed(start);
        delta_ms = Some(measured);
        println!(
            "snapshot_delta_ms={:.3} revision={}",
            measured, updated.revision
        );
        if !scale {
            let member = delta_index
                .plan_member(plan.scope, &changed)?
                .ok_or_else(|| io::Error::other("changed member missing"))?;
            if member.digest.is_some() {
                return Err(io::Error::other("unique size unexpectedly hashed"));
            }
            println!("changed_singleton_digest_deferred=true bytes={length}");
        }
    }
    if expected > 0 && reused.is_some() {
        let path = index
            .plan_members_page(plan.scope, None, 1, false)?
            .into_iter()
            .next()
            .ok_or_else(|| io::Error::other("missing fixture member"))?
            .path;
        let start = Instant::now();
        let (_, updated) = content_plan::apply_snapshot_delta(
            &index,
            &data,
            &options,
            plan.state.revision,
            &[path],
        )?;
        println!(
            "snapshot_revalidation_ms={:.3} revision={}",
            elapsed(start),
            updated.revision
        );
    }
    if !scale {
        let mut rebuild_config = IndexConfig::new(root.join("rebuild.sqlite"));
        rebuild_config.max_entries = None;
        rebuild_config.max_bytes = None;
        let rebuild = ChunkIndex::open(&rebuild_config, 1)?;
        // Match the incremental measurements, which also exclude index opening.
        let start = Instant::now();
        let rebuilt = content_plan::refresh(&rebuild, &data, &options)?;
        let full_ms = elapsed(start);
        println!(
            "full_reconciliation_ms={:.3} kind={:?}",
            full_ms, rebuilt.kind
        );
        let members = check_equivalent(&index, plan.scope, &rebuild, rebuilt.scope)?;
        if let Some((delta_index, _)) = &delta_base {
            check_equivalent(delta_index, plan.scope, &rebuild, rebuilt.scope)?;
        }
        println!("equivalent_plans_verified=true members={members}");
        if let (Some(refresh_ms), Some(delta_ms)) = (refresh_ms, delta_ms) {
            println!(
                "synthetic_full_over_refresh={:.3} synthetic_full_over_snapshot_delta={:.3}",
                full_ms / refresh_ms.max(f64::EPSILON),
                full_ms / delta_ms.max(f64::EPSILON)
            );
        }
    }
    drop(index);
    println!(
        "sqlite_bytes_after_close={}",
        fs::metadata(&config.path)?.len()
    );
    Ok(())
}

fn main() -> io::Result<()> {
    let files = std::env::var("VELIQO_BENCH_FILES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(50_000);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "veliqo-content-bench-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir(&root)?;
    let result = run(&root, files);
    let cleanup = fs::remove_dir_all(&root);
    result.and(cleanup)
}
