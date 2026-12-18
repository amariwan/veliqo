//! Persistent change checkpoints for read-only planning.
//!
//! Unsupported volumes, changed boot sessions, lost events and ambiguous
//! directory changes require a full reconciliation. Checkpoints never authorize
//! filesystem mutations.
use std::{
    io,
    path::{Path, PathBuf},
};

/// Opaque, versioned checkpoint. Its bytes may be stored with a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint(Vec<u8>);

impl Checkpoint {
    /// Return the underlying bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Marks a snapshot without a native journal cursor.
    pub fn untrusted() -> Self {
        Self(vec![0])
    }

    /// A cursor supplies hints and never proves that all changes were delivered.
    pub fn has_native_cursor(&self) -> bool {
        matches!(self.0.first(), Some(1 | 2))
    }

    /// Decode a checkpoint, rejecting invalid serialized data.
    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        if bytes == [0] {
            return Ok(Self::untrusted());
        }
        let valid_macos = bytes.len() == 1 + 16 + 64 + 8 + 8 + 8 && bytes[0] == 1;
        let valid_windows = bytes.len() == 1 + 32 + 8 + 8 && bytes[0] == 2;
        if !valid_macos && !valid_windows {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid event checkpoint",
            ));
        }
        Ok(Self(bytes.to_vec()))
    }
}

#[derive(Debug)]
/// Filesystem changes reported to the incremental index.
pub enum Changes {
    /// The native journal supplied change hints for incremental planning.
    Hints {
        /// Paths reported as changed by the native journal.
        paths: Vec<PathBuf>,
        /// Cursor to retain for the next reconciliation.
        checkpoint: Checkpoint,
    },
    /// The change stream cannot be trusted; perform a full scan.
    Reconcile,
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        os::unix::ffi::{OsStrExt, OsStringExt},
    };

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Cursor {
        uuid: [u8; 16],
        boot: [u8; 64],
        device: u64,
        root_inode: u64,
        event_id: u64,
    }

    unsafe extern "C" {
        fn veliqo_event_capture(path: *const c_char, out: *mut Cursor) -> i32;
        fn veliqo_event_replay(
            path: *const c_char,
            old: *const Cursor,
            callback: extern "C" fn(*mut c_void, *const c_char, u32),
            context: *mut c_void,
            out: *mut Cursor,
            physical: *mut c_char,
            capacity: usize,
        ) -> i32;
    }

    fn encode(cursor: Cursor) -> Checkpoint {
        let mut bytes = vec![1];
        bytes.extend(cursor.uuid);
        bytes.extend(cursor.boot);
        bytes.extend(cursor.device.to_le_bytes());
        bytes.extend(cursor.root_inode.to_le_bytes());
        bytes.extend(cursor.event_id.to_le_bytes());
        Checkpoint(bytes)
    }

    fn decode(checkpoint: &Checkpoint) -> Option<Cursor> {
        if checkpoint.as_bytes().first() != Some(&1) {
            return None;
        }
        Checkpoint::from_bytes(checkpoint.as_bytes()).ok()?;
        let b = checkpoint.as_bytes();
        Some(Cursor {
            uuid: b[1..17].try_into().ok()?,
            boot: b[17..81].try_into().ok()?,
            device: u64::from_le_bytes(b[81..89].try_into().ok()?),
            root_inode: u64::from_le_bytes(b[89..97].try_into().ok()?),
            event_id: u64::from_le_bytes(b[97..105].try_into().ok()?),
        })
    }

    pub fn capture(root: &Path) -> io::Result<Checkpoint> {
        let root = CString::new(root.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        let mut cursor = std::mem::MaybeUninit::<Cursor>::uninit();
        // The C function initializes the complete cursor on success.
        if unsafe { veliqo_event_capture(root.as_ptr(), cursor.as_mut_ptr()) } != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "persistent FSEvents unavailable for this volume",
            ));
        }
        Ok(encode(unsafe { cursor.assume_init() }))
    }

    struct Collected {
        paths: Vec<PathBuf>,
        invalid: bool,
    }
    // Called on the serial dispatch queue. The C wrapper drains that queue
    // before returning, so the context remains alive and exclusively accessed.
    extern "C" fn collect(context: *mut c_void, path: *const c_char, flags: u32) {
        // Directory, symlink, rename and unknown-kind changes need a walk.
        const ITEM_IS_FILE: u32 = 0x0001_0000;
        const ITEM_IS_DIR: u32 = 0x0002_0000;
        const ITEM_IS_SYMLINK: u32 = 0x0004_0000;
        const ITEM_RENAMED: u32 = 0x0000_0800;
        let collected = unsafe { &mut *context.cast::<Collected>() };
        if flags & ITEM_IS_FILE == 0
            || flags & (ITEM_IS_DIR | ITEM_IS_SYMLINK | ITEM_RENAMED) != 0
            || collected.paths.len() >= 8192
            || path.is_null()
        {
            if std::env::var_os("VELIQO_EVENT_DEBUG").is_some() {
                eprintln!("FSEvents ambiguous flags={flags:#x}");
            }
            collected.invalid = true;
            return;
        }
        let bytes = unsafe { CStr::from_ptr(path) }.to_bytes().to_vec();
        collected
            .paths
            .push(std::ffi::OsString::from_vec(bytes).into());
    }

    pub fn changes(root: &Path, checkpoint: &Checkpoint) -> io::Result<Changes> {
        let Some(old) = decode(checkpoint) else {
            return Ok(Changes::Reconcile);
        };
        let root = CString::new(root.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        let mut out = std::mem::MaybeUninit::<Cursor>::uninit();
        let mut physical = [0 as c_char; 4096];
        let mut collected = Collected {
            paths: Vec::new(),
            invalid: false,
        };
        // All pointers remain valid until replay stops and drains its queue.
        let result = unsafe {
            veliqo_event_replay(
                root.as_ptr(),
                &old,
                collect,
                (&mut collected as *mut Collected).cast(),
                out.as_mut_ptr(),
                physical.as_mut_ptr(),
                physical.len(),
            )
        };
        if result != 0 || collected.invalid {
            if std::env::var_os("VELIQO_EVENT_DEBUG").is_some() {
                eprintln!(
                    "FSEvents replay result={result}, ambiguous={}",
                    collected.invalid
                );
            }
            return Ok(Changes::Reconcile);
        }
        let physical = unsafe { CStr::from_ptr(physical.as_ptr()) }.to_bytes();
        let physical = PathBuf::from(std::ffi::OsString::from_vec(physical.to_vec()));
        let logical = Path::new(std::ffi::OsStr::from_bytes(root.as_bytes()));
        let mut paths = Vec::with_capacity(collected.paths.len());
        for path in collected.paths {
            // Device streams normally return mount-absolute paths. Reject
            // anything outside the verified root, including ambiguous paths.
            let Ok(relative) = path.strip_prefix(&physical) else {
                if std::env::var_os("VELIQO_EVENT_DEBUG").is_some() {
                    eprintln!("FSEvents path {:?} outside {:?}", path, physical);
                }
                return Ok(Changes::Reconcile);
            };
            if relative.as_os_str().is_empty()
                || relative
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Ok(Changes::Reconcile);
            }
            paths.push(logical.join(relative));
        }
        paths.sort();
        paths.dedup();
        Ok(Changes::Hints {
            paths,
            checkpoint: encode(unsafe { out.assume_init() }),
        })
    }
}

#[cfg(any(target_os = "windows", test))]
mod usn;
#[cfg(target_os = "windows")]
mod windows;

/// Capture a journal cursor before scanning. Delivery can lag live changes.
pub fn capture(root: &Path) -> io::Result<Checkpoint> {
    #[cfg(target_os = "macos")]
    {
        native::capture(root)
    }
    #[cfg(target_os = "windows")]
    {
        windows::capture(root)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = root;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "persistent change journal unavailable",
        ))
    }
}

/// Replay from a persisted checkpoint. Hints can lag live changes and never
/// establish completeness. A reconciliation result has no usable hints.
pub fn changes(root: &Path, checkpoint: &Checkpoint) -> io::Result<Changes> {
    #[cfg(target_os = "macos")]
    {
        native::changes(root, checkpoint)
    }
    #[cfg(target_os = "windows")]
    {
        windows::changes(root, checkpoint)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (root, checkpoint);
        Ok(Changes::Reconcile)
    }
}
