use crate::{Result, util::*};
use regex::bytes::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

const CRATES: &[&str] = &[
    "domain",
    "core",
    "policy",
    "engine",
    "apfs",
    "persistence",
    "system",
    "cli",
    "veliqo",
];
const ROOT_FILES: &[&str] = &[
    ".gitignore",
    ".gitattributes",
    ".markdownlint-cli2.jsonc",
    "Cargo.toml",
    "Cargo.lock",
    "LICENSE",
    "README.md",
    "CHANGELOG.md",
    "ROADMAP.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
    "TRUST.md",
    "INVARIANTS.md",
    "RELEASE_READINESS.md",
    "RELEASE_EVIDENCE.json",
    "Makefile.toml",
    "justfile",
    "deny.toml",
    "dependency-exceptions.toml",
    "dist-workspace.toml",
    "rust-toolchain.toml",
    ".cargo/config.toml",
    ".config/nextest.toml",
    ".github/dependabot.yml",
    ".github/actionlint.yaml",
    ".github/pull_request_template.md",
    "xtask/Cargo.toml",
    "release/evidence.json",
];

pub fn public(name: &str) -> bool {
    let path = Path::new(name);
    if name.contains('\\')
        || name.contains(':')
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return false;
    }
    let parts: Vec<_> = name.split('/').collect();
    if parts.iter().any(|p| {
        matches!(
            *p,
            ".publication"
                | ".agents"
                | ".codex"
                | ".git"
                | "target"
                | "node_modules"
                | "AGENTS.md"
                | "CLAUDE.md"
                | "__pycache__"
        )
    }) {
        return false;
    }
    if ROOT_FILES.contains(&name) {
        return true;
    }
    let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("");
    match parts.as_slice() {
        [".github", "workflows" | "ISSUE_TEMPLATE", _] => matches!(ext, "yml" | "yaml"),
        [".github", "actions", _, _] => matches!(ext, "yml" | "yaml"),
        ["crates", krate, file] => {
            CRATES.contains(krate)
                && matches!(*file, "Cargo.toml" | "README.md" | "LICENSE" | "build.rs")
        }
        ["crates", krate, dir, ..] => {
            CRATES.contains(krate)
                && matches!(
                    *dir,
                    "src" | "tests" | "examples" | "benches" | "test_support" | "sql" | "docs"
                )
                && matches!(
                    ext,
                    "rs" | "toml"
                        | "md"
                        | "json"
                        | "sql"
                        | "c"
                        | "m"
                        | "h"
                        | "proptest-regressions"
                )
        }
        ["xtask", "src", ..] => ext == "rs",
        ["xtask", "tests", "golden", _] => ext == "json",
        ["xtask", "tests", ..] => ext == "rs",
        ["veliqo-brand", file] => matches!(
            *file,
            "README.md"
                | "brand-preview.svg"
                | "favicon.svg"
                | "github-avatar.svg"
                | "horizontal-black.svg"
                | "horizontal-dark.svg"
                | "horizontal-light.svg"
                | "horizontal-white.svg"
                | "stacked-black.svg"
                | "stacked-dark.svg"
                | "stacked-light.svg"
                | "stacked-white.svg"
                | "symbol-black.svg"
                | "symbol-dark.svg"
                | "symbol-light.svg"
                | "symbol-white.svg"
                | "wordmark-black.svg"
                | "wordmark-dark.svg"
                | "wordmark-light.svg"
                | "wordmark-white.svg"
        ),
        ["docs", "metrics", file] => matches!(
            *file,
            "incremental.json"
                | "adaptive.json"
                | "adaptive-billion.json"
                | "telemetry.json"
                | "micro.json"
        ),
        ["docs", "mission", file] => {
            matches!(ext, "md" | "svg" | "mmd")
                || matches!(
                    *file,
                    "core-sdk-benchmarks.json"
                        | "core-sdk-native-benchmarks.json"
                        | "core-sdk-resource-benchmarks.json"
                        | "scan-workloads.json"
                        | "budgets.json"
                        | "forecast.json"
                        | "chunking.txt"
                        | "native-access.txt"
                        | "working-list-sources.sha256"
                )
        }
        ["docs", "theme", _] => ext == "css",
        ["docs", ..] => matches!(ext, "md" | "svg" | "mmd"),
        ["config", ..] => ext == "toml",
        ["scripts", ..] => matches!(ext, "sh" | "cjs"),
        ["fuzz", "corpus", ..] => matches!(
            name,
            "fuzz/corpus/policy/default.toml"
                | "fuzz/corpus/journal/started.json"
                | "fuzz/corpus/journal_recovery/started.json"
        ),
        ["fuzz", "fuzz_targets", _] => ext == "rs",
        ["fuzz", _] => matches!(
            name,
            "fuzz/Cargo.toml" | "fuzz/Cargo.lock" | "fuzz/.gitignore"
        ),
        ["verification", "tla", _] => matches!(ext, "tla" | "cfg"),
        ["verification", "verus", _] => ext == "rs",
        ["verification", file] => {
            matches!(
                *file,
                "vce-01.2.json"
                    | "vce-01.3-benchmark.json"
                    | "vce-01.3-mutations.json"
                    | "core-sdk.toml"
                    | "core-sdk-missions.toml"
                    | "core-sdk.md"
                    | "vce-01.3-source-manifest.json"
            )
        }
        _ => false,
    }
}

/// Tracked in the public repository but deliberately never included in
/// release archives: agent tooling and superseded verification history.
/// Repository contents and crate-archive contents are different sets;
/// every tracked file must belong to exactly one of them.
pub fn internal(name: &str) -> bool {
    let parts: Vec<_> = name.split('/').collect();
    parts
        .iter()
        .any(|p| matches!(*p, ".agents" | ".codex" | "AGENTS.md" | "CLAUDE.md"))
        || (parts.first() == Some(&"verification") && parts.get(1) == Some(&"history"))
}

/// Open each component relative to a descriptor and reject symlinks, including races.
#[cfg(unix)]
pub fn read_at(root: &Path, name: &str) -> Result<(Vec<u8>, u32)> {
    use std::ffi::CString;
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::MetadataExt;
    if name.contains('\\')
        || Path::new(name)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        || name.is_empty()
    {
        return fail("invalid relative path");
    }
    let root = CString::new(root.as_os_str().as_encoded_bytes())?;
    let fd = unsafe {
        libc::open(
            root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let parts: Vec<_> = name.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        let part = CString::new(*part)?;
        let flags = libc::O_RDONLY
            | libc::O_NOFOLLOW
            | libc::O_CLOEXEC
            | if i + 1 == parts.len() {
                libc::O_NONBLOCK
            } else {
                libc::O_DIRECTORY
            };
        let next = unsafe { libc::openat(fd.as_raw_fd(), part.as_ptr(), flags) };
        if next < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        fd = unsafe { OwnedFd::from_raw_fd(next) };
    }
    let mut file = std::fs::File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 64 * 1024 * 1024 {
        return fail("not a bounded regular file");
    }
    let mut data = Vec::new();
    (&mut file)
        .take(64 * 1024 * 1024 + 1)
        .read_to_end(&mut data)?;
    let after = file.metadata()?;
    if data.len() > 64 * 1024 * 1024
        || meta.dev() != after.dev()
        || meta.ino() != after.ino()
        || meta.len() != after.len()
        || meta.mtime() != after.mtime()
        || meta.mtime_nsec() != after.mtime_nsec()
        || meta.ctime() != after.ctime()
        || meta.ctime_nsec() != after.ctime_nsec()
    {
        return fail("file changed while reading");
    }
    Ok((
        data,
        if meta.mode() & 0o111 != 0 {
            0o100755
        } else {
            0o100644
        },
    ))
}

#[cfg(not(unix))]
pub fn read_at(_: &Path, _: &str) -> Result<(Vec<u8>, u32)> {
    fail("descriptor based publication reads require Unix")
}

pub fn names() -> Result<BTreeSet<String>> {
    if root().join(".release-candidate").is_file() {
        verify_snapshot(&root())?;
        let manifest: Manifest =
            serde_json::from_slice(&std::fs::read(root().join("RELEASE_MANIFEST.json"))?)?;
        return Ok(manifest.files.into_iter().map(|file| file.path).collect());
    }
    let data = output(
        "git",
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    let mut names = BTreeSet::new();
    for raw in data.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let name = std::str::from_utf8(raw)?;
        match std::fs::symlink_metadata(root().join(name)) {
            Ok(_) => {
                names.insert(name.to_owned());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(names)
}

fn patterns() -> Vec<(&'static str, Regex)> {
    [
        (
            "private key",
            r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----",
        ),
        (
            "GitHub token",
            r"\b(?:gh[pousr]_|github_pat_)[A-Za-z0-9_]{20,}",
        ),
        ("cloud access key", r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b"),
        (
            "credential URL",
            r"[a-zA-Z][a-zA-Z0-9+.-]*://[^/\s:@]+:[^/\s@]+@",
        ),
        ("personal path", r"/(?:Users|home)/[A-Za-z0-9_.-]+(?:/|\b)"),
        (
            "internal endpoint",
            r"(?i)https?://(?:[A-Za-z0-9-]+\.)+(?:internal|corp|local)\b",
        ),
        (
            "email address",
            r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b",
        ),
    ]
    .into_iter()
    .map(|(name, re)| (name, Regex::new(re).expect("constant pattern")))
    .collect()
}

pub fn inspect(name: &str, data: &[u8]) -> Vec<String> {
    if data.contains(&0) || std::str::from_utf8(data).is_err() {
        return vec!["non-text content".into()];
    }
    patterns()
        .into_iter()
        .filter_map(|(category, re)| {
            let found = re.find_iter(data).any(|m| {
                !(name == "crates/policy/src/lib.rs"
                    && category == "personal path"
                    && m.as_bytes() == [b"/Users/".as_slice(), b"example/"].concat())
            });
            found.then(|| category.to_owned())
        })
        .collect()
}

/// Scan binary artifacts too; unlike source files they can contain NUL and non UTF-8 bytes.
pub fn sensitive(data: &[u8]) -> Vec<String> {
    patterns()
        .into_iter()
        .filter_map(|(category, re)| {
            let found = re.find_iter(data).any(|matched| {
                category != "personal path" || !cargo_dist_example_path(data, matched.start())
            });
            found.then(|| category.to_owned())
        })
        .collect()
}

fn cargo_dist_example_path(data: &[u8], start: usize) -> bool {
    let line_start = data[..start]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    let line_end = data[start..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(data.len(), |index| start + index);
    let example = [
        b"# * early-bound: export PATH=\"/home/".as_slice(),
        b"myuser/.myapp:$PATH\"",
    ]
    .concat();
    data[line_start..line_end].ends_with(&example)
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) path: String,
    pub(crate) mode: String,
    pub(crate) bytes: usize,
    pub(crate) sha256: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    schema: u32,
    release: String,
    policy: String,
    file_count: usize,
    bytes: usize,
    source_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    files: Vec<Entry>,
    excluded: Vec<serde_json::Value>,
    note: String,
}

fn digest(files: &[Entry]) -> String {
    let mut h = Sha256::new();
    for item in files {
        h.update(format!("{} {} {}\n", item.mode, item.sha256, item.path));
    }
    hex(&h.finalize())
}

fn validate_index_snapshot(
    indexed: &BTreeMap<String, (String, String, usize)>,
    generated: &BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    if generated.is_empty() {
        return Ok(());
    }
    let data = generated
        .get("RELEASE_MANIFEST.json")
        .ok_or("indexed snapshot lacks a manifest")?;
    let mut manifest: Manifest = serde_json::from_slice(data)?;
    manifest.files.sort_by(|a, b| a.path.cmp(&b.path));
    let marker = generated
        .get(".release-candidate")
        .ok_or("indexed snapshot lacks a marker")?;
    let expected_marker = match manifest.schema {
        1 => format!("{}\n", manifest.source_sha256),
        2 => format!("{}\n{}\n", manifest.source_sha256, sha256(data)),
        _ => return fail("unsupported manifest schema"),
    };
    if manifest.file_count != manifest.files.len()
        || manifest.bytes != manifest.files.iter().map(|f| f.bytes).sum::<usize>()
        || manifest.files.len() != indexed.len()
        || digest(&manifest.files) != manifest.source_sha256
        || marker != expected_marker.as_bytes()
        || generated
            .get(".release-lock")
            .is_some_and(|lock| !lock.is_empty())
    {
        return fail("indexed snapshot metadata differs from its manifest");
    }
    let mut seen = BTreeSet::new();
    for file in &manifest.files {
        if !public(&file.path)
            || !seen.insert(&file.path)
            || indexed.get(&file.path)
                != Some(&(file.mode.clone(), file.sha256.clone(), file.bytes))
        {
            return fail(format!("indexed snapshot differs: {}", file.path));
        }
    }
    Ok(())
}

pub(crate) fn collect() -> Result<(Vec<Entry>, Vec<serde_json::Value>)> {
    let mut files = Vec::new();
    let mut excluded = Vec::new();
    for name in names()? {
        if matches!(
            name.as_str(),
            "RELEASE_READINESS.md" | "RELEASE_EVIDENCE.json"
        ) {
            excluded.push(serde_json::json!({"path": name, "classification": "GENERATED"}));
            continue;
        }
        if !public(&name) {
            excluded.push(serde_json::json!({"path": name, "classification": "EXCLUDED"}));
            continue;
        }
        let (data, mode) = read_at(&root(), &name)?;
        let findings = inspect(&name, &data);
        if !findings.is_empty() {
            return fail(format!("{name}: requires review ({})", findings.join(", ")));
        }
        files.push(Entry {
            path: name,
            mode: format!("{mode:o}"),
            bytes: data.len(),
            sha256: sha256(&data),
        });
    }
    Ok((files, excluded))
}

/// When running inside a sealed candidate snapshot, return the manifest
/// source digest and the hash of the manifest bytes themselves. Evidence
/// captured there binds to those values, not to a recomputed worktree
/// digest, so a record can never claim a different source than the seal.
pub fn manifest_binding() -> Result<Option<(String, String)>> {
    manifest_binding_at(&root())
}

pub fn manifest_binding_at(root: &Path) -> Result<Option<(String, String)>> {
    if !root.join(".release-candidate").is_file() {
        return Ok(None);
    }
    verify_snapshot(root)?;
    let (bytes, _) = read_at(root, "RELEASE_MANIFEST.json")?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    Ok(Some((manifest.source_sha256, sha256(&bytes))))
}

pub fn source_digest() -> Result<String> {
    let mut h = Sha256::new();
    for name in names()?.into_iter().filter(|n| {
        public(n) && !matches!(n.as_str(), "RELEASE_READINESS.md" | "RELEASE_EVIDENCE.json")
    }) {
        let (data, _) = read_at(&root(), &name)?;
        h.update((name.len() as u64).to_be_bytes());
        h.update(name.as_bytes());
        h.update(b"F");
        h.update((data.len() as u64).to_be_bytes());
        h.update(data);
    }
    Ok(hex(&h.finalize()))
}

pub fn verify_snapshot(path: &Path) -> Result<()> {
    let (manifest_bytes, _) = read_at(path, "RELEASE_MANIFEST.json")?;
    let mut manifest: Manifest = serde_json::from_slice(&manifest_bytes)?;
    if !matches!(manifest.schema, 1 | 2) {
        return fail("unsupported manifest schema");
    }
    manifest.files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut seen = BTreeSet::new();
    for item in &manifest.files {
        if !seen.insert(&item.path) {
            return fail("duplicate manifest path");
        }
        let (data, mode) = read_at(path, &item.path)?;
        if sha256(&data) != item.sha256
            || format!("{mode:o}") != item.mode
            || data.len() != item.bytes
        {
            return fail(format!("snapshot differs: {}", item.path));
        }
    }
    let actual = walk_files(path, path)?;
    let expected: BTreeSet<_> = seen.iter().map(|s| (*s).clone()).collect();
    let actual: BTreeSet<_> = actual
        .into_iter()
        .filter(|s| {
            !matches!(
                s.as_str(),
                "RELEASE_MANIFEST.json" | ".release-candidate" | ".release-lock"
            )
        })
        .filter(|s| {
            !matches!(s.as_str(), "RELEASE_READINESS.md" | "RELEASE_EVIDENCE.json")
                || expected.contains(s)
        })
        .collect();
    if actual != expected {
        return fail("snapshot file set differs from manifest");
    }
    let hash = digest(&manifest.files);
    let (marker, _) = read_at(path, ".release-candidate")?;
    let lines: Vec<_> = std::str::from_utf8(&marker)?.lines().collect();
    // Older candidates use one line. New ones also bind manifest metadata.
    let marker_valid = match lines.as_slice() {
        [source] if manifest.schema == 1 => *source == hash,
        [source, manifest_hash] if manifest.schema == 2 => {
            *source == hash && *manifest_hash == sha256(&manifest_bytes)
        }
        _ => false,
    };
    if hash != manifest.source_sha256 || !marker_valid {
        return fail("snapshot digest mismatch");
    }
    println!("Verified {} files; source {}", manifest.files.len(), hash);
    Ok(())
}

/// Copy a verified candidate into a private, writable mutation workspace.
pub fn copy_for_mutation(source: &Path, destination: &Path) -> Result<()> {
    verify_snapshot(source)?;
    if std::fs::read_dir(destination)?.next().is_some() {
        return fail("mutation workspace must be empty");
    }
    let (bytes, _) = read_at(source, "RELEASE_MANIFEST.json")?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    for item in manifest.files {
        let (data, mode) = read_at(source, &item.path)?;
        if sha256(&data) != item.sha256 || format!("{mode:o}") != item.mode {
            return fail("candidate changed while copying for mutation");
        }
        let path = destination.join(item.path);
        std::fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
        std::fs::write(&path, data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let permissions = if mode == 0o100755 { 0o755 } else { 0o644 };
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(permissions))?;
        }
    }
    verify_snapshot(source)
}

fn walk_files(root: &Path, dir: &Path) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return fail("symlink in snapshot");
        }
        if kind.is_dir() {
            if entry.file_name() == ".git" {
                return fail("nested Git repository in snapshot");
            }
            if matches!(
                entry.file_name().to_str(),
                Some(
                    "target"
                        | "node_modules"
                        | "__pycache__"
                        | ".ruff_cache"
                        | ".venv"
                        | "coverage"
                )
            ) {
                continue;
            }
            out.extend(walk_files(root, &path)?);
        } else if kind.is_file() {
            out.insert(
                path.strip_prefix(root)?
                    .to_str()
                    .ok_or("non-UTF8 path")?
                    .replace('\\', "/"),
            );
        } else {
            return fail("special file in snapshot");
        }
    }
    Ok(out)
}

fn build(path: &Path) -> Result<()> {
    // Candidate output is confined to a new child of .publication.
    if path.parent() != Some(Path::new(".publication")) || path.file_name().is_none() {
        return fail("output must be a new direct child of .publication");
    }
    let base = Path::new(".publication");
    if !base.is_dir() || std::fs::symlink_metadata(base)?.file_type().is_symlink() {
        return fail(".publication must be a real directory");
    }
    let (files, _) = collect()?;
    let source = digest(&files);
    std::fs::create_dir(path)?;
    for item in &files {
        let (data, mode) = read_at(&root(), &item.path)?;
        if sha256(&data) != item.sha256 || format!("{mode:o}") != item.mode {
            return fail("source changed during snapshot");
        }
        let dest = path.join(&item.path);
        std::fs::create_dir_all(dest.parent().ok_or("missing parent")?)?;
        std::fs::write(&dest, data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    let manifest = Manifest {
        schema: 2,
        release: "v0.0.1".into(),
        policy: "xtask/src/publication.rs".into(),
        file_count: files.len(),
        bytes: files.iter().map(|f| f.bytes).sum(),
        source_sha256: source.clone(),
        revision: Some(git_revision()?),
        files,
        excluded: Vec::new(),
        note: "Only allowlisted files are copied; private working files are excluded.".into(),
    };
    let manifest = serde_json::to_string_pretty(&manifest)? + "\n";
    write(path.join("RELEASE_MANIFEST.json"), &manifest)?;
    write(
        path.join(".release-candidate"),
        format!("{source}\n{}\n", sha256(manifest.as_bytes())),
    )?;
    write(path.join(".release-lock"), "")?;
    verify_snapshot(path)
}

pub fn candidate_digest() -> Result<String> {
    let (files, _) = collect()?;
    Ok(digest(&files))
}

fn candidate_path(path: &Path) -> Result<std::path::PathBuf> {
    let base = root().join(".publication");
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        root().join(path)
    };
    if path.parent() != Some(base.as_path())
        || path.file_name().is_none()
        || std::fs::symlink_metadata(&base)?.file_type().is_symlink()
        || std::fs::symlink_metadata(&path)?.file_type().is_symlink()
    {
        return fail("candidate must be a real direct child of .publication");
    }
    Ok(path)
}

#[cfg(unix)]
fn lock(path: &Path, exclusive: bool) -> Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path.join(".release-lock"))?;
    if !file.metadata()?.is_file() {
        return fail("invalid candidate lock");
    }
    let flags = if exclusive {
        libc::LOCK_EX
    } else {
        libc::LOCK_SH
    };
    if unsafe { libc::flock(file.as_raw_fd(), flags | libc::LOCK_NB) } != 0 {
        return fail("release candidate is locked");
    }
    Ok(file)
}

#[cfg(not(unix))]
fn lock(_: &Path, _: bool) -> Result<std::fs::File> {
    fail("candidate locks require Unix")
}

fn snapshot_digest(path: &Path) -> Result<String> {
    verify_snapshot(path)?;
    let (data, _) = read_at(path, "RELEASE_MANIFEST.json")?;
    let manifest: Manifest = serde_json::from_slice(&data)?;
    Ok(manifest.source_sha256)
}

fn environment(snapshot: &Path) -> serde_json::Value {
    let version = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .current_dir(snapshot)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let filesystem = if cfg!(target_os = "macos") {
        version("df", &["-P", "."])
            .and_then(|df| {
                df.lines()
                    .last()?
                    .split_whitespace()
                    .next()
                    .map(str::to_owned)
            })
            .and_then(|device| version("diskutil", &["info", "-plist", &device]))
            .and_then(|plist| {
                plist
                    .split_once("<key>FilesystemType</key>")
                    .and_then(|(_, rest)| rest.split_once("<string>"))
                    .and_then(|(_, rest)| rest.split_once("</string>"))
                    .map(|(value, _)| value.to_owned())
            })
    } else {
        version("stat", &["-f", "-c", "%T", "."])
    };
    serde_json::json!({
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "filesystem": filesystem, "rustc": version("rustc", &["-vV"]),
        "cargo": version("cargo", &["-V"]),
        "msrv_rustc": version("rustc", &["+1.91.0", "--version"])
    })
}

fn public_log(bytes: &[u8], workspace: &Path, home: Option<&Path>, temp: &Path) -> Vec<u8> {
    let mut log = bytes.to_vec();
    for (path, label) in [
        (Some(workspace), "$WORKSPACE"),
        (home, "$HOME"),
        (Some(temp), "$TEMP"),
    ] {
        if let Some(path) = path.filter(|p| !p.as_os_str().is_empty()) {
            let pattern =
                regex::bytes::Regex::new(&regex::escape(&path.to_string_lossy())).unwrap();
            log = pattern
                .replace_all(&log, |_: &regex::bytes::Captures<'_>| label.as_bytes())
                .into_owned();
        }
    }
    let temporary = regex::bytes::Regex::new(r#"/(?:private/)?var/folders/[^\s"'<>:]+"#).unwrap();
    temporary
        .replace_all(&log, b"$$TEMP".as_slice())
        .into_owned()
}

fn execute(args: &[String]) -> Result<()> {
    let snapshot = candidate_path(Path::new(
        option(args, "--snapshot").ok_or("run requires --snapshot")?,
    ))?;
    let logs = Path::new(option(args, "--log-dir").ok_or("run requires --log-dir")?);
    let split = args
        .iter()
        .position(|a| a == "--")
        .ok_or("run requires NAME -- command")?;
    let name = args.get(split.wrapping_sub(1)).ok_or("missing job name")?;
    let command = &args[split + 1..];
    if name.is_empty()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        || command.is_empty()
    {
        return fail("invalid job name or missing command");
    }
    let _lock = lock(&snapshot, false)?;
    let before = snapshot_digest(&snapshot)?;
    let manifest_before = sha256(&read_at(&snapshot, "RELEASE_MANIFEST.json")?.0);
    let manifest = json(snapshot.join("RELEASE_MANIFEST.json"))?;
    let revision = manifest["revision"]
        .as_str()
        .filter(|value| value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("candidate has no valid Git revision")?
        .to_owned();
    let environment = environment(&snapshot);
    // Every gate owns its runtime state. Concurrent tests must never compete
    // for the user's optimizer lock or write to the user's cache.
    let state = tempfile::tempdir()?;
    let started = std::time::Instant::now();
    let result = std::process::Command::new(&command[0])
        .args(&command[1..])
        .current_dir(&snapshot)
        .env(
            "CARGO_TARGET_DIR",
            root().join("target/candidate-validation"),
        )
        .env("VELIQO_CACHE_DIR", state.path().join("cache"))
        .output();
    let (code, raw_log) = match result {
        Ok(o) => {
            let mut bytes = o.stdout;
            bytes.extend_from_slice(&o.stderr);
            (o.status.code().unwrap_or(1), bytes)
        }
        Err(e) => (127, format!("{e}\n").into_bytes()),
    };
    let raw_hash = sha256(&raw_log);
    let raw_dir = root().join("target/candidate-validation/raw-logs");
    std::fs::create_dir_all(&raw_dir)?;
    let raw_path = raw_dir.join(format!("{raw_hash}.log"));
    if !raw_path.exists() {
        write(&raw_path, &raw_log)?;
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let log = public_log(&raw_log, &root(), home.as_deref(), &std::env::temp_dir());
    let after = snapshot_digest(&snapshot)?;
    let manifest_unchanged =
        manifest_before == sha256(&read_at(&snapshot, "RELEASE_MANIFEST.json")?.0);
    let expected = if option(args, "--expect-failure") == Some(name.as_str()) {
        1
    } else {
        0
    };
    let artifact = option(args, "--artifact").and_then(|path| {
        std::fs::read(path)
            .ok()
            .map(|bytes| serde_json::json!({"path": path, "sha256": sha256(&bytes)}))
    });
    let passed = code == expected
        && before == after
        && manifest_unchanged
        && (option(args, "--artifact").is_none() || artifact.is_some());
    let log_path = logs.join(format!("{name}.log"));
    write(&log_path, &log)?;
    let result = serde_json::json!({"name": name, "command": command, "exit_code": code, "expected_exit_code": expected,
        "revision": revision, "environment": environment, "artifact": artifact,
        "status": if passed { "pass" } else { "fail" }, "elapsed_seconds": (started.elapsed().as_secs_f64()*100.0).round()/100.0,
        "source_sha256": before, "source_unchanged": before == after && manifest_unchanged,
        "manifest_sha256": manifest_before, "log_sha256": sha256(&log),
        "raw_log_sha256": raw_hash});
    if let Some(output) = option(args, "--output") {
        write(
            output,
            serde_json::to_string_pretty(&serde_json::json!({
                "snapshot": option(args, "--snapshot"), "source_sha256": before, "results": [result]
            }))? + "\n",
        )?;
    }
    println!(
        "{name}: {} (exit {code}; digest unchanged: {})",
        if passed { "pass" } else { "fail" },
        before == after
    );
    if !passed {
        return fail("candidate verification failed");
    }
    Ok(())
}

#[cfg(unix)]
fn chmod_at(root: &Path, name: &str, mode: libc::mode_t) -> Result<()> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::OpenOptionsExt;
    if name.is_empty()
        || Path::new(name)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return fail("invalid candidate path");
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)?;
    let mut fd: OwnedFd = file.into();
    let parts: Vec<_> = name.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        let part = CString::new(*part)?;
        let flags = libc::O_RDONLY
            | libc::O_NOFOLLOW
            | libc::O_CLOEXEC
            | if i + 1 == parts.len() {
                libc::O_NONBLOCK
            } else {
                libc::O_DIRECTORY
            };
        let next = unsafe { libc::openat(fd.as_raw_fd(), part.as_ptr(), flags) };
        if next < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        fd = unsafe { OwnedFd::from_raw_fd(next) };
    }
    let file = std::fs::File::from(fd);
    if !file.metadata()?.is_file() {
        return fail("candidate entry is not a regular file");
    }
    if unsafe { libc::fchmod(std::os::fd::AsRawFd::as_raw_fd(&file), mode) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn chmod_at(_: &Path, _: &str, _: u32) -> Result<()> {
    fail("candidate sealing requires Unix")
}

fn seal(path: &Path) -> Result<()> {
    let path = candidate_path(path)?;
    let _lock = lock(&path, true)?;
    verify_snapshot(&path)?;
    let (bytes, _) = read_at(&path, "RELEASE_MANIFEST.json")?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    for item in &manifest.files {
        chmod_at(
            &path,
            &item.path,
            if item.mode == "100755" { 0o555 } else { 0o444 },
        )?;
    }
    chmod_at(&path, ".release-candidate", 0o444)?;
    chmod_at(&path, "RELEASE_MANIFEST.json", 0o444)?;
    println!("Sealed {} files at {}", manifest.file_count, path.display());
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str).unwrap_or("check") {
        "digest" => {
            println!("{}", source_digest()?);
            Ok(())
        }
        "plan" => crate::publication_plan::run(&args[1..]),
        "check" => {
            let (files, excluded) = collect()?;
            println!(
                "Publication selection: {} approved, {} excluded",
                files.len(),
                excluded.len()
            );
            Ok(())
        }
        "check-index" => {
            let raw = output("git", &["ls-files", "--stage", "-z"])?;
            let mut count = 0;
            let mut internal_count = 0;
            let mut problems = Vec::new();
            let mut indexed = BTreeMap::new();
            let mut generated = BTreeMap::new();
            for record in raw.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
                let record = std::str::from_utf8(record)?;
                let (header, name) = record.split_once('\t').ok_or("invalid index entry")?;
                let fields: Vec<_> = header.split_whitespace().collect();
                let metadata = matches!(
                    name,
                    "RELEASE_MANIFEST.json" | ".release-candidate" | ".release-lock"
                );
                let regular = fields.len() == 3
                    && matches!(fields[0], "100644" | "100755")
                    && fields[2] == "0";
                if !regular
                    || !(public(name) || internal(name) || metadata && fields[0] == "100644")
                {
                    problems.push(format!("{name}: unclassified index entry"));
                    continue;
                }
                if internal(name) && !metadata {
                    internal_count += 1;
                    count += 1;
                    continue;
                }
                let blob = output("git", &["cat-file", "blob", fields[1]])?.stdout;
                let findings = inspect(name, &blob);
                if !findings.is_empty() {
                    problems.push(format!("{name}: review {}", findings.join(", ")));
                }
                if metadata {
                    generated.insert(name.to_owned(), blob);
                } else {
                    indexed.insert(
                        name.to_owned(),
                        (fields[0].to_owned(), sha256(&blob), blob.len()),
                    );
                }
                count += 1;
            }
            if !problems.is_empty() {
                for problem in &problems {
                    eprintln!("{problem}");
                }
                return fail(format!("{} index entries require review", problems.len()));
            }
            if count == 0 {
                return fail("empty index");
            }
            validate_index_snapshot(&indexed, &generated)?;
            println!(
                "Checked {count} index entries ({internal_count} internal, excluded from publication)"
            );
            Ok(())
        }
        "build" => build(Path::new(
            option(args, "--output")
                .or_else(|| args.get(1).map(String::as_str))
                .ok_or("publication build requires .publication/NAME")?,
        )),
        "run" => execute(&args[1..]),
        "seal" => seal(Path::new(
            option(args, "--snapshot")
                .or_else(|| args.get(1).map(String::as_str))
                .ok_or("seal requires a snapshot")?,
        )),
        "verify" => verify_snapshot(Path::new(
            option(args, "--snapshot")
                .or_else(|| args.get(1).map(String::as_str))
                .ok_or("publication verify requires snapshot path")?,
        )),
        "check-source" => {
            let path = Path::new(
                option(args, "--snapshot")
                    .or_else(|| args.get(1).map(String::as_str))
                    .ok_or("publication check-source requires snapshot path")?,
            );
            verify_snapshot(path)?;
            let (data, _) = read_at(path, "RELEASE_MANIFEST.json")?;
            let manifest: Manifest = serde_json::from_slice(&data)?;
            if candidate_digest()? != manifest.source_sha256 {
                return fail("candidate differs from current public selection");
            }
            Ok(())
        }
        other => fail(format!("unknown publication command: {other}")),
    }
}

#[cfg(test)]
#[path = "publication_tests.rs"]
mod tests;
