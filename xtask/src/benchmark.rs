use crate::{Result, util::*};

#[cfg(target_os = "macos")]
mod native {
    use crate::{Result, publication, util::*};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    fn binary() -> Result<PathBuf> {
        crate::util::run(
            "cargo",
            &[
                "build",
                "--release",
                "--locked",
                "-p",
                "veliqo-cli",
                "--bin",
                "veliqo",
            ],
        )?;
        let meta = metadata()?;
        Ok(Path::new(
            meta["target_directory"]
                .as_str()
                .ok_or("missing target directory")?,
        )
        .join("release")
        .join("veliqo"))
    }

    fn dataset(
        dir: &Path,
        unique: bool,
        count: usize,
        size: usize,
    ) -> Result<BTreeMap<String, String>> {
        std::fs::create_dir(dir)?;
        let mut hashes = BTreeMap::new();
        for i in 0..count {
            let mut state = 10000u64 + i as u64;
            let mut data = vec![0u8; size];
            if unique {
                for b in &mut data {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    *b = state as u8;
                }
            } else {
                let pattern = b"Veliqo synthetic compressible record\n";
                for (j, b) in data.iter_mut().enumerate() {
                    *b = pattern[j % pattern.len()];
                }
            }
            let name = format!("{i:04}.bin");
            std::fs::write(dir.join(&name), &data)?;
            hashes.insert(name, sha256(&data));
        }
        Ok(hashes)
    }

    fn verify_hashes(dir: &Path, expected: &BTreeMap<String, String>) -> Result<()> {
        for (name, hash) in expected {
            if sha256(&std::fs::read(dir.join(name))?) != *hash {
                return fail(format!("synthetic content changed: {name}"));
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    fn allocated(dir: &Path) -> Result<u64> {
        use std::os::unix::fs::MetadataExt;
        let mut n = 0;
        for entry in std::fs::read_dir(dir)? {
            n += entry?.metadata()?.blocks() * 512;
        }
        Ok(n)
    }

    #[cfg(target_os = "macos")]
    fn filesystem(path: &Path) -> Result<(String, PathBuf, u64)> {
        use std::ffi::{CStr, CString};
        use std::os::unix::ffi::OsStrExt;
        let name = CString::new(path.as_os_str().as_bytes())?;
        let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(name.as_ptr(), &mut stat) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let kind = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let mount = unsafe { CStr::from_ptr(stat.f_mntonname.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        Ok((
            kind,
            mount.into(),
            stat.f_bavail as u64 * stat.f_bsize as u64,
        ))
    }

    #[cfg(target_os = "macos")]
    fn optimize(bin: &Path, dir: &Path, state: &Path) -> Result<Value> {
        std::fs::create_dir_all(state)?;
        let start = Instant::now();
        let result = Command::new(bin)
            .args([
                "--no-cache",
                "--cooldown-seconds",
                "0",
                "--min-size",
                "4K",
                "--min-saving",
                "1",
                "--json",
            ])
            .arg(dir)
            .env("HOME", state)
            .env("VELIQO_CACHE_DIR", state.join("cache"))
            .env("XDG_CACHE_HOME", state.join("cache"))
            .env("XDG_STATE_HOME", state.join("state"))
            .output()?;
        if !result.status.success() {
            return fail(format!(
                "synthetic optimization failed: {}",
                String::from_utf8_lossy(&result.stderr)
            ));
        }
        Ok(json!({"wall_ns": start.elapsed().as_nanos() as u64,
        "report": serde_json::from_slice::<Value>(&result.stdout)?}))
    }

    #[cfg(target_os = "macos")]
    fn read_pass(dir: &Path, count: usize, reverse: bool, workers: usize) -> Result<u64> {
        let start = Instant::now();
        std::thread::scope(|scope| -> Result<()> {
            let mut handles = Vec::new();
            for worker in 0..workers {
                handles.push(scope.spawn(move || -> std::io::Result<()> {
                    for j in (worker..count).step_by(workers) {
                        let i = if reverse { count - 1 - j } else { j };
                        let bytes = std::fs::read(dir.join(format!("{i:04}.bin")))?;
                        std::hint::black_box(bytes);
                    }
                    Ok(())
                }));
            }
            for handle in handles {
                handle.join().map_err(|_| "read worker panicked")??;
            }
            Ok(())
        })?;
        Ok(start.elapsed().as_nanos() as u64)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn trust(output: &Path) -> Result<()> {
        let bin = binary()?;
        let temp = tempfile::tempdir()?;
        let (fs, _, _) = filesystem(temp.path())?;
        if fs != "apfs" {
            return fail("benchmark requires an APFS temporary directory");
        }
        let before = publication::source_digest()?;
        let revision = git_revision()?;
        let mut workloads = serde_json::Map::new();
        let count = 24;
        let size = 256 * 1024;
        for (name, unique, reverse, workers) in [
            ("repeated-sequential", false, false, 1),
            ("unique-sequential", true, false, 1),
            ("unique-reverse", true, true, 1),
            ("unique-concurrent", true, true, 4),
        ] {
            let base = temp.path().join(format!("{name}-base"));
            let optimized = temp.path().join(format!("{name}-optimized"));
            let expected = dataset(&base, unique, count, size)?;
            std::fs::create_dir(&optimized)?;
            for name in expected.keys() {
                std::fs::copy(base.join(name), optimized.join(name))?;
            }
            let allocation_before = allocated(&optimized)?;
            let result = optimize(&bin, &optimized, &temp.path().join(format!("{name}-state")))?;
            verify_hashes(&optimized, &expected)?;
            let allocation_after = allocated(&optimized)?;
            let mut rounds = Vec::new();
            for n in 0..6 {
                let (a, b) = if n % 2 == 0 {
                    (
                        read_pass(&base, count, reverse, workers)?,
                        read_pass(&optimized, count, reverse, workers)?,
                    )
                } else {
                    let b = read_pass(&optimized, count, reverse, workers)?;
                    (read_pass(&base, count, reverse, workers)?, b)
                };
                rounds.push(json!({"baseline_ns": a, "optimized_ns": b}));
            }
            workloads.insert(name.into(), json!({"files": count, "bytes_per_file": size, "workers": workers,
            "unique": unique, "reverse": reverse, "content_verified": true, "allocated_bytes_before": allocation_before,
            "allocated_bytes_after": allocation_after, "optimization": result, "read_rounds": rounds}));
        }
        let unchanged = before == publication::source_digest()? && revision == git_revision()?;
        let doc = json!({"schema": 1, "source_sha256": before, "revision": revision, "source_unchanged": unchanged,
        "captured_unix_seconds": SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        "rustc": text("rustc", &["--version"])?.trim(), "platform": "macos", "filesystem": fs,
        "workloads": workloads, "limitations": ["File allocation may double count shared extents.",
        "Read timings include Rust reader overhead and uncontrolled caches; reverse order is not random.",
        "These workloads do not measure device reclamation or establish application-wide speedups."]});
        write(output, serde_json::to_string_pretty(&doc)? + "\n")?;
        if !unchanged {
            return fail("source changed during benchmark");
        }
        println!("Synthetic benchmark: {}", output.display());
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn command(program: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
        let out = Command::new(program).args(args).output()?;
        if !out.status.success() {
            return fail(format!(
                "{program}: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn volume(output: &Path) -> Result<()> {
        use std::ffi::OsStr;
        let bin = binary()?;
        let before = publication::source_digest()?;
        let revision = git_revision()?;
        let mut workloads = serde_json::Map::new();
        for unique in [false, true] {
            // Keep the directory before mounting. No automatic recursive deletion may touch a mounted volume.
            let root = tempfile::Builder::new()
                .prefix("veliqo-apfs-volume-")
                .tempdir()?
                .keep();
            let image = root.join("volume.sparseimage");
            let mount = root.join("mount");
            std::fs::create_dir(&mount)?;
            let result = (|| -> Result<Value> {
                command(
                    "hdiutil",
                    &[
                        OsStr::new("create"),
                        OsStr::new("-size"),
                        OsStr::new("1g"),
                        OsStr::new("-type"),
                        OsStr::new("SPARSE"),
                        OsStr::new("-fs"),
                        OsStr::new("APFS"),
                        OsStr::new("-volname"),
                        OsStr::new("VeliqoBenchmark"),
                        image.as_os_str(),
                    ],
                )?;
                command(
                    "hdiutil",
                    &[
                        OsStr::new("attach"),
                        OsStr::new("-nobrowse"),
                        OsStr::new("-noautoopen"),
                        OsStr::new("-owners"),
                        OsStr::new("on"),
                        OsStr::new("-mountpoint"),
                        mount.as_os_str(),
                        image.as_os_str(),
                    ],
                )?;
                let (fs, mounted, _) = filesystem(&mount)?;
                if fs != "apfs" || mounted != mount.canonicalize()? {
                    return fail("expected private APFS mount");
                }
                let data = mount.join("data");
                let expected = dataset(&data, unique, 96, 1024 * 1024)?;
                flush(&data)?;
                let (_, _, free_before) = filesystem(&mount)?;
                let allocation_before = allocated(&data)?;
                let optimization = optimize(&bin, &data, &root.join("state"))?;
                flush(&data)?;
                let (_, _, free_after) = filesystem(&mount)?;
                let allocation_after = allocated(&data)?;
                verify_hashes(&data, &expected)?;
                Ok(
                    json!({"filesystem": fs, "files": 96, "bytes_per_file": 1024 * 1024, "unique": unique,
                "free_bytes_before": free_before, "free_bytes_after": free_after,
                "free_delta_bytes": free_after as i64 - free_before as i64,
                "allocated_bytes_before": allocation_before, "allocated_bytes_after": allocation_after,
                "content_verified": true, "optimization": optimization}),
                )
            })();
            // Detach only if the mounted filesystem is exactly our requested mount point.
            let canonical_mount = mount.canonicalize()?;
            let (_, actual_mount, _) = filesystem(&mount)?;
            let mounted = actual_mount == canonical_mount;
            if mounted
                && let Err(e) = command("hdiutil", &[OsStr::new("detach"), mount.as_os_str()])
            {
                return fail(format!(
                    "cannot detach disposable image; preserved {}: {e}",
                    root.display()
                ));
            }
            let (_, actual_mount, _) = filesystem(&mount)?;
            let still_mounted = actual_mount == canonical_mount;
            if still_mounted {
                return fail(format!("mount still active; preserved {}", root.display()));
            }
            let image_allocated = {
                use std::os::unix::fs::MetadataExt;
                std::fs::metadata(&image)
                    .map(|m| m.blocks() * 512)
                    .unwrap_or(0)
            };
            std::fs::remove_dir_all(&root)?;
            let mut value = result?;
            value["backing_image_allocated_bytes"] = json!(image_allocated);
            workloads.insert(if unique { "unique" } else { "repeated" }.into(), value);
        }
        let unchanged = before == publication::source_digest()? && revision == git_revision()?;
        write(
            output,
            serde_json::to_string_pretty(&json!({"schema": 1, "source_sha256": before,
        "revision": revision, "source_unchanged": unchanged, "workloads": workloads,
        "limitations": ["Volume free space includes metadata and delayed reclamation.",
        "Sparse image allocation is host allocation, not device reclamation."]}))?
                + "\n",
        )?;
        if !unchanged {
            return fail("source changed during benchmark");
        }
        println!("Disposable APFS measurements: {}", output.display());
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn flush(dir: &Path) -> Result<()> {
        for item in std::fs::read_dir(dir)? {
            std::fs::File::open(item?.path())?.sync_all()?;
        }
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let kind = args.first().map(String::as_str).unwrap_or("incremental");
    match kind {
        "core-sdk" => crate::core_sdk::run(&args[1..]),
        "planning-evidence" => crate::benchmark_docs::planning_evidence(&args[1..]),
        "incremental-docs" | "adaptive-docs" | "telemetry-docs" | "micro-docs" => {
            crate::benchmark_docs::run(kind, &args[1..])
        }
        "trust" | "apfs-volume" => {
            #[cfg(target_os = "macos")]
            {
                let output = std::path::Path::new(
                    option(args, "--output").ok_or("benchmark requires --output")?,
                );
                if kind == "trust" {
                    native::trust(output)
                } else {
                    native::volume(output)
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                fail("native benchmarks require macOS and APFS")
            }
        }
        "incremental" | "index" | "content-plan" => {
            let example = match kind {
                "incremental" => "bench_incremental",
                "index" => "bench_index",
                _ => "bench_content_plan",
            };
            crate::util::run(
                "cargo",
                &[
                    "run",
                    "--release",
                    "--locked",
                    "-p",
                    "veliqo",
                    "--example",
                    example,
                ],
            )
        }
        "safety" | "planning" => crate::engineering::benchmark(&[kind.into()]),
        _ => fail(format!("unknown benchmark: {kind}")),
    }
}
