//! Persistent read-only content plans for a single directory.
//!
//! The native change journal is used only to maintain candidate hints. The
//! optimizer's mutation backends independently validate live files and bytes.
//! Directory changes and incomplete history force a full reconciliation.
use crate::{
    core::portable::{self, FileEntry},
    domain::filesystem::FilesystemBackend,
    domain::fingerprint::FileFingerprint,
    persistence::{ChunkIndex, PlanMember, PlanScope, PlanState},
    system::{
        NativeBackend,
        events::{self, Changes, Checkpoint},
    },
};
use rayon::prelude::*;
#[cfg(not(target_os = "macos"))]
mod live;
#[cfg(target_os = "macos")]
#[path = "content_plan/live_macos.rs"]
mod live;
use live::LiveFiles;
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
};

const HASH_BUFFER: usize = 256 * 1024;
// A partially built plan must never be reused after a crash.
const BUILDING: &[u8] = &[2];
const BATCH: usize = 4096;
const BUILD_BATCH: usize = 1024;
// Small, same-size files in a batch can be hashed before their first insert.
// Large files and sizes seen only once in the batch retain the two-pass path.
const EARLY_HASH_LIMIT: u64 = 64 * 1024;

#[derive(Debug, Clone, Default)]
/// Options data used by the content plan subsystem.
pub struct Options {
    /// Minimum eligible file size in bytes.
    pub min_size: u64,
    /// Path patterns excluded from content indexing.
    pub excludes: Vec<OsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Kind of incremental refresh required.
pub enum RefreshKind {
    /// The content index was rebuilt for the selected scope.
    Rebuilt,
    /// Only changed paths required index updates.
    Incremental,
    /// The stored index already matched the observed paths.
    Unchanged,
}

#[derive(Debug, Clone)]
/// Result of refreshing a cached observation.
pub struct Refresh {
    /// Scope of the refreshed content plan.
    pub scope: PlanScope,
    /// Persisted state of the content plan.
    pub state: PlanState,
    /// Whether the refresh changed the plan or reused its previous state.
    pub kind: RefreshKind,
    /// Number of paths changed during refresh.
    pub changed_paths: usize,
}

fn checked_scope(
    index: &ChunkIndex,
    root: &Path,
    options: &Options,
) -> io::Result<(PathBuf, PlanScope)> {
    if NativeBackend.is_link(&fs::symlink_metadata(root)?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "symlink roots are not supported",
        ));
    }
    let root = fs::canonicalize(root)?;
    let metadata = fs::symlink_metadata(&root)?;
    if !metadata.is_dir() || crate::policy::protection::directory(&root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an unprotected directory",
        ));
    }
    validate_index_location(&root, index.path())?;
    let id = NativeBackend
        .stamp_path_with_metadata(&root, &metadata)?
        .id
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "stable root identity unavailable",
            )
        })?;
    let volume = NativeBackend.volume_id(&root)?;
    let key = PlanScope::for_root(&root, &volume, id, options.min_size, &options.excludes);
    Ok((root, key))
}

/// Check the destination before opening SQLite, which can create directories
/// and journal files. Resolve existing ancestors, including symlinks.
pub fn validate_index_location(root: &Path, index: &Path) -> io::Result<()> {
    let root = fs::canonicalize(root)?;
    let absolute = std::path::absolute(index)?;
    // Resolve the nearest existing ancestor instead of walking components.
    // A Windows prefix such as `C:` is not a valid standalone path, so
    // canonicalizing it component by component fails with "Incorrect function".
    let mut existing = absolute.as_path();
    let resolved = loop {
        match fs::canonicalize(existing) {
            Ok(path) => break path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                existing = existing.parent().ok_or(error)?;
            }
            Err(error) => return Err(error),
        }
    };
    let tail = absolute.strip_prefix(existing).unwrap_or(&absolute);
    let resolved = resolved.join(tail);
    if resolved.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "plan index must be outside the indexed root",
        ));
    }
    Ok(())
}

/// Open the last completed read-only snapshot. File contents and membership
/// may have changed since it was recorded. No live file validation is done.
/// Call `refresh` when current candidate hints are required.
pub fn open_snapshot(
    index: &ChunkIndex,
    root: &Path,
    options: &Options,
) -> io::Result<(PlanScope, PlanState)> {
    let (_, key) = checked_scope(index, root, options)?;
    let state = index.plan_state(key)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no content plan for this root and policy",
        )
    })?;
    if state.checkpoint == BUILDING || Checkpoint::from_bytes(&state.checkpoint).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "content plan is incomplete or invalid",
        ));
    }
    Ok((key, state))
}

/// Apply a bounded, caller-supplied list of changed absolute paths to a
/// read-only snapshot. The caller must supply every affected path, including
/// both sides of renames. The result remains a snapshot and cannot establish
/// live continuity. A subsequent `refresh` reconciles the entire tree.
pub fn apply_snapshot_delta(
    index: &ChunkIndex,
    root: &Path,
    options: &Options,
    expected_revision: i64,
    paths: &[PathBuf],
) -> io::Result<(PlanScope, PlanState)> {
    if paths.len() > 8192 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many changed paths",
        ));
    }
    let (root, key) = checked_scope(index, root, options)?;
    let state = index.plan_state(key)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "no content plan for this root and policy",
        )
    })?;
    if state.revision != expected_revision {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "content plan revision changed",
        ));
    }
    if state.checkpoint == BUILDING || Checkpoint::from_bytes(&state.checkpoint).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "content plan is incomplete or invalid",
        ));
    }
    if paths.iter().any(|path| !eligible(path, &root, options)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "changed paths must be eligible absolute paths within the root",
        ));
    }
    // An empty caller-supplied delta leaves the stored observation intact.
    // The revision check above is the linearization point; this does not
    // establish that the live tree is unchanged.
    if paths.is_empty() {
        return Ok((key, state));
    }
    let paths: Vec<_> = paths
        .iter()
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let next = apply(
        index,
        &root,
        options,
        key,
        &state,
        &paths,
        &Checkpoint::untrusted(),
    )?;
    Ok((key, next))
}

fn fingerprint(entry: &FileEntry) -> io::Result<FileFingerprint> {
    FileFingerprint::from_stamp(&entry.stamp).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "stable file change evidence unavailable",
        )
    })
}

#[cfg(test)]
thread_local! {
    static HASH_WORK: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
}

fn hash(entry: &FileEntry, buffer: &mut [u8]) -> io::Result<[u8; 32]> {
    #[cfg(test)]
    HASH_WORK.with(|work| {
        let (files, bytes) = work.get();
        work.set((files + 1, bytes + entry.stamp.length));
    });
    portable::hash_file(entry, &NativeBackend, &|| false, buffer)
}

/// Stream bounded, path-sorted batches. Hashing known small size groups before
/// insertion avoids deleting and reinserting their members during the second
/// pass. A size repeated across batches is still handled by that pass.
fn build_entries(mut files: LiveFiles<'_>) -> impl Iterator<Item = io::Result<PlanMember>> + '_ {
    let mut ready = Vec::new().into_iter();
    let mut finished = false;
    std::iter::from_fn(move || {
        loop {
            if let Some(entry) = ready.next() {
                return Some(entry);
            }
            if finished {
                return None;
            }
            let batch = files
                .by_ref()
                .take(BUILD_BATCH)
                .collect::<io::Result<Vec<_>>>();
            let mut batch = match batch {
                Ok(batch) if batch.is_empty() => return None,
                Ok(batch) => batch,
                Err(error) => {
                    finished = true;
                    return Some(Err(error));
                }
            };
            batch.sort_unstable_by(|a, b| a.path.cmp(&b.path));
            let mut sizes = HashMap::<u64, usize>::new();
            for entry in &batch {
                if entry.stamp.length <= EARLY_HASH_LIMIT {
                    *sizes.entry(entry.stamp.length).or_default() += 1;
                }
            }
            ready = batch
                .into_par_iter()
                .map_init(
                    || vec![0; EARLY_HASH_LIMIT as usize],
                    |buffer, entry| {
                        let fingerprint = fingerprint(&entry)?;
                        let digest = if sizes.get(&entry.stamp.length).copied().unwrap_or(0) > 1 {
                            Some(hash(&entry, buffer)?)
                        } else {
                            None
                        };
                        Ok(PlanMember {
                            path: entry.path,
                            fingerprint,
                            digest,
                        })
                    },
                )
                .collect::<Vec<_>>()
                .into_iter();
        }
    })
}

fn eligible(path: &Path, root: &Path, options: &Options) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let components: Vec<_> = relative.components().collect();
    if components.is_empty()
        || components
            .iter()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return false;
    }
    for (i, component) in components.iter().enumerate() {
        let name = component.as_os_str();
        if options.excludes.iter().any(|exclude| exclude == name) {
            return false;
        }
        if i + 1 == components.len() {
            if crate::policy::protection::file_name(name) {
                return false;
            }
        } else if crate::policy::protection::directory_name(name) {
            return false;
        }
    }
    true
}

fn absent(path: &Path, options: &Options) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !NativeBackend.is_link(&meta) => Ok(fs::canonicalize(path)?
            != path
            || NativeBackend.stamp_path_with_metadata(path, &meta)?.length < options.min_size),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

fn rebuild(
    index: &ChunkIndex,
    root: &Path,
    options: &Options,
    key: PlanScope,
    previous: Option<i64>,
) -> io::Result<PlanState> {
    let checkpoint = events::capture(root).unwrap_or_else(|_| Checkpoint::untrusted());
    // Hash small, known size groups during insertion. A second pass handles
    // remaining repeated sizes. Both passes keep memory bounded.
    let entries = build_entries(LiveFiles::new(root, options)?);
    let mut state = index.begin_plan_build(key, previous, BUILDING, entries)?;
    let mut after = None;
    loop {
        let page = index.plan_members_page(key, after.as_deref(), BATCH, true)?;
        if page.is_empty() {
            break;
        }
        after = page.last().map(|member| member.path.clone());
        let hashed = page
            .par_iter()
            .map_init(
                || vec![0; HASH_BUFFER],
                |buffer, member| {
                    let stamp = NativeBackend.stamp_path(&member.path)?;
                    if FileFingerprint::from_stamp(&stamp) != Some(member.fingerprint) {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "file changed during plan build",
                        ));
                    }
                    let entry = FileEntry {
                        path: member.path.clone(),
                        stamp,
                    };
                    let mut member = member.clone();
                    member.digest = Some(hash(&entry, buffer)?);
                    Ok(member)
                },
            )
            .collect::<Vec<io::Result<PlanMember>>>();
        state = index.write_plan(key, Some(state.revision), BUILDING, false, &[], hashed)?;
    }
    index.finish_plan_build(key, state.revision, checkpoint.as_bytes())
}

fn apply(
    index: &ChunkIndex,
    root: &Path,
    options: &Options,
    key: PlanScope,
    state: &PlanState,
    paths: &[PathBuf],
    checkpoint: &Checkpoint,
) -> io::Result<PlanState> {
    let mut removals = Vec::new();
    let mut observed = Vec::new();
    let mut sizes = HashMap::<u64, usize>::new();
    let changed: HashSet<_> = paths
        .iter()
        .filter(|path| eligible(path, root, options))
        .cloned()
        .collect();
    for path in &changed {
        let metadata = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                removals.push(path.clone());
                continue;
            }
            Err(error) => return Err(error),
        };
        if !metadata.is_file()
            || NativeBackend.is_link(&metadata)
            || fs::canonicalize(path)? != *path
        {
            removals.push(path.clone());
            continue;
        }
        let stamp = NativeBackend.stamp_path_with_metadata(path, &metadata)?;
        if stamp.length < options.min_size {
            removals.push(path.clone());
            continue;
        }
        let entry = FileEntry {
            path: path.clone(),
            stamp,
        };
        let fingerprint = fingerprint(&entry)?;
        *sizes.entry(entry.stamp.length).or_default() += 1;
        observed.push((entry, fingerprint));
    }
    let mut updates = HashMap::<PathBuf, PlanMember>::new();
    let mut needs_hash = HashSet::new();
    let mut buffer = vec![0; HASH_BUFFER];
    for (&size, &count) in &sizes {
        let old_count = index.plan_size_count_up_to_two(key, size)?;
        if old_count == 0 {
            if count > 1 {
                needs_hash.insert(size);
            }
            continue;
        }
        let unhashed = index.unhashed_plan_members(key, size)?;
        if unhashed.len() > 1 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "multiple unhashed members require reconciliation",
            ));
        }
        // A sole unhashed member being replaced cannot be a candidate unless
        // another new member has the same size. Larger old groups are treated
        // conservatively because the count is capped at two.
        let replaces_singleton = old_count == 1
            && unhashed
                .first()
                .is_some_and(|member| changed.contains(&member.path));
        if count > 1 || !replaces_singleton {
            needs_hash.insert(size);
        }
        for mut member in unhashed {
            if changed.contains(&member.path) {
                continue;
            }
            let stamp = NativeBackend.stamp_path(&member.path)?;
            if FileFingerprint::from_stamp(&stamp) != Some(member.fingerprint) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "unreported file change requires reconciliation",
                ));
            }
            let entry = FileEntry {
                path: member.path.clone(),
                stamp,
            };
            member.digest = Some(hash(&entry, &mut buffer)?);
            updates.insert(member.path.clone(), member);
        }
    }
    for (entry, fingerprint) in observed {
        // Reported changes in a possible size group are always rehashed, even
        // if their timestamps match. Unique sizes cannot be candidates yet.
        let digest = if needs_hash.contains(&entry.stamp.length) {
            Some(hash(&entry, &mut buffer)?)
        } else {
            None
        };
        updates.insert(
            entry.path.clone(),
            PlanMember {
                path: entry.path,
                fingerprint,
                digest,
            },
        );
    }
    index.write_plan(
        key,
        Some(state.revision),
        checkpoint.as_bytes(),
        false,
        &removals,
        updates.into_values().map(Ok),
    )
}

/// Refresh a read-only plan against the live tree.
///
/// Journal events are useful hints, but FSEvents delivery can lag filesystem
/// changes even after a flush. Every reuse therefore checks live fingerprints.
/// Mutation backends must independently validate identity and contents.
pub fn refresh(index: &ChunkIndex, root: &Path, options: &Options) -> io::Result<Refresh> {
    let (root, key) = checked_scope(index, root, options)?;
    let Some(state) = index.plan_state(key)? else {
        return Ok(Refresh {
            scope: key,
            state: rebuild(index, &root, options, key, None)?,
            kind: RefreshKind::Rebuilt,
            changed_paths: 0,
        });
    };
    if state.checkpoint == BUILDING {
        return Ok(Refresh {
            scope: key,
            state: rebuild(index, &root, options, key, Some(state.revision))?,
            kind: RefreshKind::Rebuilt,
            changed_paths: 0,
        });
    }

    // Replay can prioritize changed paths, but it cannot certify that no
    // changes are pending in the native event service.
    let checkpoint =
        Checkpoint::from_bytes(&state.checkpoint).unwrap_or_else(|_| Checkpoint::untrusted());
    let (hints, next_checkpoint) = match events::changes(&root, &checkpoint)? {
        Changes::Hints { paths, checkpoint } => (paths, checkpoint),
        Changes::Reconcile => (
            Vec::new(),
            events::capture(&root).unwrap_or_else(|_| Checkpoint::untrusted()),
        ),
    };
    let mut existing = 0u64;
    let mut changed = Vec::new();
    let mut batch = Vec::with_capacity(1024);
    let mut compare = |batch: &mut Vec<FileEntry>| -> io::Result<()> {
        let paths: Vec<_> = batch.iter().map(|entry| entry.path.as_path()).collect();
        let old = index.plan_fingerprints_for_paths(key, &paths)?;
        for (entry, old) in batch.drain(..).zip(old) {
            if let Some(previous) = old {
                existing += 1;
                if previous == fingerprint(&entry)? {
                    continue;
                }
            }
            if changed.len() <= 8192 {
                changed.push(entry.path);
            }
        }
        Ok(())
    };
    for entry in LiveFiles::new(&root, options)? {
        batch.push(entry?);
        if batch.len() == 1024 {
            compare(&mut batch)?;
        }
    }
    compare(&mut batch)?;
    // Locate removed members only when the live walk found fewer old paths.
    // The index is paged so deletion handling also has bounded memory.
    let missing = state.members.saturating_sub(existing);
    let mut rebuild_required = missing > 8192 || changed.len() > 8192 || existing > state.members;
    if missing != 0 && !rebuild_required {
        let mut removed_paths = HashSet::new();
        // A journal hint can identify a deletion cheaply. Verify it live and
        // against the index before using it. Incomplete hints fall back to a
        // bounded index walk.
        for path in &hints {
            if eligible(path, &root, options)
                && index.plan_member(key, path)?.is_some()
                && absent(path, options)?
            {
                removed_paths.insert(path.clone());
            }
        }
        let mut after = None;
        while (removed_paths.len() as u64) < missing {
            let page = index.plan_members_page(key, after.as_deref(), BATCH, false)?;
            if page.is_empty() {
                break;
            }
            after = page.last().map(|member| member.path.clone());
            for member in page {
                if absent(&member.path, options)? {
                    removed_paths.insert(member.path);
                    if removed_paths.len() > 8192 {
                        break;
                    }
                }
            }
        }
        rebuild_required = removed_paths.len() as u64 != missing;
        changed.extend(removed_paths);
    }
    if rebuild_required || changed.len() > 8192 {
        return Ok(Refresh {
            scope: key,
            state: rebuild(index, &root, options, key, Some(state.revision))?,
            kind: RefreshKind::Rebuilt,
            changed_paths: 0,
        });
    }
    if changed.is_empty() {
        // The live walk may span many read batches. Do not report an unchanged
        // plan if another process replaced or updated it during the walk.
        if index.plan_state(key)?.map(|current| current.revision) != Some(state.revision) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "content plan changed during reconciliation",
            ));
        }
        // Even when all live fingerprints match, advance a successfully
        // captured cursor. Otherwise old hints (or an obsolete journal ID)
        // are replayed on every refresh. The cursor was captured before the
        // live walk and remains advisory.
        let state = if state.checkpoint != next_checkpoint.as_bytes() {
            index.write_plan(
                key,
                Some(state.revision),
                next_checkpoint.as_bytes(),
                false,
                &[],
                [],
            )?
        } else {
            state
        };
        return Ok(Refresh {
            scope: key,
            state,
            kind: RefreshKind::Unchanged,
            changed_paths: 0,
        });
    }
    let hinted: HashSet<_> = hints.into_iter().collect();
    changed.sort_by_key(|path| !hinted.contains(path));
    let next = match apply(
        index,
        &root,
        options,
        key,
        &state,
        &changed,
        &next_checkpoint,
    ) {
        Ok(next) => next,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            return Ok(Refresh {
                scope: key,
                state: rebuild(index, &root, options, key, Some(state.revision))?,
                kind: RefreshKind::Rebuilt,
                changed_paths: 0,
            });
        }
        Err(error) => return Err(error),
    };
    Ok(Refresh {
        scope: key,
        state: next,
        kind: RefreshKind::Incremental,
        changed_paths: changed.len(),
    })
}

#[cfg(test)]
#[path = "content_plan_tests.rs"]
mod tests;
