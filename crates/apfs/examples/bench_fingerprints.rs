//! Compare full APFS planning with a warm persistent fingerprint index.
#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    use std::collections::HashSet;
    use std::sync::atomic::Ordering;
    use std::time::Instant;
    use veliqo_apfs::{dedupe, scan};
    use veliqo_persistence::FingerprintIndex;

    let root = (0..1000)
        .find_map(|n| {
            let path =
                std::env::temp_dir().join(format!("veliqo-index-bench-{}-{n}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => Some(Ok(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(error)),
            }
        })
        .unwrap_or_else(|| Err(std::io::Error::other("cannot create benchmark directory")))?;
    let run = || -> std::io::Result<()> {
        let data_dir = root.join("data");
        std::fs::create_dir(&data_dir)?;
        let index_path = root.join("fingerprints");
        let mut bytes = vec![0u8; 4 * 1024 * 1024];
        for pair in 0..8u64 {
            let mut state = pair + 1;
            for chunk in bytes.as_chunks_mut::<8>().0 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                chunk.copy_from_slice(&state.to_le_bytes());
            }
            for copy in 0..2 {
                std::fs::write(data_dir.join(format!("{pair}-{copy}")), &bytes)?;
            }
        }
        let stats = scan::ScanStats::default();
        let scan = scan::scan(
            &[data_dir],
            &scan::Options {
                exclude: &[],
                open_for_writing: &HashSet::new(),
                min_size: 1,
                dry_run: true,
            },
            &stats,
        );
        if scan.files.len() != 16 {
            return Err(std::io::Error::other(format!(
                "expected 16 files, found {}",
                scan.files.len()
            )));
        }
        let normalize = |groups: Vec<dedupe::ContentGroup>| {
            let mut groups: Vec<Vec<usize>> = groups
                .into_iter()
                .map(|families| {
                    let mut files: Vec<_> = families.into_iter().flatten().collect();
                    files.sort_unstable();
                    files
                })
                .collect();
            groups.sort_unstable();
            groups
        };
        let index = FingerprintIndex::load(Some(index_path.clone()))?;
        let expected = normalize(dedupe::content_groups_indexed(
            &scan,
            1,
            &dedupe::Hashed::default(),
            Some(&index),
        ));
        if expected.len() != 8 {
            return Err(std::io::Error::other("unexpected seed groups"));
        }
        index.save()?;
        for round in 0..4 {
            for indexed in if round % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let start = Instant::now();
                let index = if indexed {
                    Some(FingerprintIndex::load(Some(index_path.clone()))?)
                } else {
                    None
                };
                let hashed = dedupe::Hashed::default();
                let groups = normalize(dedupe::content_groups_indexed(
                    &scan,
                    1,
                    &hashed,
                    index.as_ref(),
                ));
                let elapsed = start.elapsed();
                if groups != expected || hashed.errors.load(Ordering::Relaxed) != 0 {
                    return Err(std::io::Error::other("planning results differ"));
                }
                println!(
                    "round={} indexed={indexed} ms={:.3} hits={} read_bytes={}",
                    round + 1,
                    elapsed.as_secs_f64() * 1000.0,
                    hashed.fingerprint_hits.load(Ordering::Relaxed),
                    hashed.bytes.load(Ordering::Relaxed)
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
