use crate::Result;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct ChildExit(pub u8);
impl std::fmt::Display for ChildExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "command exited with status {}", self.0)
    }
}
impl std::error::Error for ChildExit {}

pub fn forward_status(status: std::process::ExitStatus) -> Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(ChildExit(
            status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .unwrap_or(1),
        )
        .into())
    }
}

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask has a workspace parent")
        .to_owned()
}

pub fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(std::io::Error::other(message.into()).into())
}

pub fn output(program: &str, args: &[&str]) -> Result<Output> {
    let output = Command::new(program).args(args).output()?;
    if !output.status.success() {
        return fail(format!(
            "{program} {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(output)
}

pub fn text(program: &str, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(output(program, args)?.stdout)?)
}

pub fn run(program: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(program).args(args).status()?;
    if !status.success() {
        return fail(format!("{program} {args:?} failed ({status})"));
    }
    Ok(())
}

// File-backed output avoids pipe deadlocks; stop on timeout or excessive output.
pub fn bounded(command: &mut Command, seconds: u64) -> Result<(bool, String)> {
    let dir = tempfile::tempdir()?;
    let out = dir.path().join("stdout");
    let err = dir.path().join("stderr");
    command
        .stdout(Stdio::from(std::fs::File::create(&out)?))
        .stderr(Stdio::from(std::fs::File::create(&err)?))
        .stdin(Stdio::null());
    let mut child = command.spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            let mut output = String::new();
            std::fs::File::open(&out)?
                .take(1_048_576)
                .read_to_string(&mut output)?;
            return Ok((status.success(), output));
        }
        if start.elapsed() >= Duration::from_secs(seconds)
            || std::fs::metadata(&out)?.len() + std::fs::metadata(&err)?.len() > 1_048_576
        {
            let _ = child.kill();
            let _ = child.wait();
            return fail("local command exceeded its time or output budget");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        result.push(DIGITS[usize::from(byte >> 4)] as char);
        result.push(DIGITS[usize::from(byte & 15)] as char);
    }
    result
}

pub fn json(path: impl AsRef<Path>) -> Result<serde_json::Value> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

pub fn write(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    // Replace atomically so an interrupted generation cannot leave a partial record.
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    std::io::Write::write_all(&mut tmp, data.as_ref())?;
    tmp.persist(path)?;
    Ok(())
}

pub fn option<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == key).map(|w| w[1].as_str())
}

pub fn has(args: &[String], key: &str) -> bool {
    args.iter().any(|a| a == key)
}

pub fn metadata() -> Result<serde_json::Value> {
    Ok(serde_json::from_str(&text(
        "cargo",
        &[
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--all-features",
        ],
    )?)?)
}

pub fn git_revision() -> Result<String> {
    if root().join(".release-candidate").is_file() {
        let manifest = json(root().join("RELEASE_MANIFEST.json"))?;
        return Ok(manifest["revision"]
            .as_str()
            .ok_or("snapshot has no recorded revision")?
            .to_owned());
    }
    Ok(text("git", &["rev-parse", "HEAD"])?.trim().to_owned())
}
