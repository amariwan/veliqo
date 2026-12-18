//! Compare the former global Rayon pool with the resource-aware APFS pool.
#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    use std::collections::{BTreeSet, HashSet};
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    use veliqo_apfs::{dedupe, scan};

    let root = (0..1000)
        .find_map(|n| {
            let path = std::env::temp_dir().join(format!(
                "veliqo-scheduling-bench-{}-{n}",
                std::process::id()
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => Some(Ok(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(e) => Some(Err(e)),
            }
        })
        .unwrap_or_else(|| Err(std::io::Error::other("cannot create benchmark directory")))?;
    let run = || -> std::io::Result<()> {
        for group in 0..16u64 {
            let mut state = group + 1;
            let mut data = vec![0u8; 512 * 1024 + group as usize * 4096];
            for chunk in data.as_chunks_mut::<8>().0 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                chunk.copy_from_slice(&state.to_le_bytes());
            }
            for copy in 0..4 {
                std::fs::write(root.join(format!("{group}-{copy}")), &data)?;
            }
        }
        let scan = scan::scan(
            std::slice::from_ref(&root),
            &scan::Options {
                exclude: &[],
                open_for_writing: &HashSet::new(),
                min_size: 1,
                dry_run: true,
            },
            &scan::ScanStats::default(),
        );
        if scan.files.len() != 64 {
            return Err(std::io::Error::other("unexpected scan size"));
        }
        let snapshot = veliqo_system::resources::sample(&root);
        let workers = veliqo_core::portable::adaptive_workers(None, &snapshot, usize::MAX);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .map_err(std::io::Error::other)?;
        println!(
            "global_threads={} adaptive_threads={workers} load={:?} thermal={:?}",
            rayon::current_num_threads(),
            snapshot.load_average,
            snapshot.thermal_level
        );
        let mut expected = None;
        for round in 0..6 {
            for adaptive in if round % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let hashed = dedupe::Hashed::default();
                let plan = || dedupe::content_groups_indexed(&scan, 1, &hashed, None);
                let start = Instant::now();
                let groups = if adaptive { pool.install(plan) } else { plan() };
                let elapsed = start.elapsed();
                let normalized: BTreeSet<Vec<usize>> = groups
                    .into_iter()
                    .map(|families| {
                        let mut files: Vec<_> = families.into_iter().flatten().collect();
                        files.sort_unstable();
                        files
                    })
                    .collect();
                if normalized.len() != 16
                    || hashed.errors.load(Ordering::Relaxed) != 0
                    || expected.as_ref().is_some_and(|e| *e != normalized)
                {
                    return Err(std::io::Error::other("planning results differ"));
                }
                expected = Some(normalized);
                println!(
                    "round={} adaptive={adaptive} ms={:.3}",
                    round + 1,
                    elapsed.as_secs_f64() * 1000.0
                );
            }
        }
        Ok(())
    };
    let result = run();
    let cleanup = std::fs::remove_dir_all(&root);
    result.and(cleanup)
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This benchmark requires macOS and APFS.");
}
