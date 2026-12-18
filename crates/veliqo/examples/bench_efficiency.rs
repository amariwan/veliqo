//! Measure allocation, scoped counters and foreground reads on disposable APFS files.
//! Run: cargo run --release -p veliqo --example bench_efficiency --locked

#[cfg(target_os = "macos")]
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

#[cfg(target_os = "macos")]
mod macos {
    use std::fs::{self, File};
    use std::io;
    use std::os::unix::fs::{FileExt, MetadataExt};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};
    use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

    const FILES: usize = 12;
    const SIZE: usize = 1024 * 1024;

    fn payload(index: usize) -> Vec<u8> {
        let words = [
            "storage ",
            "document ",
            "alpha ",
            "native ",
            "record ",
            "efficiency ",
        ];
        let mut state = 0x5eed_u64 + index as u64;
        let mut data = format!("veliqo efficiency document {index}\n").into_bytes();
        while data.len() < SIZE {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            data.extend_from_slice(words[(state % words.len() as u64) as usize].as_bytes());
        }
        data.truncate(SIZE);
        data
    }

    #[allow(clippy::type_complexity)]
    fn foreground(
        path: &Path,
    ) -> io::Result<(Arc<AtomicBool>, thread::JoinHandle<io::Result<Vec<u128>>>)> {
        let file = File::open(path)?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let (ready, started) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut samples = Vec::new();
            let mut state = 17_u64;
            let mut reservoir = 0x5eed_u64;
            let mut seen = 0_u64;
            let mut block = [0; 4096];
            let mut first = true;
            while !flag.load(Ordering::Relaxed) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let offset = state % (SIZE as u64 - block.len() as u64);
                let start = Instant::now();
                file.read_exact_at(&mut block, offset)?;
                let latency = start.elapsed().as_nanos();
                seen = seen.saturating_add(1);
                if samples.len() < 100_000 {
                    samples.push(latency);
                } else {
                    // Keep a bounded sample across the entire run.
                    reservoir ^= reservoir << 13;
                    reservoir ^= reservoir >> 7;
                    reservoir ^= reservoir << 17;
                    let slot = (reservoir % seen) as usize;
                    if slot < samples.len() {
                        samples[slot] = latency;
                    }
                }
                if first {
                    let _ = ready.send(());
                    first = false;
                }
            }
            Ok(samples)
        });
        started.recv().map_err(io::Error::other)?;
        Ok((stop, worker))
    }

    fn finish_foreground(
        label: &str,
        stop: Arc<AtomicBool>,
        worker: thread::JoinHandle<io::Result<Vec<u128>>>,
    ) -> io::Result<()> {
        stop.store(true, Ordering::Relaxed);
        let mut samples = worker
            .join()
            .map_err(|_| io::Error::other("foreground reader failed"))??;
        if samples.is_empty() {
            return Err(io::Error::other("no foreground samples"));
        }
        samples.sort_unstable();
        let at = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
        println!(
            "{label}: n={} p50={}ns p95={}ns p99={}ns",
            samples.len(),
            at(50),
            at(95),
            at(99)
        );
        Ok(())
    }

    fn allocation(directory: &Path) -> io::Result<u64> {
        let mut total = 0_u64;
        for i in 0..FILES {
            let metadata = fs::metadata(directory.join(format!("document-{i}.txt")))?;
            total = total.saturating_add(metadata.blocks().saturating_mul(512));
        }
        Ok(total)
    }

    fn verify(directory: &Path) -> io::Result<()> {
        for i in 0..FILES {
            if fs::read(directory.join(format!("document-{i}.txt")))? != payload(i) {
                return Err(io::Error::other(format!(
                    "content differs for document {i}"
                )));
            }
        }
        Ok(())
    }

    pub fn run() -> io::Result<()> {
        let sandbox = super::sandbox::Sandbox::new()?;
        let directory = sandbox.path().join("documents");
        fs::create_dir(&directory)?;
        let foreground_path = sandbox.path().join("foreground");
        fs::write(&foreground_path, payload(FILES))?;
        for i in 0..FILES {
            let path = directory.join(format!("document-{i}.txt"));
            fs::write(&path, payload(i))?;
            File::open(path)?.sync_all()?;
        }
        let config = OptimizeConfig {
            paths: vec![directory.clone()],
            dedupe: false,
            compress: true,
            min_size: 1,
            durable: true,
            use_cache: false,
            ..Default::default()
        };
        let (stop, worker) = foreground(&foreground_path)?;
        thread::sleep(Duration::from_millis(250));
        finish_foreground("foreground baseline", stop, worker)?;
        let before = allocation(&directory)?;
        let (stop, worker) = foreground(&foreground_path)?;
        let result = Optimizer::new().optimize(&config, &CancellationToken::new());
        finish_foreground("foreground during optimization", stop, worker)?;
        let report = result?;
        if report.actions.compressed_files != FILES as u64 {
            return Err(io::Error::other(format!(
                "compression skipped: {:?}",
                report.skipped
            )));
        }
        let after = allocation(&directory)?;
        println!(
            "summed per-file allocation before={before} after={after} delta={} (may include shared blocks; not physical space reclaimed)",
            i128::from(before) - i128::from(after)
        );
        println!("{}", report.to_json());
        verify(&directory)?;

        let repeat = Optimizer::new().optimize(&config, &CancellationToken::new())?;
        println!("repeat: {}", repeat.to_json());
        if repeat.actions.compressed_files != 0 {
            return Err(io::Error::other("repeat unexpectedly recompressed files"));
        }
        let materialize = OptimizeConfig {
            paths: vec![directory.clone()],
            dedupe: false,
            compress: false,
            deoptimize: true,
            durable: true,
            use_cache: false,
            ..Default::default()
        };
        let restored = Optimizer::new().optimize(&materialize, &CancellationToken::new())?;
        if restored.actions.deoptimized_files != FILES as u64 {
            return Err(io::Error::other(format!(
                "materialization skipped: {:?}",
                restored.skipped
            )));
        }
        let cooled = Optimizer::new().optimize(&config, &CancellationToken::new())?;
        println!("after materialization: {}", cooled.to_json());
        if cooled.efficiency.cooldown_skips == 0 || cooled.actions.compressed_files != 0 {
            return Err(io::Error::other("cooldown did not prevent repeated work"));
        }
        verify(&directory)
    }
}

#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--isolated-child")) {
        let home = std::env::var_os("HOME");
        if home.is_none() || home != std::env::var_os("VELIQO_BENCH_HOME") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the benchmark child requires an isolated home",
            ));
        }
        return macos::run();
    }
    let sandbox = sandbox::Sandbox::new()?;
    let home = sandbox.path().join("home");
    std::fs::create_dir(&home)?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg("--isolated-child")
        .env("HOME", &home)
        .env("VELIQO_BENCH_HOME", &home)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "efficiency benchmark failed: {status}"
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This benchmark requires macOS and an APFS temporary directory.");
}
