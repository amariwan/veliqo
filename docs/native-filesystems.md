# Native filesystem backends

## Capabilities and mutation

`FilesystemBackend::capabilities` describes operations available to the
optimizer. `volume_features` describes native facilities detected on a volume.
`Conditional` means that the filesystem is a candidate and the native operation
may still refuse a particular file or range. `Unsupported` leaves the file alone.

Windows queries the volume through an open handle. NTFS compression and ReFS
block cloning are conditional on the corresponding volume flags. File identity
uses the native volume serial number and 128-bit file ID, with a volume GUID for
volume observations. ReFS staging creates a new exclusive delete-on-close
file, clones complete clusters in bounded requests and verifies the data. A
trailing partial cluster is copied. Sparse, compressed, encrypted and reparse
sources are declined. The staging file contains the unnamed data stream only.
It is never used for replacement. Existing ACLs, security descriptors, alternate
streams, timestamps and attributes remain on the original file. Portable
Windows mutation stays disabled until safe metadata-preserving replacement and
native concurrency tests are established.

Linux uses `FIDEDUPERANGE` on Btrfs and XFS. The kernel compares data before
sharing it. Veliqo checks descriptor and path identity, ownership, link count,
alignment and bounds, and revalidates between bounded requests. A partial result
reports only bytes accepted before cancellation, change or refusal. XFS must
have reflink enabled. Linux mutations are disabled in release builds. Debug
builds with `native-fs-validation` can exercise them only inside private named
test fixtures under `VELIQO_NATIVE_VALIDATION_ROOT`. This path is for native
validation, not a production opt-in. Other filesystems may reject the operation
even when the filesystem type is a candidate. OpenZFS mutation is disabled.

## Compression trials

`NativeBackend::evaluate_ntfs_compression` and
`NativeBackend::evaluate_btrfs_compression` perform opt-in, data-only trials
limited to 256 MiB or the caller's smaller limit. Both verify the copied data
and recheck the source. Cancellation is checked between I/O operations.

NTFS uses a new exclusive delete-on-close scratch file. Btrfs uses unnamed
`O_TMPFILE` inodes with per-inode compression policies on the same filesystem.
The source is never rewritten. In particular, Veliqo does not defragment
existing Btrfs files, which could break sharing with other files or snapshots.
The filesystem may decline compression for individual extents. A trial does
not preserve source metadata in the scratch file and cannot authorize replacing
the source.

## Storage observations

`allocated_bytes` includes allocation that may be shared. It is not exclusive
physical usage. On Btrfs, `st_blocks` can describe logical allocated blocks for
encoded extents. Veliqo returns unknown allocation for those files when FIEMAP
cannot supply the compressed physical length. The trial reports encoded logical
bytes separately. FIEMAP observations are bounded and do not force writeback.
Delayed allocation, unsupported mappings and uncertain extent flags yield
unknown results. Shared logical ranges can include data retained by snapshots.

On Btrfs, `backing_extent_bytes` additionally reports the data extent lengths
referenced by each file when the read-only tree search is permitted. The kernel
requires `CAP_SYS_ADMIN` for this query. The query checks logical coverage
against FIEMAP and returns unknown when it cannot establish the mapping.
Compression trials expose the same backing lengths when available. A shared
extent can appear in multiple files, so the scan sum can count it repeatedly.
These lengths exclude filesystem metadata and device replication. Windows and
XFS do not currently expose this metric through the backend.

Free space is sampled per volume, with Btrfs subvolumes grouped by filesystem
UUID. Background work, snapshots and unrelated processes can change these
values. Portable reports do not attribute a free-space change to Veliqo or
claim device-level recovery.

## Native tests

Run the integration suite on an explicitly disposable volume or directory.
The tests create their own subdirectories and remove their own files.

```sh
VELIQO_TEST_ROOT=/mnt/btrfs VELIQO_NATIVE_VALIDATION_ROOT=/mnt/btrfs \
  VELIQO_TEST_REQUIRE_FS=btrfs VELIQO_TEST_REQUIRE_DEDUPE=1 \
  cargo test -p veliqo --features native-fs-validation --test integration_fs --test native_backends --locked
```

For snapshot coverage, set `VELIQO_TEST_SUBVOL_ROOT` and
`VELIQO_TEST_SNAPSHOT_ROOT` to a Btrfs subvolume and its read-only snapshot,
each containing the same `fixture` file. The CI job creates these fixtures on
its temporary volume. Run the same command with `xfs` and an XFS root to test
reflink-enabled XFS. ext4 has no reflink support; the CI matrix runs it without
`VELIQO_TEST_REQUIRE_DEDUPE` to validate discovery, capability detection and
byte-level preservation.

Windows CI runs `native_backends` on NTFS. ReFS tests require a dedicated
self-hosted Windows runner labelled `refs`, with repository variable
`VELIQO_REFS_TEST_ROOT` pointing to a disposable ReFS directory. Start the
workflow manually with `test_refs` enabled. Native Windows results require that
runner or an equivalent native machine. No such runner is currently configured,
so ReFS staging remains outside release-supported functionality.
Cross-compilation does not validate Windows filesystem behavior.

Windows staging trials require the `native-fs-validation` feature, a debug
build and `VELIQO_NATIVE_VALIDATION_ROOT`. Trials are confined to newly created
scratch files beside the source in a named test directory under that root.
Release builds cannot enable these trials. Existing file mutation remains disabled.
