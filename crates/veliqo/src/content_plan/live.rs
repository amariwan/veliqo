//! Bounded, read-only traversal for content plans.
use super::{NativeBackend, Options};
use crate::{
    core::portable::FileEntry,
    domain::filesystem::{FileId, FilesystemBackend},
};
use std::{fs, io, path::Path};

struct Frame {
    entries: fs::ReadDir,
    id: Option<FileId>,
}

/// Keeps one directory iterator per depth and never follows links.
pub(super) struct LiveFiles<'a> {
    options: &'a Options,
    stack: Vec<Frame>,
}

impl<'a> LiveFiles<'a> {
    pub(super) fn new(root: &Path, options: &'a Options) -> io::Result<Self> {
        let mut files = Self {
            options,
            stack: Vec::new(),
        };
        files.enter(root, &fs::symlink_metadata(root)?)?;
        Ok(files)
    }

    fn enter(&mut self, path: &Path, metadata: &fs::Metadata) -> io::Result<()> {
        if !metadata.is_dir() || NativeBackend.is_link(metadata) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "directory changed during scan",
            ));
        }
        let id = NativeBackend.stamp(metadata).id;
        if id.is_some() && self.stack.iter().any(|frame| frame.id == id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "directory cycle in content plan",
            ));
        }
        if self.stack.len() >= 512 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "content plan directory depth exceeded",
            ));
        }
        let entries = fs::read_dir(path)?;
        let after = fs::symlink_metadata(path)?;
        if !after.is_dir() || NativeBackend.is_link(&after) || NativeBackend.stamp(&after).id != id
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "directory changed while opening",
            ));
        }
        self.stack.push(Frame { entries, id });
        Ok(())
    }

    fn next_file(&mut self) -> io::Result<Option<FileEntry>> {
        loop {
            let Some(frame) = self.stack.last_mut() else {
                return Ok(None);
            };
            let Some(entry) = frame.entries.next() else {
                self.stack.pop();
                continue;
            };
            let entry = entry?;
            let name = entry.file_name();
            if self
                .options
                .excludes
                .iter()
                .any(|excluded| excluded == &name)
            {
                continue;
            }
            let kind = entry.file_type()?;
            if !kind.is_file() && !kind.is_dir() {
                continue;
            }
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path)?;
            if NativeBackend.is_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                if !crate::policy::protection::directory_name(&name) {
                    self.enter(&path, &metadata)?;
                }
                continue;
            }
            if !metadata.is_file() || crate::policy::protection::file_name(&name) {
                continue;
            }
            // On Unix the metadata already carries all fingerprint fields.
            #[cfg(unix)]
            let stamp = NativeBackend.stamp(&metadata);
            #[cfg(not(unix))]
            let stamp = NativeBackend.stamp_path(&path)?;
            if stamp.length >= self.options.min_size {
                return Ok(Some(FileEntry { path, stamp }));
            }
        }
    }
}

impl Iterator for LiveFiles<'_> {
    type Item = io::Result<FileEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_file().transpose()
    }
}
