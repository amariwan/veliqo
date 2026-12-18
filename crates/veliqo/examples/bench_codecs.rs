//! Compare automatic and fixed APFS codecs on disposable, identical inputs.
//! Run: cargo run --release -p veliqo --example bench_codecs --locked

#[cfg(target_os = "macos")]
#[path = "../../core/test_support/sandbox.rs"]
mod sandbox;

#[cfg(target_os = "macos")]
mod macos {
    use std::fs::{self, File};
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::time::Instant;
    use veliqo::{Algorithm, CancellationToken, OptimizeConfig, Optimizer};

    fn payload(kind: usize) -> Vec<u8> {
        let words = [
            "native ",
            "storage ",
            "document ",
            "filesystem ",
            "access ",
            "data ",
        ];
        let mut state = 0x5eed_u64;
        let mut data = Vec::new();
        while data.len() < 2 * 1024 * 1024 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            if kind == 2 || (kind == 1 && data.len() % 131072 < 32768) {
                data.push(state as u8);
            } else {
                data.extend_from_slice(words[(state % words.len() as u64) as usize].as_bytes());
            }
        }
        data
    }

    pub fn run(root: &Path) -> io::Result<()> {
        let algorithms = [
            Algorithm::Auto,
            Algorithm::Lzbitmap,
            Algorithm::Lzfse,
            Algorithm::Lzvn,
        ];
        for kind in 0..3 {
            let data = payload(kind);
            for round in 0..3 {
                for position in 0..algorithms.len() {
                    let index = if round % 2 == 0 {
                        position
                    } else {
                        algorithms.len() - 1 - position
                    };
                    let algorithm = algorithms[index];
                    let dir = root.join(format!("case-{kind}-{round}-{index}"));
                    fs::create_dir(&dir)?;
                    let path = dir.join("document.txt");
                    fs::write(&path, &data)?;
                    File::open(&path)?.sync_all()?;
                    let before = fs::metadata(&path)?.blocks() * 512;
                    let config = OptimizeConfig {
                        paths: vec![dir],
                        algorithm,
                        dedupe: false,
                        min_size: 1,
                        use_cache: false,
                        ..Default::default()
                    };
                    let start = Instant::now();
                    let report = Optimizer::new().optimize(&config, &CancellationToken::new())?;
                    let elapsed = start.elapsed();
                    let after = fs::metadata(&path)?.blocks() * 512;
                    let start = Instant::now();
                    let read = fs::read(&path)?;
                    let read_time = start.elapsed();
                    if read != data {
                        return Err(io::Error::other("codec changed file contents"));
                    }
                    println!(
                        "kind={kind} round={round} {algorithm:?} optimize={elapsed:?} read={read_time:?} allocated_delta={} compressed={}",
                        i128::from(before) - i128::from(after),
                        report.actions.compressed_files
                    );
                }
            }
        }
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
            "codec benchmark failed: {status}"
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This benchmark requires macOS and an APFS temporary directory.");
}
