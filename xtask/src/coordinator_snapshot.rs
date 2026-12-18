//! Immutable, content checked inputs for coordinator jobs. Outputs live outside the source tree.

#![cfg_attr(not(unix), allow(unused_imports))]

use crate::{
    Result,
    util::{fail, sha256},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SnapshotIdentity {
    pub head: String,
    pub source_sha256: String,
    pub toolchain: String,
    pub host: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SnapshotManifest {
    pub schema: u32,
    pub identity: SnapshotIdentity,
    pub sources: Vec<String>,
    /// SHA-256 of each original file, relative to the workspace root.
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub workspace: PathBuf,
    pub target: PathBuf,
    pub manifest: SnapshotManifest,
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && !path.contains(':')
        && path
            .split('/')
            .all(|c| !matches!(c, "" | "." | ".." | ".git" | "target"))
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn sources_sorted(sources: &[String]) -> Result<Vec<String>> {
    if sources.iter().any(|s| !valid_path(s)) {
        return fail("invalid snapshot source path");
    }
    let mut result = sources.to_vec();
    result.sort();
    result.dedup();
    Ok(result)
}

/// Hash the current files in a worker's source tree without following links.
pub(crate) fn file_hashes(base: &Path, sources: &[String]) -> Result<BTreeMap<String, String>> {
    native::collect(base, &sources_sorted(sources)?, None)
}

/// Populate a newly created, empty linked checkout from a verified snapshot.
/// Existing files are never replaced. A failed checkout is retained for inspection.
#[cfg(unix)]
pub(crate) fn materialize(
    snapshot: &Snapshot,
    destination: &Path,
    digest: impl Fn(&Path, &[String]) -> Result<String>,
) -> Result<()> {
    verify(snapshot, &digest)?;
    if !destination.join(".git").is_file()
        || fs::read_dir(destination)?
            .any(|entry| entry.map_or(true, |entry| entry.file_name() != ".git"))
    {
        return fail("worktree must be a new empty linked checkout");
    }
    writable_copy(
        &snapshot.workspace,
        &snapshot.manifest.sources,
        destination,
        &snapshot.manifest.identity.source_sha256,
        &digest,
        true,
    )?;
    Ok(())
}

/// Create a writable, verified copy for tools that modify their input tree.
/// The destination must be empty, except for the linked checkout's .git file.
#[cfg(unix)]
pub(crate) fn writable_copy(
    base: &Path,
    sources: &[String],
    destination: &Path,
    expected: &str,
    digest: impl Fn(&Path, &[String]) -> Result<String>,
    linked: bool,
) -> Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    if fs::read_dir(destination)?
        .any(|entry| entry.map_or(true, |entry| !linked || entry.file_name() != ".git"))
        || (linked && !destination.join(".git").is_file())
    {
        return fail("copy destination must be empty");
    }
    if digest(base, sources)? != expected {
        return fail("copy source changed");
    }
    let files = native::collect(base, &sources_sorted(sources)?, Some(destination))?;
    if digest(base, sources)? != expected {
        return fail("copy source changed during copy");
    }
    for path in files.keys() {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(destination.join(path))?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return fail("worktree copy is not a regular file");
        }
        file.set_permissions(fs::Permissions::from_mode(
            metadata.permissions().mode() | 0o200,
        ))?;
    }
    if digest(destination, sources)? != expected {
        return fail("writable copy source digest mismatch");
    }
    Ok(())
}

#[cfg(unix)]
mod native {
    use super::*;
    use std::ffi::{CStr, CString, OsStr, OsString};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    fn open_at(parent: &File, name: &OsStr) -> io::Result<File> {
        let name = CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
        // All traversal is relative to already opened directories; never follow links.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }

    fn same(a: &fs::Metadata, b: &fs::Metadata) -> bool {
        a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.len() == b.len()
            && a.mtime() == b.mtime()
            && a.mtime_nsec() == b.mtime_nsec()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
    }

    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    unsafe fn errno() -> *mut libc::c_int {
        unsafe { libc::__error() }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe fn errno() -> *mut libc::c_int {
        unsafe { libc::__errno_location() }
    }

    fn names(dir: &File) -> io::Result<Vec<OsString>> {
        #[cfg(not(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "linux",
            target_os = "android"
        )))]
        return Err(io::ErrorKind::Unsupported.into());
        #[cfg(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "freebsd",
            target_os = "linux",
            target_os = "android"
        ))]
        {
            struct Directory(*mut libc::DIR);
            impl Drop for Directory {
                fn drop(&mut self) {
                    unsafe {
                        libc::closedir(self.0);
                    }
                }
            }
            let fd = unsafe { libc::dup(dir.as_raw_fd()) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let pointer = unsafe { libc::fdopendir(fd) };
            if pointer.is_null() {
                let error = io::Error::last_os_error();
                unsafe {
                    libc::close(fd);
                }
                return Err(error);
            }
            let dir = Directory(pointer);
            let mut result = Vec::new();
            loop {
                unsafe {
                    *errno() = 0;
                }
                let entry = unsafe { libc::readdir(dir.0) };
                if entry.is_null() {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(0) {
                        return Err(error);
                    }
                    break;
                }
                let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
                if !matches!(name, b"." | b".." | b".git" | b"target") {
                    result.push(OsString::from_vec(name.to_vec()));
                }
            }
            result.sort();
            Ok(result)
        }
    }

    fn visit(
        mut input: File,
        relative: &Path,
        destination: Option<&Path>,
        files: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        let before = input.metadata()?;
        let name = relative.to_str().ok_or("non UTF-8 snapshot path")?;
        if before.is_dir() {
            if let Some(dest) = destination {
                fs::create_dir_all(dest)?;
            }
            for child in names(&input)? {
                let child_input = open_at(&input, &child)?;
                let dest = destination.map(|d| d.join(&child));
                visit(child_input, &relative.join(&child), dest.as_deref(), files)?;
            }
        } else if before.is_file() {
            let mut output = if let Some(dest) = destination {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                Some(OpenOptions::new().write(true).create_new(true).open(dest)?)
            } else {
                None
            };
            let mut hash = Sha256::new();
            let mut buf = [0u8; 64 * 1024];
            loop {
                let count = input.read(&mut buf)?;
                if count == 0 {
                    break;
                }
                hash.update(&buf[..count]);
                if let Some(out) = &mut output {
                    out.write_all(&buf[..count])?;
                }
            }
            if let Some(out) = &mut output {
                out.set_permissions(fs::Permissions::from_mode((before.mode() & 0o777) & !0o222))?;
                out.sync_all()?;
            }
            files.insert(name.to_owned(), crate::util::hex(&hash.finalize()));
        } else {
            return fail(format!("unsupported snapshot source: {name}"));
        }
        if !same(&before, &input.metadata()?) {
            return fail(format!("source changed while copying: {name}"));
        }
        Ok(())
    }

    pub(super) fn collect(
        base: &Path,
        sources: &[String],
        destination: Option<&Path>,
    ) -> Result<BTreeMap<String, String>> {
        let root = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(base)?;
        let mut files = BTreeMap::new();
        for source in sources {
            // A parent already covers this entry. This avoids copying overlapping inputs twice.
            if sources.iter().any(|parent| {
                source
                    .strip_prefix(parent)
                    .is_some_and(|tail| tail.starts_with('/'))
            }) {
                continue;
            }
            let mut current = root.try_clone()?;
            let mut missing = false;
            for part in Path::new(source).components() {
                match open_at(&current, part.as_os_str()) {
                    Ok(next) => current = next,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        missing = true;
                        break;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            if !missing {
                let dest = destination.map(|d| d.join(source));
                visit(current, Path::new(source), dest.as_deref(), &mut files)?;
            }
        }
        Ok(files)
    }

    pub(super) fn lock(path: &Path) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(file)
    }

    pub(super) fn seal_dirs(path: &Path) -> Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                seal_dirs(&entry.path())?;
            }
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o555))?;
        Ok(())
    }

    pub(super) fn unseal_dirs(path: &Path) -> Result<()> {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                unseal_dirs(&entry.path())?;
            }
        }
        Ok(())
    }
}

#[cfg(not(unix))]
mod native {
    use super::*;
    pub(super) fn collect(
        _: &Path,
        _: &[String],
        _: Option<&Path>,
    ) -> Result<BTreeMap<String, String>> {
        fail("snapshot isolation requires Unix file handles")
    }
    pub(super) fn lock(_: &Path) -> Result<File> {
        fail("snapshot isolation requires Unix file locks")
    }
    pub(super) fn seal_dirs(_: &Path) -> Result<()> {
        fail("snapshot isolation requires Unix permissions")
    }
    pub(super) fn unseal_dirs(_: &Path) -> Result<()> {
        fail("snapshot isolation requires Unix permissions")
    }
}

fn git_head(base: &Path) -> Result<String> {
    let output = Command::new("git")
        .current_dir(base)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    if !output.status.success() {
        return fail("cannot read snapshot source revision");
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return fail(format!("not a snapshot directory: {}", path.display()));
    }
    Ok(())
}

/// Verify both the persisted manifest and the source bytes before and after a job.
pub(crate) fn verify(
    snapshot: &Snapshot,
    digest: impl Fn(&Path, &[String]) -> Result<String>,
) -> Result<()> {
    directory(&snapshot.workspace)?;
    directory(&snapshot.target)?;
    let manifest_path = snapshot
        .workspace
        .parent()
        .ok_or("invalid snapshot path")?
        .join("manifest.json");
    if !fs::symlink_metadata(&manifest_path)?.is_file() {
        return fail("invalid snapshot manifest");
    }
    let manifest: SnapshotManifest = serde_json::from_slice(&fs::read(manifest_path)?)?;
    if manifest != snapshot.manifest || manifest.schema != 1 {
        return fail("snapshot manifest changed");
    }
    let sources = sources_sorted(&manifest.sources)?;
    if sources != manifest.sources
        || digest(&snapshot.workspace, &sources)? != manifest.identity.source_sha256
        || native::collect(&snapshot.workspace, &sources, None)? != manifest.files
    {
        return fail("snapshot content does not match its manifest");
    }
    Ok(())
}

/// Copy a dirty checkout without changing it. The caller supplies the coordinator's source digest.
pub(crate) fn create(
    base: &Path,
    store: &Path,
    sources: &[String],
    identity: &SnapshotIdentity,
    digest: impl Fn(&Path, &[String]) -> Result<String>,
) -> Result<Snapshot> {
    create_inner(base, store, sources, identity, &digest, || git_head(base))
}

fn create_inner(
    base: &Path,
    store: &Path,
    sources: &[String],
    identity: &SnapshotIdentity,
    digest: &impl Fn(&Path, &[String]) -> Result<String>,
    head: impl Fn() -> Result<String>,
) -> Result<Snapshot> {
    let sources = sources_sorted(sources)?;
    let base = fs::canonicalize(base)?;
    fs::create_dir_all(store)?;
    directory(store)?;
    let store = fs::canonicalize(store)?;
    for source in &sources {
        let path = base.join(source);
        if store.starts_with(&path) {
            return fail("snapshot store is inside a source input");
        }
    }
    let key = sha256(&serde_json::to_vec(&(1u32, identity, &sources))?);
    let _lock = native::lock(&store.join(format!("{key}.lock")))?;
    let final_dir = store.join(&key);
    if final_dir.try_exists()? {
        directory(&final_dir)?;
        let manifest_path = final_dir.join("manifest.json");
        if !fs::symlink_metadata(&manifest_path)?.is_file() {
            return fail("invalid snapshot manifest");
        }
        let manifest: SnapshotManifest = serde_json::from_slice(&fs::read(&manifest_path)?)?;
        if manifest.identity != *identity || manifest.sources != sources {
            return fail("snapshot identity mismatch");
        }
        let snapshot = Snapshot {
            workspace: final_dir.join("workspace"),
            target: final_dir.join("target"),
            manifest,
        };
        verify(&snapshot, digest)?;
        return Ok(snapshot);
    }
    if head()? != identity.head || digest(&base, &sources)? != identity.source_sha256 {
        return fail("source revision changed before snapshot creation");
    }
    let stage = tempfile::Builder::new()
        .prefix(".snapshot-")
        .tempdir_in(&store)?;
    let workspace = stage.path().join("workspace");
    fs::create_dir(&workspace)?;
    let files = native::collect(&base, &sources, Some(&workspace))?;
    fs::create_dir(workspace.join("target"))?;
    fs::create_dir(stage.path().join("target"))?;
    if head()? != identity.head
        || digest(&base, &sources)? != identity.source_sha256
        || digest(&workspace, &sources)? != identity.source_sha256
    {
        return fail("source revision changed during snapshot creation");
    }
    let manifest = SnapshotManifest {
        schema: 1,
        identity: identity.clone(),
        sources: sources.clone(),
        files,
    };
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(stage.path().join("manifest.json"))?;
    serde_json::to_writer_pretty(&mut out, &manifest)?;
    out.sync_all()?;
    // Keep the corpus directory writable; all other source directories are sealed.
    for entry in fs::read_dir(&workspace)? {
        let entry = entry?;
        if entry.file_name() != "target" && entry.file_type()?.is_dir() {
            native::seal_dirs(&entry.path())?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&workspace, fs::Permissions::from_mode(0o555))?;
    }
    // Atomic publication under the per-identity lock. The stage must not be deleted on success.
    if let Err(error) = fs::rename(stage.path(), &final_dir) {
        let _ = native::unseal_dirs(&workspace);
        return Err(error.into());
    }
    let _ = stage.keep();
    File::open(&store)?.sync_all()?;
    let snapshot = Snapshot {
        workspace: final_dir.join("workspace"),
        target: final_dir.join("target"),
        manifest,
    };
    verify(&snapshot, digest)?;
    Ok(snapshot)
}

#[cfg(all(test, unix))]
#[path = "coordinator_snapshot_tests.rs"]
mod tests;
