//! Descriptor-based authorization for every APFS replacement, including retries.

use super::{
    DirFd, Identity, Replaced, Tmp, UncertainMutation, changed, same_contents, sys, unchanged_fd,
    unsupported,
};
use std::ffi::{CStr, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use veliqo_domain::certificate::{
    Certificate, CertificateAction, Durability, Observation, Preconditions, SafetyBinding,
};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::safety::{
    DescriptorObservation, ExecutingTransaction, MutationOutcome, PlatformFailure, Postcondition,
    SafetyKernel, SafetyPlatform,
};

// The native gate is bound to the current implementation's policy. Certificates
// are issued from live descriptors immediately before use and never persisted.
const INDEX_REVISION: u64 = 1;
const POLICY_REVISION: u64 = 1;

fn hash_content(fd: &OwnedFd, length: u64) -> io::Result<[u8; 32]> {
    let file = std::fs::File::from(fd.try_clone()?);
    let mut hash = blake3::Hasher::new();
    let mut buf = vec![0; 64 * 1024];
    let mut offset = 0;
    while offset < length {
        let n = (length - offset).min(buf.len() as u64) as usize;
        file.read_exact_at(&mut buf[..n], offset)?;
        hash.update(&buf[..n]);
        offset += n as u64;
    }
    let mut extra = [0];
    if file.read_at(&mut extra, length)? != 0 {
        return Err(changed());
    }
    Ok(*hash.finalize().as_bytes())
}

fn metadata_hash(fd: &OwnedFd) -> io::Result<[u8; 32]> {
    let raw = fd.as_raw_fd();
    let st = sys::fstat(raw)?;
    if st.st_nlink != 1 || sys::has_acl(raw)? {
        return Err(unsupported(
            "hardlinks or ACLs cannot be preserved by replacement",
        ));
    }
    let times = sys::get_times(raw)?;
    let mut attrs = sys::list_xattrs(raw)?;
    let compressed = st.st_flags & libc::UF_COMPRESSED != 0;
    if compressed {
        attrs.retain(|(name, _)| {
            name.as_c_str() != sys::XATTR_DECMPFS && name.as_c_str() != sys::XATTR_RESOURCE_FORK
        });
    } else if attrs
        .iter()
        .any(|(name, _)| name.as_c_str() == sys::XATTR_RESOURCE_FORK)
    {
        return Err(unsupported("resource fork cannot be preserved"));
    }
    attrs.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut h = blake3::Hasher::new();
    h.update(&u32::from(st.st_mode).to_le_bytes());
    h.update(&st.st_uid.to_le_bytes());
    h.update(&st.st_gid.to_le_bytes());
    h.update(&(st.st_flags & !libc::UF_COMPRESSED).to_le_bytes());
    // Reads can advance atime, including the reads needed to establish the digest.
    // It is restored separately on the staged inode after verification.
    for t in [times.crtime, times.mtime, times.addedtime] {
        h.update(&t.sec.to_le_bytes());
        h.update(&t.nsec.to_le_bytes());
    }
    for (name, value) in attrs {
        h.update(&(name.as_bytes().len() as u64).to_le_bytes());
        h.update(name.as_bytes());
        h.update(&(value.len() as u64).to_le_bytes());
        h.update(&value);
    }
    Ok(*h.finalize().as_bytes())
}

fn filesystem_hash(dir: &DirFd<'_>, fd: &OwnedFd) -> io::Result<[u8; 32]> {
    let st = sys::fstat(fd.as_raw_fd())?;
    let parent = sys::fstat(dir.raw())?;
    if st.st_dev != parent.st_dev {
        return Err(unsupported("target crosses a mount boundary"));
    }
    let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(fd.as_raw_fd(), &mut fs) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let name = unsafe { CStr::from_ptr(fs.f_fstypename.as_ptr()) };
    if name.to_bytes() != b"apfs" || fs.f_flags & libc::MNT_RDONLY as u32 != 0 {
        return Err(unsupported("writable APFS is required"));
    }
    let mut h = blake3::Hasher::new();
    h.update(b"apfs:swap:metadata:single-link:v1");
    h.update(&st.st_dev.to_le_bytes());
    h.update(name.to_bytes());
    Ok(*h.finalize().as_bytes())
}

pub(super) fn observe_named(
    dir: &DirFd<'_>,
    name: &OsStr,
    epoch: u64,
    durability: Durability,
) -> io::Result<DescriptorObservation> {
    let fd = dir.open_file(name)?;
    let before = Identity::of(&fd)?;
    if before.generation == 0 {
        return Err(unsupported("mapped for writing"));
    }
    let st = sys::fstat(fd.as_raw_fd())?;
    let hash = hash_content(&fd, before.size)?;
    let binding = SafetyBinding {
        metadata_hash: metadata_hash(&fd)?,
        filesystem_hash: filesystem_hash(dir, &fd)?,
        durability,
    };
    unchanged_fd(&fd, before)?;
    let named = dir.open_file(name)?;
    let named_stat = sys::fstat(named.as_raw_fd())?;
    if st.st_dev != named_stat.st_dev || st.st_ino != named_stat.st_ino {
        return Err(changed());
    }
    Ok(DescriptorObservation::new(
        epoch,
        FileId {
            volume: u64::from(st.st_dev as u32),
            file: u128::from(st.st_ino),
        },
        before.generation,
        before.size,
        Some((before.mtime.sec, before.mtime.nsec)),
        Some((before.ctime.sec, before.ctime.nsec)),
        hash,
    )
    .with_binding(binding))
}

struct NativeSwap<'d> {
    dir: &'d DirFd<'d>,
    name: OsString,
    tmp: Option<Tmp<'d>>,
    original: Option<OwnedFd>,
    expected: Identity,
    action: CertificateAction,
    durability: Durability,
    epoch: u64,
    keep_open: bool,
    result: Option<(Replaced, Option<OwnedFd>)>,
    error: Option<io::Error>,
}

impl SafetyPlatform for NativeSwap<'_> {
    type Error = io::Error;

    fn filesystem_supports(&self, action: CertificateAction) -> bool {
        action == self.action
    }

    fn observe(&mut self, target: FileId) -> io::Result<DescriptorObservation> {
        self.epoch = self.epoch.checked_add(1).ok_or_else(changed)?;
        let live = observe_named(self.dir, &self.name, self.epoch, self.durability)?;
        if live.identity() != target {
            return Err(changed());
        }
        Ok(live)
    }

    fn mutate(
        &mut self,
        target: FileId,
        transaction: &ExecutingTransaction,
    ) -> Result<Postcondition, PlatformFailure<io::Error>> {
        let check = self.observe(target).and_then(|live| {
            if transaction.action() != self.action || !transaction.matches(&live) {
                return Err(changed());
            }
            Ok(())
        });
        if let Err(error) = check {
            return Err(PlatformFailure::Unchanged(error));
        }
        let tmp = self
            .tmp
            .take()
            .ok_or_else(|| PlatformFailure::Unchanged(changed()))?;
        let original = self
            .original
            .take()
            .ok_or_else(|| PlatformFailure::Unchanged(changed()))?;
        match tmp.perform_replace(
            &self.name,
            original,
            self.expected,
            self.keep_open,
            Some(transaction),
        ) {
            Ok(result) => self.result = Some(result),
            Err(error) => {
                self.error = Some(error);
                return Err(PlatformFailure::Uncertain(changed()));
            }
        }
        let installed = self
            .dir
            .open_file(&self.name)
            .map_err(PlatformFailure::Uncertain)?;
        let times = sys::get_times(installed.as_raw_fd()).map_err(PlatformFailure::Uncertain)?;
        let post = observe_named(self.dir, &self.name, self.epoch, self.durability)
            .map_err(PlatformFailure::Uncertain)?;
        let stat = sys::fstat(installed.as_raw_fd()).map_err(PlatformFailure::Uncertain)?;
        if post.identity().file != u128::from(stat.st_ino) {
            return Err(PlatformFailure::Uncertain(changed()));
        }
        sys::set_times(installed.as_raw_fd(), &times).map_err(PlatformFailure::Uncertain)?;
        let restored = sys::get_times(installed.as_raw_fd()).map_err(PlatformFailure::Uncertain)?;
        if restored.atime != times.atime {
            return Err(PlatformFailure::Uncertain(changed()));
        }
        sys::fsync(installed.as_raw_fd()).map_err(PlatformFailure::Uncertain)?;
        Ok(
            Postcondition::new(post.identity(), post.length(), post.content_hash(), 0)
                .with_binding(post.binding()),
        )
    }
}

pub(super) fn replace<'d>(
    tmp: Tmp<'d>,
    name: &OsStr,
    original: OwnedFd,
    expected: Identity,
    keep_open: bool,
    action: CertificateAction,
    durability: Durability,
) -> io::Result<(Replaced, Option<OwnedFd>)> {
    unchanged_fd(&original, expected)?;
    let dir = tmp.dir;
    let initial = observe_named(dir, name, 1, durability)?;
    if initial.identity().file != u128::from(expected.ino) {
        return Err(changed());
    }
    let observation = Observation {
        epoch: 1,
        revision: INDEX_REVISION,
        identity: initial.identity(),
        generation: initial.generation(),
        length: initial.length(),
        modified: initial.modified(),
        change: initial.change(),
        content_hash: initial.content_hash(),
        binding: initial.binding(),
        policy_revision: POLICY_REVISION,
        plan_id: u128::from(expected.ino),
    };
    let certificate = Certificate::issue(
        observation,
        Preconditions {
            action,
            expected_content_hash: observation.content_hash,
            minimum_reclaim_bytes: 1,
        },
    )
    .map_err(io::Error::other)?;
    let witness = certificate
        .verify_at(
            &Observation {
                epoch: 2,
                ..observation
            },
            INDEX_REVISION,
            POLICY_REVISION,
        )
        .map_err(io::Error::other)?;
    let mut platform = NativeSwap {
        dir,
        name: name.to_owned(),
        tmp: Some(tmp),
        original: Some(original),
        expected,
        action,
        durability,
        epoch: 1,
        keep_open,
        result: None,
        error: None,
    };
    let mut kernel = SafetyKernel::new(INDEX_REVISION, POLICY_REVISION);
    match kernel.execute(&witness, observation.identity, &mut platform) {
        Ok(MutationOutcome::Committed { .. }) => platform.result.take().ok_or_else(changed),
        Ok(MutationOutcome::Aborted) => Err(changed()),
        Err(error) => {
            let cause = platform
                .error
                .take()
                .unwrap_or_else(|| io::Error::other(format!("{error:?}")));
            if kernel.state() == veliqo_domain::safety::KernelState::RecoveryRequired {
                if let Some((Replaced::KeptChanged(path), _)) = platform.result.take() {
                    eprintln!("Veliqo retained the replaced file at {}", path.display());
                }
                Err(io::Error::other(UncertainMutation(cause)))
            } else {
                Err(cause)
            }
        }
    }
}

/// Check the staged inode and its logical contents before the swap.
pub(super) fn check_staged(
    dir: &DirFd<'_>,
    name: &CStr,
    original: &OwnedFd,
    transaction: &ExecutingTransaction,
) -> io::Result<OwnedFd> {
    let staged = dir.open_file(std::ffi::OsStr::from_bytes(name.to_bytes()))?;
    let st = sys::fstat(staged.as_raw_fd())?;
    if st.st_nlink != 1 {
        return Err(unsupported("staged file has multiple links"));
    }
    if !same_contents(
        original,
        &staged,
        st.st_size.try_into().map_err(|_| changed())?,
    )? {
        return Err(unsupported("staged content differs"));
    }
    if metadata_hash(&staged)? != transaction.binding().metadata_hash {
        return Err(unsupported("staged metadata differs"));
    }
    if filesystem_hash(dir, &staged)? != transaction.binding().filesystem_hash {
        return Err(unsupported("staged filesystem differs"));
    }
    match transaction.binding().durability {
        Durability::Synchronized => sys::fsync(staged.as_raw_fd())?,
        Durability::Barrier => sys::barrier_fsync(staged.as_raw_fd())?,
    }
    Ok(staged)
}

pub(super) fn check_installed(
    dir: &DirFd<'_>,
    name: &CStr,
    staged: &OwnedFd,
    original: &OwnedFd,
    transaction: &ExecutingTransaction,
    size: u64,
) -> io::Result<()> {
    let named = dir.open_file(std::ffi::OsStr::from_bytes(name.to_bytes()))?;
    let a = sys::fstat(named.as_raw_fd())?;
    let b = sys::fstat(staged.as_raw_fd())?;
    if a.st_dev != b.st_dev
        || a.st_ino != b.st_ino
        || !same_contents(original, &named, size)?
        || metadata_hash(&named)? != transaction.binding().metadata_hash
        || filesystem_hash(dir, &named)? != transaction.binding().filesystem_hash
    {
        return Err(changed());
    }
    let times = sys::get_times(original.as_raw_fd())?;
    sys::set_times(named.as_raw_fd(), &times)?;
    if sys::get_times(named.as_raw_fd())?.atime != times.atime {
        return Err(changed());
    }
    sys::fsync(named.as_raw_fd())?;
    sys::fsync(dir.raw())
}

use std::os::unix::ffi::OsStrExt;
