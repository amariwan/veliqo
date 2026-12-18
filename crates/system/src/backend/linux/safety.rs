//! Descriptor-bound authorization for Linux range sharing.

use super::{
    FIDEDUPERANGE, File, FileStamp, FilesystemBackend, Request, file_alignment, revalidate,
};
use std::ffi::CString;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;
use veliqo_domain::certificate::{
    Certificate, CertificateAction, Durability, Observation, Preconditions, SafetyBinding,
};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::safety::{
    DescriptorObservation, ExecutingTransaction, MutationOutcome, PlatformFailure, Postcondition,
    SafetyKernel, SafetyPlatform,
};

fn changed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "file or filesystem changed")
}

/// Read the filesystem's inode generation. Filesystems that cannot supply it
/// cannot authorize the experimental sharing path.
fn inode_generation(file: &File) -> io::Result<u32> {
    // Linux FS_IOC_GETVERSION is _IOR('v', 1, long); the result is an int.
    const GET_VERSION: libc::c_ulong = (2 << 30)
        | ((std::mem::size_of::<libc::c_long>() as libc::c_ulong) << 16)
        | ((b'v' as libc::c_ulong) << 8)
        | 1;
    let mut generation: libc::c_int = 0;
    if unsafe { libc::ioctl(file.as_raw_fd(), GET_VERSION, &mut generation) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if generation == 0 {
        return Err(changed());
    }
    Ok(generation as u32)
}

fn mount_id(file: &File) -> io::Result<u64> {
    let mut stat: libc::statx = unsafe { std::mem::zeroed() };
    // AT_EMPTY_PATH binds the mount ID to the open descriptor.
    if unsafe {
        libc::statx(
            file.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            libc::STATX_MNT_ID,
            &mut stat,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if stat.stx_mask & libc::STATX_MNT_ID == 0 || stat.stx_mnt_id == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "mount identity unavailable",
        ));
    }
    Ok(stat.stx_mnt_id)
}

fn metadata_hash(file: &File, hash: &mut blake3::Hasher) -> io::Result<()> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != unsafe { libc::geteuid() } {
        return Err(changed());
    }
    for value in [meta.mode(), meta.uid(), meta.gid()] {
        hash.update(&value.to_le_bytes());
    }
    // Include all readable extended attributes, including POSIX ACLs.
    let len = unsafe { libc::flistxattr(file.as_raw_fd(), std::ptr::null_mut(), 0) };
    if !(0..=1024 * 1024).contains(&len) {
        return Err(io::Error::other("cannot establish extended attributes"));
    }
    let mut names = vec![0u8; len as usize];
    let actual =
        unsafe { libc::flistxattr(file.as_raw_fd(), names.as_mut_ptr().cast(), names.len()) };
    if actual != len {
        return Err(changed());
    }
    let mut names: Vec<_> = names.split(|b| *b == 0).filter(|n| !n.is_empty()).collect();
    names.sort_unstable();
    for name in names {
        let name_c = CString::new(name).map_err(|_| changed())?;
        let size =
            unsafe { libc::fgetxattr(file.as_raw_fd(), name_c.as_ptr(), std::ptr::null_mut(), 0) };
        if !(0..=1024 * 1024).contains(&size) {
            return Err(io::Error::other("cannot establish extended attribute"));
        }
        let mut value = vec![0u8; size as usize];
        let read = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                name_c.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
            )
        };
        if read != size {
            return Err(changed());
        }
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(&(value.len() as u64).to_le_bytes());
        hash.update(&value);
    }
    Ok(())
}

fn content_hash(file: &File, length: u64) -> io::Result<[u8; 32]> {
    let mut hash = blake3::Hasher::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut offset = 0;
    while offset < length {
        let size = (length - offset).min(buffer.len() as u64) as usize;
        file.read_exact_at(&mut buffer[..size], offset)?;
        hash.update(&buffer[..size]);
        offset += size as u64;
    }
    if file.read_at(&mut [0], length)? != 0 {
        return Err(changed());
    }
    Ok(*hash.finalize().as_bytes())
}

struct Share<'a, B> {
    backend: &'a B,
    src: &'a File,
    dst: &'a File,
    source_path: &'a Path,
    target_path: &'a Path,
    source_stamp: &'a FileStamp,
    target_stamp: &'a FileStamp,
    request: Request,
    alignment: u64,
    epoch: u64,
    shared: u64,
}

impl<B: FilesystemBackend> Share<'_, B> {
    fn observation(&self, epoch: u64, before: bool) -> io::Result<DescriptorObservation> {
        if before {
            revalidate(self.backend, self.src, self.source_path, self.source_stamp)?;
            revalidate(self.backend, self.dst, self.target_path, self.target_stamp)?;
        }
        let source = self.backend.stamp_file(self.src)?;
        let target = self.backend.stamp_file(self.dst)?;
        let source_id = source.id.ok_or_else(changed)?;
        let target_id = target.id.ok_or_else(changed)?;
        let source_generation = inode_generation(self.src)?;
        let target_generation = inode_generation(self.dst)?;
        let mount = mount_id(self.src)?;
        if mount_id(self.dst)? != mount
            || file_alignment(self.src)? != Some(self.alignment)
            || file_alignment(self.dst)? != Some(self.alignment)
            || source_id == target_id
        {
            return Err(changed());
        }
        let mut metadata = blake3::Hasher::new();
        metadata.update(b"veliqo-linux-share-v1");
        metadata_hash(self.src, &mut metadata)?;
        metadata_hash(self.dst, &mut metadata)?;
        metadata.update(&source_id.volume.to_le_bytes());
        metadata.update(&source_id.file.to_le_bytes());
        metadata.update(&source_generation.to_le_bytes());
        metadata.update(&source.length.to_le_bytes());
        metadata.update(&self.request.src_offset.to_le_bytes());
        metadata.update(&self.request.dest_offset.to_le_bytes());
        metadata.update(&self.request.src_length.to_le_bytes());
        let mut filesystem = blake3::Hasher::new();
        filesystem.update(b"linux:fiduperange:synchronized:v1");
        filesystem.update(&mount.to_le_bytes());
        filesystem.update(&target_id.volume.to_le_bytes());
        filesystem.update(&self.alignment.to_le_bytes());
        let binding = SafetyBinding {
            metadata_hash: *metadata.finalize().as_bytes(),
            filesystem_hash: *filesystem.finalize().as_bytes(),
            durability: Durability::Synchronized,
        };
        let hash = content_hash(self.dst, target.length)?;
        if self.backend.stamp_file(self.src)? != source
            || self.backend.stamp_file(self.dst)? != target
        {
            return Err(changed());
        }
        let modified = self.dst.metadata()?;
        Ok(DescriptorObservation::new(
            epoch,
            target_id,
            target_generation,
            target.length,
            Some((modified.mtime(), modified.mtime_nsec())),
            target.change,
            hash,
        )
        .with_binding(binding))
    }
}

impl<B: FilesystemBackend> SafetyPlatform for Share<'_, B> {
    type Error = io::Error;
    fn filesystem_supports(&self, action: CertificateAction) -> bool {
        action == CertificateAction::Share
    }
    fn observe(&mut self, target: FileId) -> io::Result<DescriptorObservation> {
        self.epoch = self.epoch.checked_add(1).ok_or_else(changed)?;
        let live = self.observation(self.epoch, true)?;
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
        let live = self.observe(target).map_err(PlatformFailure::Unchanged)?;
        if transaction.action() != CertificateAction::Share || !transaction.matches(&live) {
            return Err(PlatformFailure::Unchanged(changed()));
        }
        // The kernel compares and shares while holding filesystem locks.
        if unsafe { libc::ioctl(self.src.as_raw_fd(), FIDEDUPERANGE, &mut self.request) } < 0 {
            return Err(PlatformFailure::Uncertain(io::Error::last_os_error()));
        }
        if self.request.status != 0
            || self.request.bytes_deduped == 0
            || self.request.bytes_deduped > self.request.src_length
        {
            return Err(PlatformFailure::Unchanged(io::Error::other(
                "range not shared",
            )));
        }
        self.shared = self.request.bytes_deduped;
        self.dst.sync_all().map_err(PlatformFailure::Uncertain)?;
        let post = self
            .observation(self.epoch, false)
            .map_err(PlatformFailure::Uncertain)?;
        Ok(Postcondition::new(
            post.identity(),
            post.length(),
            post.content_hash(),
            self.shared,
        )
        .with_binding(post.binding()))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn share<B: FilesystemBackend>(
    backend: &B,
    src: &File,
    dst: &File,
    source_path: &Path,
    target_path: &Path,
    source_stamp: &FileStamp,
    target_stamp: &FileStamp,
    request: Request,
    alignment: u64,
) -> (Request, io::Result<()>) {
    let mut platform = Share {
        backend,
        src,
        dst,
        source_path,
        target_path,
        source_stamp,
        target_stamp,
        request,
        alignment,
        epoch: 1,
        shared: 0,
    };
    let result = (|| {
        let initial = platform.observation(1, true)?;
        let observation = Observation {
            epoch: 1,
            revision: 1,
            policy_revision: 1,
            plan_id: u128::from(platform.request.src_offset),
            identity: initial.identity(),
            generation: initial.generation(),
            length: initial.length(),
            modified: initial.modified(),
            change: initial.change(),
            content_hash: initial.content_hash(),
            binding: initial.binding(),
        };
        let cert = Certificate::issue(
            observation,
            Preconditions {
                action: CertificateAction::Share,
                expected_content_hash: observation.content_hash,
                minimum_reclaim_bytes: platform.request.src_length,
            },
        )
        .map_err(io::Error::other)?;
        let verified = cert
            .verify_at(
                &Observation {
                    epoch: 2,
                    ..observation
                },
                1,
                1,
            )
            .map_err(io::Error::other)?;
        let mut kernel = SafetyKernel::new(1, 1);
        match kernel.execute(&verified, observation.identity, &mut platform) {
            Ok(MutationOutcome::Committed { .. }) => Ok(()),
            _ => Err(changed()),
        }
    })();
    (platform.request, result)
}
