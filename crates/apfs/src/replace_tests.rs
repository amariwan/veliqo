use super::*;
use crate::compress::tests::{scanned, scanned_dir, tempdir};
use std::cell::RefCell;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

thread_local! {
    /// Runs between the last check and the swap of the next replacement on this thread.
    pub(crate) static BEFORE_SWAP: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    /// When set, the next swap on this thread fails once (fault injection).
    pub(crate) static FAIL_NEXT_SWAP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Arms a one-shot swap failure on this thread.
pub(crate) fn arm_swap_failure() {
    FAIL_NEXT_SWAP.with(|armed| armed.set(true));
}

pub(crate) fn take_swap_failure() -> bool {
    FAIL_NEXT_SWAP.with(|armed| armed.replace(false))
}

/// Clears an armed swap failure that was never consumed, so it cannot
/// leak into the next test running on this thread.
pub(crate) fn disarm_swap_failure() {
    FAIL_NEXT_SWAP.with(|armed| armed.set(false));
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn dir_mtime(dir: &Path) -> Timespec {
    let fd = sys::open(dir, libc::O_RDONLY).unwrap();
    sys::mtime_of(&sys::fstat(fd.as_raw_fd()).unwrap())
}

/// Replaces `path` with a new file containing `new`, running `before_swap` between the last
/// check and the swap. Returns how it went and the directory's modification time afterwards.
fn replace_with(
    path: &Path,
    new: &[u8],
    before_swap: impl FnOnce() + 'static,
) -> (Replaced, Timespec) {
    let dirs = scanned_dir(path);
    let touched = TouchedDirs::new();
    let f = scanned(path);
    let replaced = {
        let dir = DirFd::open(&dirs, 0, &touched).unwrap();
        let orig = dir.open_file(&f.name).unwrap();
        let (tmp, tfd) = Tmp::new_file(&dir).unwrap();
        std::fs::File::from(tfd).write_all(new).unwrap();
        BEFORE_SWAP.set(Some(Box::new(before_swap)));
        let (replaced, _) = tmp.replace(&f.name, orig, (&f).into(), false).unwrap();
        replaced
    };
    touched.restore(&dirs);
    (replaced, dir_mtime(path.parent().unwrap()))
}

#[test]
fn file_names_cannot_escape_the_open_directory() {
    for name in ["", ".", "..", "../file", "/file", "dir/file", "bad\0name"] {
        assert!(cname(OsStr::new(name)).is_err(), "{name:?}");
    }
    assert!(cname(OsStr::new("ordinary file")).is_ok());
}

#[test]
fn compares_every_byte_and_both_lengths() {
    let root = tempdir();
    let left = root.join("left");
    let right = root.join("right");
    let mut data = vec![0x55; 128 * 1024 + 1];
    std::fs::write(&left, &data).unwrap();
    std::fs::write(&right, &data).unwrap();
    let a = sys::open(&left, libc::O_RDONLY).unwrap();
    let b = sys::open(&right, libc::O_RDONLY).unwrap();
    let size = data.len() as u64;
    assert!(same_contents(&a, &b, size).unwrap());
    assert!(!same_contents(&a, &b, size - 1).unwrap());
    for offset in [0, 65_536, data.len() - 1] {
        data[offset] ^= 1;
        std::fs::write(&right, &data).unwrap();
        assert!(!same_contents(&a, &b, size).unwrap(), "{offset}");
        data[offset] ^= 1;
    }
    std::fs::write(&right, b"").unwrap();
    assert!(!same_contents(&a, &b, size).unwrap());
    std::fs::write(&left, b"").unwrap();
    assert!(same_contents(&a, &b, 0).unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn refuses_mutation_in_a_directory_writable_by_others() {
    let root = tempdir();
    let path = root.join("file");
    std::fs::write(&path, b"original").unwrap();
    let dirs = scanned_dir(&path);
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o777)).unwrap();
    let touched = TouchedDirs::new();
    let dir = DirFd::open(&dirs, 0, &touched).unwrap();
    assert!(Tmp::new_file(&dir).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"original");
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
}

#[test]
fn refuses_a_file_from_another_volume() {
    let root = tempdir();
    let path = root.join("file");
    std::fs::write(&path, b"original").unwrap();
    let mut file = scanned(&path);
    let fd = sys::open(&path, libc::O_RDONLY).unwrap();
    assert!(unchanged_file(&fd, &file).is_ok());
    file.dev ^= 1;
    assert!(unchanged_file(&fd, &file).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"original");
}

#[test]
fn cleanup_preserves_a_replaced_temporary_entry_and_reports_it() {
    let root = tempdir();
    let path = root.join("file");
    std::fs::write(&path, b"original").unwrap();
    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let dir = DirFd::open(&dirs, 0, &touched).unwrap();
    let (tmp, fd) = Tmp::new_file(&dir).unwrap();
    let temporary_path = dir.path_of(&tmp.name);
    let saved_path = root.join("saved");
    std::fs::rename(&temporary_path, &saved_path).unwrap();
    std::fs::write(&temporary_path, b"foreign").unwrap();
    drop(tmp);
    drop(fd);
    let failures = touched.restore_checked(&dirs);
    assert!(
        failures
            .iter()
            .any(|failure| failure.operation == "temporary file cleanup")
    );
    assert_eq!(std::fs::read(&temporary_path).unwrap(), b"foreign");
    assert!(saved_path.exists());
}

#[test]
fn reports_directory_reopening_failures() {
    let touched = TouchedDirs::new();
    touched.state.lock().unwrap().insert(
        42,
        DirState {
            last: Timespec::default(),
            foreign: false,
        },
    );
    let failures = touched.restore_checked(&[]);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].operation, "directory reopening");
    assert_eq!(failures[0].error.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn restores_the_directory_modification_time() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    let before = dir_mtime(&dir);

    let (replaced, after) = replace_with(&path, b"new", || {});
    assert!(matches!(replaced, Replaced::Clean));
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert_eq!(names(&dir), ["file"]);
    assert_eq!(after, before);
}

#[test]
fn keeps_a_file_written_to_during_the_replacement() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    let p = path.clone();
    let (replaced, _) = replace_with(&path, b"new", move || {
        let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
        f.write_all(b" and appended").unwrap();
        f.sync_all().unwrap();
    });

    let kept = dir.join("file.veliqo-changed");
    assert!(
        matches!(replaced, Replaced::KeptChanged(ref p) if *p == std::fs::canonicalize(&kept).unwrap())
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert_eq!(std::fs::read(&kept).unwrap(), b"old and appended");
    assert_eq!(names(&dir), ["file", "file.veliqo-changed"]);
}

#[test]
fn keeps_a_file_saved_over_it_during_the_replacement() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    let before = dir_mtime(&dir);
    let (p, d) = (path.clone(), dir.clone());
    let (replaced, after) = replace_with(&path, b"new", move || {
        std::fs::write(d.join("saved"), b"saved by an editor").unwrap();
        std::fs::rename(d.join("saved"), p).unwrap();
    });

    assert!(matches!(replaced, Replaced::KeptChanged(_)));
    assert_eq!(
        std::fs::read(dir.join("file.veliqo-changed")).unwrap(),
        b"saved by an editor"
    );
    assert_ne!(after, before, "the directory changed, so its time stays");
}

#[test]
fn keeps_a_file_written_to_with_its_old_modification_time() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    let mtime =
        sys::mtime_of(&sys::fstat(sys::open(&path, libc::O_RDONLY).unwrap().as_raw_fd()).unwrap());
    let p = path.clone();
    let (replaced, _) = replace_with(&path, b"new", move || {
        std::fs::write(&p, b"OLD").unwrap();
        let fd = sys::open(&p, libc::O_RDWR).unwrap();
        sys::set_mtime_fd(fd.as_raw_fd(), mtime).unwrap();
    });

    assert!(matches!(replaced, Replaced::KeptChanged(_)));
    assert_eq!(
        std::fs::read(dir.join("file.veliqo-changed")).unwrap(),
        b"OLD"
    );
}

#[test]
fn keeps_a_file_whose_permissions_changed() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    let p = path.clone();
    let (replaced, _) = replace_with(&path, b"new", move || {
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    });

    assert!(matches!(replaced, Replaced::KeptChanged(_)));
    let kept = std::fs::metadata(dir.join("file.veliqo-changed")).unwrap();
    assert_eq!(kept.permissions().mode() & 0o777, 0o600);
}

fn macl(path: &Path) -> Option<Vec<u8>> {
    let fd = sys::open(path, libc::O_RDONLY).unwrap();
    let mut value = vec![0u8; 1024];
    let n = unsafe {
        libc::fgetxattr(
            fd.as_raw_fd(),
            c"com.apple.macl".as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    (n >= 0).then(|| value[..n as usize].to_vec())
}

/// A `com.apple.macl` value with one app grant.
fn grant(app: u8) -> Vec<u8> {
    let mut v = vec![0u8; 72];
    v[..2].copy_from_slice(&[0x06, 0x00]);
    v[2..18].fill(app);
    v
}

#[test]
fn the_app_grants_stay_with_the_name() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    let fd = sys::open(&path, libc::O_RDONLY).unwrap();
    sys::set_xattr(fd.as_raw_fd(), c"com.apple.macl", &grant(1), 0, 0).unwrap();
    drop(fd);
    let d = dir.clone();
    let (replaced, _) = replace_with(&path, b"new", move || {
        let tmp = names(&d).into_iter().find(|n| n.starts_with(TMP_MARKER));
        let fd = sys::open(&d.join(tmp.unwrap()), libc::O_RDONLY).unwrap();
        sys::set_xattr(fd.as_raw_fd(), c"com.apple.macl", &grant(2), 0, 0).unwrap();
    });

    assert!(matches!(replaced, Replaced::Clean));
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert_eq!(macl(&path), Some(grant(1)));
    assert_eq!(names(&dir), ["file"]);
}

#[test]
fn keeps_a_changed_file_under_a_free_name() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    std::fs::write(dir.join("file.veliqo-changed"), b"kept before").unwrap();
    let p = path.clone();
    let (replaced, _) = replace_with(&path, b"new", move || {
        std::fs::OpenOptions::new()
            .append(true)
            .open(p)
            .unwrap()
            .write_all(b" and appended")
            .unwrap();
    });

    let kept = dir.join("file.veliqo-changed.2");
    assert!(
        matches!(replaced, Replaced::KeptChanged(ref p) if *p == std::fs::canonicalize(&kept).unwrap())
    );
    assert_eq!(std::fs::read(&kept).unwrap(), b"old and appended");
    assert_eq!(
        std::fs::read(dir.join("file.veliqo-changed")).unwrap(),
        b"kept before"
    );
}

#[test]
fn puts_the_file_back_if_another_file_takes_the_temporary_name() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    let d = dir.clone();
    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let f = scanned(&path);
    let res = {
        let dir = DirFd::open(&dirs, 0, &touched).unwrap();
        let orig = dir.open_file(&f.name).unwrap();
        let (t, tfd) = Tmp::new_file(&dir).unwrap();
        std::fs::File::from(tfd).write_all(b"new").unwrap();
        BEFORE_SWAP.set(Some(Box::new(move || {
            let tmp = names(&d).into_iter().find(|n| n.starts_with(TMP_MARKER));
            std::fs::write(d.join("other"), b"other").unwrap();
            std::fs::rename(d.join("other"), d.join(tmp.unwrap())).unwrap();
        })));
        t.replace(&f.name, orig, (&f).into(), false)
    };

    assert!(res.is_err_and(|e| e.get_ref().is_some_and(|e| e.is::<Changed>())));
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    assert_eq!(names(&dir).len(), 2, "the other file is not removed");
}

#[test]
fn refuses_a_file_mapped_for_writing() {
    let dir = tempdir();
    let path = dir.join("file");
    std::fs::write(&path, b"old").unwrap();
    let f = scanned(&path);
    let fd = sys::open(&path, libc::O_RDWR).unwrap();
    let map = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            3,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    assert_ne!(map, libc::MAP_FAILED);
    drop(fd);
    unsafe { map.cast::<u8>().write_volatile(b'O') };

    let dirs = scanned_dir(&path);
    let touched = TouchedDirs::new();
    let dir = DirFd::open(&dirs, 0, &touched).unwrap();
    let orig = dir.open_file(&f.name).unwrap();
    let (t, tfd) = Tmp::new_file(&dir).unwrap();
    std::fs::File::from(tfd).write_all(b"new").unwrap();
    let res = t.replace(&f.name, orig, (&f).into(), false);
    unsafe { libc::munmap(map, 3) };

    assert!(res.is_err_and(|e| e.get_ref().is_some_and(|e| e.is::<Unsupported>())));
    assert_eq!(std::fs::read(&path).unwrap(), b"Old");
}
