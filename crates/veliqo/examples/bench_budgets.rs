//! Exercise shared hash budgets with competing CPU and scratch I/O.
//! Run with `cargo run --release --locked -p veliqo --example bench_budgets`.
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use veliqo::{
    core::{
        budget::Budget,
        portable::{FileEntry, HASH_BUFFER_BYTES, hash_file_budgeted},
    },
    domain::filesystem::FilesystemBackend,
    system::{NativeBackend, resources},
};

struct Load {
    stop: Arc<AtomicBool>,
    tasks: Vec<thread::JoinHandle<io::Result<()>>>,
}

impl Load {
    fn finish(mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        for task in self.tasks.drain(..) {
            task.join()
                .map_err(|_| io::Error::other("load worker panicked"))??;
        }
        Ok(())
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for task in self.tasks.drain(..) {
            let _ = task.join();
        }
    }
}

fn main() -> io::Result<()> {
    let scratch = sandbox::Sandbox::new()?;
    let payload: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    let expected = *blake3::hash(&payload).as_bytes();
    let mut entries = Vec::new();
    for i in 0..32 {
        let path = scratch.path().join(format!("data-{i}"));
        fs::write(&path, &payload)?;
        entries.push(FileEntry {
            stamp: NativeBackend.stamp_path(&path)?,
            path,
        });
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(scratch.path().join("load"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let cpu_stop = stop.clone();
    let io_stop = stop.clone();
    let load = Load {
        stop,
        tasks: vec![
            thread::spawn(move || {
                let mut value = 1_u64;
                while !cpu_stop.load(Ordering::Relaxed) {
                    value = value.wrapping_mul(6364136223846793005).wrapping_add(1);
                    std::hint::black_box(value);
                }
                Ok(())
            }),
            thread::spawn(move || {
                let block = [0x5a; 64 * 1024];
                let mut offset = 0;
                while !io_stop.load(Ordering::Relaxed) {
                    file.seek(SeekFrom::Start(offset))?;
                    file.write_all(&block)?;
                    offset = (offset + block.len() as u64) % (1024 * 1024);
                    if offset == 0 {
                        file.sync_data()?;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                file.sync_data()
            }),
        ],
    };
    let mut samples = Vec::new();
    for round in 0..4 {
        for slots in if round % 2 == 0 { [8, 2] } else { [2, 8] } {
            let budget = Budget::new((slots * HASH_BUFFER_BYTES) as u64, slots as u64)?;
            // An excessive allocation must be rejected before work starts.
            assert!(
                budget
                    .reserve_memory((slots * HASH_BUFFER_BYTES + 1) as u64, &|| false)
                    .is_err()
            );
            let next = AtomicUsize::new(0);
            let start = Instant::now();
            thread::scope(|scope| -> io::Result<()> {
                let mut tasks = Vec::new();
                for _ in 0..8 {
                    tasks.push(scope.spawn(|| -> io::Result<()> {
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            let Some(entry) = entries.get(i) else { break };
                            let digest =
                                hash_file_budgeted(entry, &NativeBackend, &|| false, &budget)?;
                            if digest != expected {
                                return Err(io::Error::other("digest mismatch"));
                            }
                        }
                        Ok(())
                    }));
                }
                for task in tasks {
                    task.join()
                        .map_err(|_| io::Error::other("hash worker panicked"))??;
                }
                Ok(())
            })?;
            let usage = budget.usage()?;
            assert!(usage.peak_memory_bytes <= (slots * HASH_BUFFER_BYTES) as u64);
            assert!(usage.peak_reads <= slots as u64);
            assert_eq!((usage.memory_bytes, usage.reads), (0, 0));
            samples.push(json!({"round": round, "slots": slots, "wall_ns": start.elapsed().as_nanos(),
                "peak_buffer_bytes": usage.peak_memory_bytes, "peak_reads": usage.peak_reads,
                "process_usage": resources::process_usage().map(|u| json!({"peak_resident_bytes": u.peak_resident_bytes,
                    "disk_read_bytes": u.disk_read_bytes}))}));
        }
    }
    load.finish()?;
    println!(
        "{}",
        json!({"files": entries.len(), "logical_bytes_per_file": payload.len(),
        "workers": 8, "platform": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "notes": "Warm scratch files, concurrent CPU and synced scratch writes. Limits cover hash buffers and concurrent read calls, not OS cache or total process RSS.",
        "samples": samples})
    );
    Ok(())
}
