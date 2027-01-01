//! Compare native access before and after APFS compression on disposable files.
//! Run with: cargo run --release -p veliqo --example bench_native_access

#[cfg(target_os = "macos")]
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

#[cfg(target_os = "macos")]
mod macos {
    use std::fs::{self, File};
    use std::io::{self, Read};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileExt, MetadataExt};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::Instant;
    use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

    fn payload() -> Vec<u8> {
        const TARGET_BYTES: usize = 8 * 1024 * 1024;
        const DOCUMENT: &[u8] = b"veliqo native access marker\n\
            Veliqo checks native document storage while preserving every byte.\n\
            A typical text document contains repeated words, paragraphs and metadata.\n\
            This fixed corpus keeps the APFS benchmark deterministic and compressible.\n\
            Native reads, memory mapping and search must return the original content.\n\
            The optimizer must preserve the document through compression and restoration.\n\
            Changes made outside Veliqo must remain readable after optimization.\n\
            The benchmark uses disposable files and never reads user documents.\n\
            ";
        let mut data = Vec::with_capacity(TARGET_BYTES);
        while data.len() + DOCUMENT.len() <= TARGET_BYTES {
            data.extend_from_slice(DOCUMENT);
        }
        data.extend_from_slice(&DOCUMENT[..TARGET_BYTES - data.len()]);
        data
    }

    fn distribution(label: &str, mut samples: Vec<u128>) -> u128 {
        samples.sort_unstable();
        let at = |percent: usize| samples[(samples.len() - 1) * percent / 1000];
        println!(
            "{label}: p50={}ns p95={}ns p99={}ns p99.9={}ns",
            at(500),
            at(950),
            at(990),
            at(999)
        );
        at(950)
    }

    #[derive(Clone, Copy)]
    struct Metrics {
        open: u128,
        first: u128,
        random: u128,
        sequential_ns: u128,
        search_ns: u128,
    }

    fn check_regressions(compressed: &[Metrics], control: &[Metrics]) -> io::Result<()> {
        fn median(values: impl Iterator<Item = u128>) -> u128 {
            let mut values: Vec<_> = values.collect();
            values.sort_unstable();
            values[values.len() / 2]
        }
        for (name, compressed, control, slack) in [
            (
                "open p95",
                median(compressed.iter().map(|m| m.open)),
                median(control.iter().map(|m| m.open)),
                2_000,
            ),
            (
                "first byte p95",
                median(compressed.iter().map(|m| m.first)),
                median(control.iter().map(|m| m.first)),
                1_000,
            ),
            (
                "random p95",
                median(compressed.iter().map(|m| m.random)),
                median(control.iter().map(|m| m.random)),
                1_000,
            ),
            (
                "sequential",
                median(compressed.iter().map(|m| m.sequential_ns)),
                median(control.iter().map(|m| m.sequential_ns)),
                50_000,
            ),
            (
                "grep",
                median(compressed.iter().map(|m| m.search_ns)),
                median(control.iter().map(|m| m.search_ns)),
                100_000,
            ),
        ] {
            // Allow 5% plus a fixed floor for timer and filesystem noise.
            let limit = control.saturating_mul(105) / 100;
            let passed = compressed <= limit.saturating_add(slack);
            println!("gate {name}: compressed={compressed}ns control={control}ns passed={passed}");
            if !passed {
                return Err(io::Error::other(format!(
                    "native access regression: {name}"
                )));
            }
        }
        Ok(())
    }

    fn check_mapping(file: &File, expected: &[u8]) -> io::Result<()> {
        // The file is open and the mapping is read only for its validated length.
        let address = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                expected.len(),
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if address == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        // mmap returned a valid readable mapping of exactly expected.len() bytes.
        let actual = unsafe { std::slice::from_raw_parts(address.cast::<u8>(), expected.len()) };
        let equal = actual == expected;
        // The slice is no longer used after unmapping.
        if unsafe { libc::munmap(address, expected.len()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if !equal {
            return Err(io::Error::other("mapped content differs"));
        }
        Ok(())
    }

    fn access(label: &str, path: &Path, expected: &[u8]) -> io::Result<Metrics> {
        let mut opens = Vec::new();
        let mut first = Vec::new();
        let mut random = Vec::new();
        let mut state = 17_u64;
        for _ in 0..2000 {
            let start = Instant::now();
            let file = File::open(path)?;
            opens.push(start.elapsed().as_nanos());
            let start = Instant::now();
            let mut byte = [0];
            file.read_exact_at(&mut byte, 0)?;
            first.push(start.elapsed().as_nanos());
            if byte[0] != expected[0] {
                return Err(io::Error::other("first byte differs"));
            }
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let offset = state % (expected.len() as u64 - 4096);
            let mut block = [0; 4096];
            let start = Instant::now();
            file.read_exact_at(&mut block, offset)?;
            random.push(start.elapsed().as_nanos());
            if block != expected[offset as usize..offset as usize + 4096] {
                return Err(io::Error::other("random read differs"));
            }
        }
        let mut bytes = Vec::new();
        let start = Instant::now();
        File::open(path)?.read_to_end(&mut bytes)?;
        let elapsed = start.elapsed();
        if bytes != expected {
            return Err(io::Error::other("sequential read differs"));
        }
        check_mapping(&File::open(path)?, expected)?;
        let search_start = Instant::now();
        let status = Command::new("grep")
            .args(["-F", "-q", "veliqo native access marker"])
            .arg(path)
            .stdout(Stdio::null())
            .status()?;
        let search_ns = search_start.elapsed().as_nanos();
        if !status.success() {
            return Err(io::Error::other("native grep failed"));
        }
        let found = Command::new("find")
            .arg(
                path.parent()
                    .ok_or_else(|| io::Error::other("missing parent"))?,
            )
            .args(["-name", "document.txt", "-type", "f", "-print"])
            .output()?;
        if !found.status.success()
            || !String::from_utf8_lossy(&found.stdout).contains("document.txt")
        {
            return Err(io::Error::other("native filename search failed"));
        }
        let open = distribution(&format!("{label} open"), opens);
        let first = distribution(&format!("{label} first byte"), first);
        let random = distribution(&format!("{label} random 4KiB"), random);
        println!(
            "{label} sequential: {:.1} MiB/s; allocated={} bytes; mmap and grep OK",
            expected.len() as f64 / (1024.0 * 1024.0) / elapsed.as_secs_f64(),
            fs::metadata(path)?.blocks() * 512
        );
        Ok(Metrics {
            open,
            first,
            random,
            sequential_ns: elapsed.as_nanos(),
            search_ns,
        })
    }

    pub fn run(root: &Path) -> io::Result<()> {
        let directory = root.join("data");
        fs::create_dir(&directory)?;
        let path = directory.join("document.txt");
        let data = payload();
        let control_dir = root.join("control");
        fs::create_dir(&control_dir)?;
        let control = control_dir.join("document.txt");
        fs::write(&control, &data)?;
        File::open(&control)?.sync_all()?;
        fs::write(&path, &data)?;
        fs::File::open(&path)?.sync_all()?;
        access("before", &path, &data)?;
        let before = fs::metadata(&path)?.blocks() * 512;
        let free_before = veliqo_system::free_space(root)?;
        let config = OptimizeConfig {
            paths: vec![directory.clone()],
            dedupe: false,
            compress: true,
            min_size: 1,
            durable: true,
            use_cache: false,
            ..Default::default()
        };
        println!(
            "compression input: logical_bytes={} allocated_bytes={} min_saving_percent={:.1}",
            data.len(),
            before,
            config.min_saving_percent
        );
        match veliqo::apfs::compress::predict_allocation(
            &File::open(&path)?,
            config.min_saving_percent,
        )? {
            Some(forecast) => println!(
                "auto codec forecast: algorithm={:?} projected_savings_bytes={} estimated_allocated_after_bytes={}",
                forecast.algorithm,
                forecast.predicted_savings_bytes,
                before.saturating_sub(forecast.predicted_savings_bytes)
            ),
            None => println!(
                "auto codec forecast: no codec passed sample saving and decode/cost checks"
            ),
        }
        let start = Instant::now();
        let report = Optimizer::new().optimize(&config, &CancellationToken::new())?;
        println!(
            "optimization: {:?}, compressed_files={} incompressible_files={} incompressible_bytes={} allocated_after_bytes={}",
            start.elapsed(),
            report.actions.compressed_files,
            report.actions.incompressible_files,
            report.actions.incompressible_bytes,
            report.actions.compressed_after_bytes
        );
        if report.actions.compressed_files != 1 {
            return Err(io::Error::other(format!(
                "compression outcome was not applied: incompressible_files={} skipped={:?}",
                report.actions.incompressible_files, report.skipped
            )));
        }
        let after = fs::metadata(&path)?.blocks() * 512;
        let free_after = veliqo_system::free_space(root)?;
        println!(
            "file allocation delta={} bytes (not attributable volume free space)",
            i128::from(before) - i128::from(after)
        );
        println!(
            "observed volume free bytes: before={free_before} after={free_after} delta={} (other volume activity may affect this)",
            i128::from(free_after) - i128::from(free_before)
        );
        let mut compressed_metrics = Vec::new();
        let mut control_metrics = Vec::new();
        for round in 0..3 {
            let cases = if round % 2 == 0 {
                [("compressed", &path), ("control", &control)]
            } else {
                [("control", &control), ("compressed", &path)]
            };
            for (label, file) in cases {
                let metrics = access(&format!("{label} round {}", round + 1), file, &data)?;
                if label == "compressed" {
                    compressed_metrics.push(metrics);
                } else {
                    control_metrics.push(metrics);
                }
            }
        }
        check_regressions(&compressed_metrics, &control_metrics)?;
        let deoptimize = OptimizeConfig {
            paths: vec![directory],
            deoptimize: true,
            use_cache: false,
            ..Default::default()
        };
        let start = Instant::now();
        let report = Optimizer::new().optimize(&deoptimize, &CancellationToken::new())?;
        println!(
            "deoptimization: {:?}, materialized_files={}",
            start.elapsed(),
            report.actions.deoptimized_files
        );
        if report.actions.deoptimized_files != 1 {
            return Err(io::Error::other(format!(
                "deoptimization was skipped: {:?}",
                report.skipped
            )));
        }
        println!(
            "materialized allocation={} bytes",
            fs::metadata(&path)?.blocks() * 512
        );
        // The materialized file was just written, so the first pass warms the
        // cache before the measured one. Cache state is still OS-controlled.
        access("after deoptimization warm-up", &path, &data)?;
        access("after deoptimization", &path, &data)?;

        let mut writer = fs::OpenOptions::new().append(true).open(&path)?;
        use std::io::Write;
        writer.write_all(b"edited\n")?;
        writer.sync_all()?;
        let mut edited = data;
        edited.extend_from_slice(b"edited\n");
        if fs::read(&path)? != edited {
            return Err(io::Error::other("edited content differs"));
        }
        println!("native append and readback OK");
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    if let Some(root) = std::env::args_os().nth(1) {
        return macos::run(std::path::Path::new(&root));
    }
    let sandbox = sandbox::Sandbox::new()?;
    // Keep the journal and other application state inside the disposable fixture.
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
