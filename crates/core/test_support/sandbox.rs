//! Private, exclusively created directories for tests and benchmarks.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Sandbox {
    path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl Sandbox {
    pub fn new() -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "veliqo-core-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder
            };
            #[cfg(not(unix))]
            let builder = fs::DirBuilder::new();
            match builder.create(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    let identity = {
                        use std::os::unix::fs::MetadataExt;
                        let metadata = fs::symlink_metadata(&path)?;
                        (metadata.dev(), metadata.ino())
                    };
                    return Ok(Self {
                        path,
                        #[cfg(unix)]
                        identity,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            match fs::symlink_metadata(&self.path) {
                Ok(metadata)
                    if metadata.is_dir() && (metadata.dev(), metadata.ino()) == self.identity => {}
                _ => {
                    eprintln!("leaving changed test directory {}", self.path.display());
                    return;
                }
            }
        }
        if let Err(error) = fs::remove_dir_all(&self.path) {
            eprintln!(
                "cannot remove test directory {}: {error}",
                self.path.display()
            );
        }
    }
}
