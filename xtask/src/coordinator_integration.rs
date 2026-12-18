//! Recoverable integration of a worker's changes into the active checkout.

#![cfg_attr(not(unix), allow(unused_imports, dead_code))]

use crate::{
    Result,
    coordinator_snapshot::{self, Snapshot},
    util::{fail, sha256},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const MAX_FILE: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Operation {
    path: String,
    before: Option<String>,
    after: Option<String>,
    mode: u32,
    prepared: bool,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    schema: u32,
    root: String,
    root_id: (u64, u64),
    committed: bool,
    operations: Vec<Operation>,
}

struct Blob {
    bytes: Vec<u8>,
    hash: String,
    mode: u32,
}

fn valid(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(|c| {
            !matches!(c, "" | "." | ".." | ".git" | "target")
                && !c.starts_with(".veliqo-integration-")
        })
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(unix)]
mod native {
    use super::*;
    use std::ffi::{CString, OsStr};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    fn cstr(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
    }

    fn open_at(dir: &File, name: &OsStr, flags: i32, mode: u32) -> io::Result<File> {
        let name = cstr(name)?;
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                mode as libc::c_uint,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }

    pub(super) fn root(path: &Path) -> Result<File> {
        Ok(OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?)
    }

    pub(super) fn identity(dir: &File) -> Result<(u64, u64)> {
        let metadata = dir.metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }

    pub(super) fn parent(root: &File, path: &str, create: bool) -> Result<Option<File>> {
        if !valid(path) {
            return fail("invalid integration path");
        }
        let mut dir = root.try_clone()?;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                break;
            }
            match open_at(
                &dir,
                OsStr::new(part),
                libc::O_RDONLY | libc::O_DIRECTORY,
                0,
            ) {
                Ok(next) => dir = next,
                Err(e) if e.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let name = cstr(OsStr::new(part))?;
                    if unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o755) } != 0 {
                        let error = io::Error::last_os_error();
                        if error.kind() != io::ErrorKind::AlreadyExists {
                            return Err(error.into());
                        }
                    }
                    dir.sync_all()?;
                    dir = open_at(
                        &dir,
                        OsStr::new(part),
                        libc::O_RDONLY | libc::O_DIRECTORY,
                        0,
                    )?;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Some(dir))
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

    pub(super) fn read(dir: &File, name: &str) -> Result<Option<Blob>> {
        let mut file = match open_at(dir, OsStr::new(name), libc::O_RDONLY, 0) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let before = file.metadata()?;
        if !before.is_file() || before.len() > MAX_FILE {
            return fail("integration requires bounded regular files");
        }
        let mut bytes = Vec::new();
        (&mut file).take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FILE || !same(&before, &file.metadata()?) {
            return fail("file changed while reading integration input");
        }
        Ok(Some(Blob {
            hash: sha256(&bytes),
            bytes,
            mode: before.mode() & 0o777,
        }))
    }

    pub(super) fn write(dir: &File, name: &str, bytes: &[u8], mode: u32) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let mut file = open_at(
            dir,
            OsStr::new(name),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )?;
        file.write_all(bytes)?;
        file.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
        file.sync_all()?;
        dir.sync_all()?;
        Ok(())
    }

    // Both names are relative to pinned directories. Unsupported filesystems fail closed.
    pub(super) fn rename(from: &File, a: &str, to: &File, b: &str, swap: bool) -> Result<()> {
        let a = cstr(OsStr::new(a))?;
        let b = cstr(OsStr::new(b))?;
        #[cfg(target_os = "macos")]
        let result = unsafe {
            libc::renameatx_np(
                from.as_raw_fd(),
                a.as_ptr(),
                to.as_raw_fd(),
                b.as_ptr(),
                if swap {
                    libc::RENAME_SWAP
                } else {
                    libc::RENAME_EXCL
                },
            )
        };
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::renameat2(
                from.as_raw_fd(),
                a.as_ptr(),
                to.as_raw_fd(),
                b.as_ptr(),
                if swap {
                    libc::RENAME_EXCHANGE
                } else {
                    libc::RENAME_NOREPLACE
                },
            )
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        return fail("atomic integration requires macOS or Linux");
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            if result != 0 {
                return Err(io::Error::last_os_error().into());
            }
            from.sync_all()?;
            to.sync_all()?;
            Ok(())
        }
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
}

#[cfg(not(unix))]
mod native {
    use super::*;
    pub(super) fn root(_: &Path) -> Result<File> {
        fail("integration requires Unix file handles")
    }
    pub(super) fn identity(_: &File) -> Result<(u64, u64)> {
        fail("integration requires Unix file identity")
    }
    pub(super) fn parent(_: &File, _: &str, _: bool) -> Result<Option<File>> {
        fail("integration requires Unix file handles")
    }
    pub(super) fn read(_: &File, _: &str) -> Result<Option<Blob>> {
        fail("integration requires Unix file handles")
    }
    pub(super) fn write(_: &File, _: &str, _: &[u8], _: u32) -> Result<()> {
        fail("integration requires Unix file handles")
    }
    pub(super) fn rename(_: &File, _: &str, _: &File, _: &str, _: bool) -> Result<()> {
        fail("integration requires Unix file handles")
    }
    pub(super) fn lock(_: &Path) -> Result<File> {
        fail("integration requires Unix file locks")
    }
}

fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}
fn temp(id: &str, i: usize) -> String {
    format!(".veliqo-integration-{id}-{i}")
}
fn hash(blob: &Option<Blob>) -> Option<&str> {
    blob.as_ref().map(|b| b.hash.as_str())
}

fn state_root(base: &Path) -> Result<PathBuf> {
    let output = Command::new("git")
        .current_dir(base)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()?;
    if !output.status.success() {
        return fail("cannot locate Git state for integration");
    }
    let common = PathBuf::from(String::from_utf8(output.stdout)?.trim());
    Ok(common.join("veliqo-core-sdk/integrations"))
}

fn persist(dir: &Path, journal: &Journal) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut file, journal)?;
    file.as_file().sync_all()?;
    file.persist(dir.join("journal.json"))?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn load(dir: &Path) -> Result<Journal> {
    let path = dir.join("journal.json");
    if !fs::symlink_metadata(&path)?.is_file() {
        return fail("invalid integration journal");
    }
    let journal: Journal = serde_json::from_slice(&fs::read(path)?)?;
    if journal.schema != 1 || journal.operations.iter().any(|op| !valid(&op.path)) {
        return fail("invalid integration journal paths");
    }
    Ok(journal)
}

fn journal_id(dir: &Path) -> Result<&str> {
    let id = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("invalid integration journal name")?;
    if !id.starts_with("txn-") || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return fail("invalid integration journal name");
    }
    Ok(id)
}

// Archive rather than delete displaced files; retain the journal for recovery and review.
fn archive(
    parent: &File,
    name: &str,
    dir: &File,
    archive_name: &str,
    expected: Option<&str>,
) -> Result<()> {
    let current = native::read(parent, name)?;
    if current.is_none() {
        let archived = native::read(dir, archive_name)?;
        if hash(&archived) == expected || (expected.is_none() && archived.is_none()) {
            return Ok(());
        }
        return fail("integration backup missing");
    }
    if hash(&current) != expected {
        return fail("integration backup changed; retained in place");
    }
    native::rename(parent, name, dir, archive_name, false)
}

fn recover_one(root: &File, dir: &Path, journal: &Journal) -> Result<()> {
    let id = journal_id(dir)?;
    let archive_dir = native::root(dir)?;
    if journal.committed {
        for (i, op) in journal.operations.iter().enumerate() {
            if op.before.is_some() {
                let parent =
                    native::parent(root, &op.path, false)?.ok_or("missing integration parent")?;
                archive(
                    &parent,
                    &temp(id, i),
                    &archive_dir,
                    &format!("backup-{i}"),
                    op.before.as_deref(),
                )?;
            }
        }
        return Ok(());
    }
    for (i, op) in journal.operations.iter().enumerate().rev() {
        let Some(parent) = native::parent(root, &op.path, false)? else {
            if op.before.is_none() {
                continue;
            }
            return fail("missing integration parent during recovery");
        };
        let name = leaf(&op.path);
        let tmp = temp(id, i);
        let current = native::read(&parent, name)?;
        let staged = native::read(&parent, &tmp)?;
        if !op.prepared {
            if staged.is_some() {
                archive(
                    &parent,
                    &tmp,
                    &archive_dir,
                    &format!("staged-{i}"),
                    op.after.as_deref(),
                )?;
            }
            continue;
        }
        match (op.before.as_deref(), op.after.as_deref()) {
            (Some(before), Some(after)) => {
                if hash(&current) == Some(after) && staged.is_some() {
                    // The exchange may have displaced a concurrent edit instead of
                    // the expected original. Restore that exact displaced file too.
                    let displaced = hash(&staged).map(str::to_owned);
                    native::rename(&parent, &tmp, &parent, name, true)?;
                    // A concurrent replacement is retained at the temporary name on mismatch.
                    if hash(&native::read(&parent, &tmp)?) != Some(after)
                        || hash(&native::read(&parent, name)?) != displaced.as_deref()
                    {
                        return fail("concurrent edit during integration rollback");
                    }
                } else if hash(&current) != Some(before)
                    || (staged.is_some() && hash(&staged) != Some(after))
                {
                    return fail("integration rollback conflicts with a concurrent edit");
                }
                if native::read(&parent, &tmp)?.is_some() {
                    archive(
                        &parent,
                        &tmp,
                        &archive_dir,
                        &format!("staged-{i}"),
                        Some(after),
                    )?;
                }
            }
            (Some(before), None) => {
                if current.is_none() && staged.is_some() {
                    // Restore the displaced file even when a writer changed it
                    // immediately before the deletion.
                    native::rename(&parent, &tmp, &parent, name, false)?;
                } else if hash(&current) != Some(before) || staged.is_some() {
                    return fail("integration deletion rollback conflicts with a concurrent edit");
                }
            }
            (None, Some(after)) => {
                if hash(&current) == Some(after) && staged.is_none() && op.prepared {
                    native::rename(&parent, name, &parent, &tmp, false)?;
                    if hash(&native::read(&parent, &tmp)?) != Some(after) {
                        // Do not overwrite another writer when restoring the displaced file.
                        let _ = native::rename(&parent, &tmp, &parent, name, false);
                        return fail("concurrent edit during creation rollback");
                    }
                } else if current.is_some() && staged.is_none() && op.prepared {
                    return fail("created file changed during integration rollback");
                }
                if native::read(&parent, &tmp)?.is_some() {
                    archive(
                        &parent,
                        &tmp,
                        &archive_dir,
                        &format!("staged-{i}"),
                        Some(after),
                    )?;
                }
            }
            (None, None) => return fail("invalid integration operation"),
        }
    }
    Ok(())
}

fn recover_locked(root: &File, base: &Path, state: &Path) -> Result<()> {
    let base = fs::canonicalize(base)?;
    let base = base.to_str().ok_or("non UTF-8 integration root")?;
    let root_id = native::identity(root)?;
    for entry in fs::read_dir(state)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || !entry.file_name().to_string_lossy().starts_with("txn-")
        {
            continue;
        }
        let dir = entry.path();
        // An empty transaction directory can remain if the process stopped before its first journal.
        if !dir.join("journal.json").try_exists()? {
            continue;
        }
        let journal = load(&dir)?;
        // Git's common directory is shared by linked worktrees. Never replay a
        // transaction against a different checkout.
        if journal.root != base {
            continue;
        }
        if journal.root_id != root_id {
            return fail(format!(
                "integration checkout identity changed: {}",
                dir.display()
            ));
        }
        if dir.join("recovered").try_exists()? {
            continue;
        }
        recover_one(root, &dir, &journal)?;
        File::create(dir.join("recovered"))?.sync_all()?;
        File::open(&dir)?.sync_all()?;
    }
    Ok(())
}

/// Recover interrupted transactions before accepting another integration.
pub(crate) fn recover(base: &Path) -> Result<()> {
    let state = state_root(base)?;
    fs::create_dir_all(&state)?;
    let _lock = native::lock(&state.join("lock"))?;
    recover_locked(&native::root(base)?, base, &state)
}

/// Integrate only authorized changes. Conflicts are detected before writes where possible.
pub(crate) fn integrate(
    base: &Path,
    snapshot: &Snapshot,
    authorized: impl Fn(&str) -> bool,
) -> Result<Vec<String>> {
    let state = state_root(base)?;
    integrate_in(base, snapshot, authorized, &state)
}

fn integrate_in(
    base: &Path,
    snapshot: &Snapshot,
    authorized: impl Fn(&str) -> bool,
    state: &Path,
) -> Result<Vec<String>> {
    if fs::canonicalize(base)? == fs::canonicalize(&snapshot.workspace)? {
        return fail("worker and active checkout must differ");
    }
    if snapshot.manifest.schema != 1 {
        return fail("unsupported integration manifest");
    }
    let covered = |p: &str| {
        snapshot
            .manifest
            .sources
            .iter()
            .any(|s| p == s || p.strip_prefix(s).is_some_and(|tail| tail.starts_with('/')))
    };
    for (path, hash) in &snapshot.manifest.files {
        if !valid(path)
            || !covered(path)
            || hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return fail("invalid integration baseline");
        }
    }
    fs::create_dir_all(state)?;
    let _lock = native::lock(&state.join("lock"))?;
    let root = native::root(base)?;
    let worker = native::root(&snapshot.workspace)?;
    recover_locked(&root, base, state)?;
    // Include every worker file so additions outside the snapshot cannot be silently lost.
    let mut roots = Vec::new();
    for entry in fs::read_dir(&snapshot.workspace)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "non UTF-8 worker path")?;
        if name != ".git" && name != "target" {
            roots.push(name);
        }
    }
    let all_files = coordinator_snapshot::file_hashes(&snapshot.workspace, &roots)?;
    if let Some(path) = all_files.keys().find(|path| !covered(path)) {
        return fail(format!(
            "worker changed a path outside the snapshot: {path}"
        ));
    }
    let current =
        coordinator_snapshot::file_hashes(&snapshot.workspace, &snapshot.manifest.sources)?;
    let paths: BTreeSet<_> = snapshot
        .manifest
        .files
        .keys()
        .chain(current.keys())
        .cloned()
        .collect();
    let mut operations = Vec::new();
    let mut contents: BTreeMap<String, Blob> = BTreeMap::new();
    for path in paths {
        let before = snapshot.manifest.files.get(&path);
        let after = current.get(&path);
        if before == after {
            continue;
        }
        if !valid(&path) || !authorized(&path) {
            return fail(format!("unauthorized worker change: {path}"));
        }
        let parent = native::parent(&root, &path, false)?;
        let active = match &parent {
            Some(parent) => native::read(parent, leaf(&path))?,
            None => None,
        };
        if hash(&active) == after.map(String::as_str) {
            continue;
        }
        if hash(&active) != before.map(String::as_str) {
            return fail(format!("integration conflict: {path}"));
        }
        let incoming = if after.is_some() {
            let parent = native::parent(&worker, &path, false)?.ok_or("missing worker parent")?;
            let blob = native::read(&parent, leaf(&path))?.ok_or("missing worker file")?;
            if Some(&blob.hash) != after {
                return fail(format!("worker changed during integration: {path}"));
            }
            Some(blob)
        } else {
            None
        };
        let mode = active
            .as_ref()
            .map(|b| b.mode)
            .or_else(|| incoming.as_ref().map(|b| b.mode))
            .unwrap_or(0o644);
        if let Some(blob) = incoming {
            contents.insert(path.clone(), blob);
        }
        operations.push(Operation {
            path,
            before: before.cloned(),
            after: after.cloned(),
            mode,
            prepared: false,
        });
    }
    if operations.is_empty() {
        return Ok(Vec::new());
    }
    let tempdir = tempfile::Builder::new().prefix("txn-").tempdir_in(state)?;
    let dir = tempdir.keep();
    let id = journal_id(&dir)?.to_owned();
    let mut journal = Journal {
        schema: 1,
        root: fs::canonicalize(base)?
            .to_str()
            .ok_or("non UTF-8 integration root")?
            .to_owned(),
        root_id: native::identity(&root)?,
        committed: false,
        operations,
    };
    persist(&dir, &journal)?;
    File::open(state)?.sync_all()?;
    let apply = (|| -> Result<()> {
        for i in 0..journal.operations.len() {
            let op = journal.operations[i].clone();
            let parent =
                native::parent(&root, &op.path, true)?.ok_or("missing integration parent")?;
            let name = leaf(&op.path);
            let tmp = temp(&id, i);
            if hash(&native::read(&parent, name)?) != op.before.as_deref() {
                return fail(format!("concurrent integration edit: {}", op.path));
            }
            if let Some(blob) = contents.get(&op.path) {
                native::write(&parent, &tmp, &blob.bytes, op.mode)?;
            }
            journal.operations[i].prepared = true;
            // Persist each prepared operation before modifying the active checkout.
            persist(&dir, &journal)?;
            match (op.before.as_deref(), op.after.as_deref()) {
                (Some(before), Some(_)) => {
                    native::rename(&parent, &tmp, &parent, name, true)?;
                    if hash(&native::read(&parent, &tmp)?) != Some(before) {
                        return fail(format!("concurrent integration edit preserved at {tmp}"));
                    }
                }
                (Some(before), None) => {
                    native::rename(&parent, name, &parent, &tmp, false)?;
                    if hash(&native::read(&parent, &tmp)?) != Some(before) {
                        return fail(format!("concurrent deletion preserved at {tmp}"));
                    }
                }
                (None, Some(_)) => native::rename(&parent, &tmp, &parent, name, false)?,
                (None, None) => return fail("invalid integration operation"),
            }
        }
        if coordinator_snapshot::file_hashes(&snapshot.workspace, &snapshot.manifest.sources)?
            != current
        {
            return fail("worker changed during integration");
        }
        Ok(())
    })();
    if let Err(error) = apply {
        let saved = load(&dir)?;
        if let Err(recovery) = recover_one(&root, &dir, &saved) {
            return fail(format!(
                "{error}; recovery needs review at {}: {recovery}",
                dir.display()
            ));
        }
        File::create(dir.join("recovered"))?.sync_all()?;
        return Err(error);
    }
    journal.committed = true;
    persist(&dir, &journal)?;
    recover_one(&root, &dir, &journal)?;
    File::create(dir.join("recovered"))?.sync_all()?;
    File::open(&dir)?.sync_all()?;
    Ok(journal.operations.into_iter().map(|op| op.path).collect())
}

#[cfg(all(test, unix))]
#[path = "coordinator_integration_tests.rs"]
mod tests;
