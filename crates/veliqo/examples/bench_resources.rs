//! Measure sustained read-only SDK planning alongside bounded CPU and I/O load.
//! Run with `cargo run --release -p veliqo --example bench_resources --locked`.
//! All files and application state live in a private disposable directory.

#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use veliqo::{CancellationToken, OptimizeConfig, Optimizer, core::portable};
use veliqo::{domain::ResourceSnapshot, system::resources};

const FILES: usize = 48;
const FILE_BYTES: usize = 128 * 1024;
const SAMPLE_LIMIT: usize = 65_536;
struct Reader {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<io::Result<Vec<u128>>>>,
}

impl Reader {
    fn finish(mut self) -> io::Result<serde_json::Value> {
        self.stop.store(true, Ordering::Relaxed);
        let mut samples = self
            .handle
            .take()
            .expect("reader owns its handle")
            .join()
            .map_err(|_| io::Error::other("reader panicked"))??;
        if samples.is_empty() {
            return Err(io::Error::other("no foreground samples"));
        }
        samples.sort_unstable();
        let at = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
        Ok(
            serde_json::json!({"samples": samples.len(), "p50_ns": at(50),
            "p95_ns": at(95), "p99_ns": at(99)}),
        )
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct Load {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<io::Result<()>>>,
}

impl Load {
    fn new() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
        }
    }

    fn spawn(&mut self, work: impl FnOnce(Arc<AtomicBool>) -> io::Result<()> + Send + 'static) {
        let stop = Arc::clone(&self.stop);
        self.threads.push(thread::spawn(move || work(stop)));
    }

    fn finish(mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        let mut result = Ok(());
        for handle in self.threads.drain(..) {
            let joined = handle
                .join()
                .map_err(|_| io::Error::other("load thread panicked"));
            if let Err(error) = joined.and_then(|r| r) {
                result = Err(error);
            }
        }
        result
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

fn payload(index: usize) -> Vec<u8> {
    let mut state = (index as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..FILE_BYTES)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

fn reader(path: &Path) -> io::Result<Reader> {
    let mut file = File::open(path)?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let (ready, started) = mpsc::channel();
    let handle = thread::spawn(move || {
        let mut samples = Vec::with_capacity(SAMPLE_LIMIT);
        let mut state = 0x5eed_u64;
        let mut seen = 0_u64;
        let mut block = [0; 4096];
        while !flag.load(Ordering::Relaxed) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let offset = state % (FILE_BYTES - block.len()) as u64;
            let start = Instant::now();
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut block)?;
            let elapsed = start.elapsed().as_nanos();
            seen += 1;
            if samples.len() < SAMPLE_LIMIT {
                samples.push(elapsed);
            } else {
                let slot = (state % seen) as usize;
                if slot < SAMPLE_LIMIT {
                    samples[slot] = elapsed;
                }
            }
            if seen == 1 {
                let _ = ready.send(());
            }
        }
        Ok(samples)
    });
    started.recv().map_err(io::Error::other)?;
    Ok(Reader {
        stop,
        handle: Some(handle),
    })
}

fn disk_delta(start: Option<u64>, end: Option<u64>) -> Option<u64> {
    end?.checked_sub(start?)
}

fn run(root: &Path, seconds: u64) -> io::Result<()> {
    let data = root.join("data");
    fs::create_dir(&data)?;
    for i in 0..FILES {
        // Each pair is identical, and no content is taken from the host.
        fs::write(data.join(format!("{i}.bin")), payload(i / 2))?;
    }
    let foreground = root.join("foreground");
    fs::write(&foreground, payload(FILES))?;
    let scratch = root.join("io-scratch");
    let mut scratch_file = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(scratch)?;
    scratch_file.set_len(1024 * 1024)?;

    let baseline_reader = reader(&foreground)?;
    thread::sleep(Duration::from_secs(2));
    let baseline = baseline_reader.finish()?;

    let usage_start = resources::process_usage();
    let mut load = Load::new();
    load.spawn(|stop| {
        let mut state = 1_u64;
        while !stop.load(Ordering::Relaxed) {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(10) {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                std::hint::black_box(state);
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    });
    load.spawn(move |stop| {
        let block = [0x5a; 64 * 1024];
        let mut offset = 0;
        while !stop.load(Ordering::Relaxed) {
            scratch_file.seek(SeekFrom::Start(offset))?;
            scratch_file.write_all(&block)?;
            offset = (offset + block.len() as u64) % (1024 * 1024);
            if offset == 0 {
                scratch_file.sync_data()?;
            }
            thread::sleep(Duration::from_millis(2));
        }
        scratch_file.sync_data()
    });
    let loaded_reader = reader(&foreground)?;
    let config = OptimizeConfig {
        paths: vec![data.clone()],
        dry_run: true,
        compress: false,
        use_cache: false,
        min_size: 1,
        threads: Some(8),
        ..Default::default()
    };
    let start = Instant::now();
    let mut runs = 0_u64;
    let mut next_sample = Duration::ZERO;
    let mut samples = Vec::new();
    let result = (|| {
        while start.elapsed() < Duration::from_secs(seconds) {
            let report = Optimizer::new().simulate(&config, &CancellationToken::new())?;
            if report.scan.files != FILES as u64 || report.plan.duplicate_files != FILES {
                return Err(io::Error::other("unexpected SDK plan"));
            }
            runs += 1;
            if start.elapsed() >= next_sample {
                let snapshot = resources::sample(&data);
                let usage = resources::process_usage();
                let workers = portable::adaptive_workers(Some(8), &snapshot, FILES);
                let constrained = ResourceSnapshot {
                    available_memory_bytes: Some(16 * 1024 * 1024),
                    ..snapshot.clone()
                };
                if portable::adaptive_workers(Some(8), &constrained, FILES) > 2 {
                    return Err(io::Error::other("memory worker limit exceeded"));
                }
                samples.push(serde_json::json!({"elapsed_ms": start.elapsed().as_millis(),
                    "peak_resident_bytes": usage.map(|u| u.peak_resident_bytes), "available_memory_bytes": snapshot.available_memory_bytes,
                    "workers": workers, "pressure": snapshot.pressure_reason()}));
                next_sample = start.elapsed().saturating_add(Duration::from_secs(1));
            }
        }
        Ok(())
    })();
    let foreground = loaded_reader.finish();
    let load_result = load.finish();
    let usage_end = resources::process_usage();
    result?;
    load_result?;
    let foreground = foreground?;
    for i in 0..FILES {
        if fs::read(data.join(format!("{i}.bin")))? != payload(i / 2) {
            return Err(io::Error::other("fixture content changed"));
        }
    }
    println!(
        "{}",
        serde_json::json!({"schema": 2, "duration_seconds": seconds,
        "sdk_plans": runs, "baseline_warm_reads": baseline, "loaded_warm_reads": foreground,
        "samples": samples, "contents_verified": true,
        "process_peak_resident_bytes": usage_end.map(|u| u.peak_resident_bytes),
        "loaded_process_disk_read_bytes": disk_delta(usage_start.and_then(|u| u.disk_read_bytes), usage_end.and_then(|u| u.disk_read_bytes)),
        "loaded_process_disk_written_bytes": disk_delta(usage_start.and_then(|u| u.disk_written_bytes), usage_end.and_then(|u| u.disk_written_bytes)),
        "load": "one duty-cycled CPU thread and one bounded scratch-file writer"})
    );
    Ok(())
}

fn main() -> io::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--isolated-child")) {
        let home = std::env::var_os("VELIQO_BENCH_HOME")
            .ok_or_else(|| io::Error::other("missing isolated home"))?;
        if std::env::var_os("HOME").as_ref() != Some(&home) {
            return Err(io::Error::other("home is not isolated"));
        }
        let seconds = std::env::var("VELIQO_BENCH_RESOURCE_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(15_u64);
        if !(5..=120).contains(&seconds) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "duration must be 5 to 120 seconds",
            ));
        }
        return run(
            Path::new(&home)
                .parent()
                .ok_or_else(|| io::Error::other("invalid home"))?,
            seconds,
        );
    }
    let sandbox = sandbox::Sandbox::new()?;
    let home = sandbox.path().join("home");
    fs::create_dir(&home)?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg("--isolated-child")
        .env("HOME", &home)
        .env("VELIQO_BENCH_HOME", &home)
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("VELIQO_CACHE_DIR", home.join("cache"))
        .env("LOCALAPPDATA", home.join("local"))
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "resource benchmark failed: {status}"
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "bench_resources_tests.rs"]
mod tests;
