//! Compare the first native write to compressed and plain APFS files.
//! Run with: cargo run --release -p veliqo --example bench_native_writes --locked

#[cfg(target_os = "macos")]
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

#[cfg(target_os = "macos")]
mod macos {
    use std::fs::{self, OpenOptions};
    use std::io;
    use std::os::macos::fs::MetadataExt;
    use std::os::unix::fs::FileExt;
    use std::path::Path;
    use std::time::Instant;
    use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

    fn write_sample(path: &Path, offset: u64, data: &[u8]) -> io::Result<u128> {
        let start = Instant::now();
        let file = OpenOptions::new().write(true).open(path)?;
        file.write_all_at(data, offset)?;
        file.sync_all()?;
        Ok(start.elapsed().as_nanos())
    }

    fn write_batch(path: &Path) -> io::Result<u128> {
        let start = Instant::now();
        let file = OpenOptions::new().write(true).open(path)?;
        let block = [b'Y'; 4096];
        for i in 0..128 {
            file.write_all_at(&block, i * block.len() as u64)?;
        }
        file.sync_all()?;
        Ok(start.elapsed().as_nanos())
    }

    fn distribution(label: &str, samples: &mut [u128]) {
        samples.sort_unstable();
        let at = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
        println!(
            "{label}: p50={}ns p95={}ns p99={}ns",
            at(50),
            at(95),
            at(99)
        );
    }

    pub fn run(root: &Path) -> io::Result<()> {
        const SAMPLES: usize = 16;
        let compressed = root.join("compressed");
        let control = root.join("control");
        fs::create_dir(&compressed)?;
        fs::create_dir(&control)?;
        let data = b"A native document with repeated text for write measurements.\n".repeat(32_768);
        for i in 0..SAMPLES {
            for directory in [&compressed, &control] {
                let path = directory.join(format!("document-{i}.txt"));
                fs::write(&path, &data)?;
                fs::File::open(path)?.sync_all()?;
            }
        }
        let config = OptimizeConfig {
            paths: vec![compressed.clone()],
            dedupe: false,
            compress: true,
            min_size: 1,
            durable: true,
            use_cache: false,
            ..Default::default()
        };
        let report = Optimizer::new().optimize(&config, &CancellationToken::new())?;
        if report.actions.compressed_files != SAMPLES as u64 {
            return Err(io::Error::other(format!(
                "compression skipped: {:?}",
                report.skipped
            )));
        }
        let edit = [b'X'; 4096];
        let offset = 64 * 1024;
        let mut expected = data;
        expected[offset..offset + edit.len()].copy_from_slice(&edit);
        let mut batch_expected = expected.clone();
        batch_expected[..128 * 4096].fill(b'Y');
        let mut compressed_times = Vec::new();
        let mut control_times = Vec::new();
        let mut compressed_batch_ns = 0;
        let mut control_batch_ns = 0;
        for i in 0..SAMPLES {
            let compressed_path = compressed.join(format!("document-{i}.txt"));
            let control_path = control.join(format!("document-{i}.txt"));
            if MetadataExt::st_flags(&fs::metadata(&compressed_path)?) & libc::UF_COMPRESSED == 0 {
                return Err(io::Error::other("expected a compressed file"));
            }
            let cases = if i % 2 == 0 {
                [(&compressed_path, true), (&control_path, false)]
            } else {
                [(&control_path, false), (&compressed_path, true)]
            };
            for (path, was_compressed) in cases {
                let elapsed = write_sample(path, offset as u64, &edit)?;
                if was_compressed {
                    compressed_times.push(elapsed);
                } else {
                    control_times.push(elapsed);
                }
                if fs::read(path)? != expected {
                    return Err(io::Error::other("native edit changed other content"));
                }
                let batch_ns = write_batch(path)?;
                if was_compressed {
                    compressed_batch_ns += batch_ns;
                } else {
                    control_batch_ns += batch_ns;
                }
                if fs::read(path)? != batch_expected {
                    return Err(io::Error::other("native batch edit changed other content"));
                }
            }
        }
        distribution("compressed first write + sync", &mut compressed_times);
        distribution("control first write + sync", &mut control_times);
        let mib = (SAMPLES * 128 * 4096) as f64 / (1024.0 * 1024.0);
        println!(
            "previously compressed write batches: {:.1} MiB/s; control: {:.1} MiB/s",
            mib / (compressed_batch_ns as f64 / 1e9),
            mib / (control_batch_ns as f64 / 1e9)
        );
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    if let Some(root) = std::env::args_os().nth(1) {
        return macos::run(std::path::Path::new(&root));
    }
    let sandbox = sandbox::Sandbox::new()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg(sandbox.path())
        .env("HOME", sandbox.path().join("home"))
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "native benchmark failed: {status}"
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This benchmark requires macOS and an APFS temporary directory.");
}
