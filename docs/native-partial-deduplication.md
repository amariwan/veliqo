# Native partial deduplication

Enable the Linux range planner with `--partial-dedupe` alongside deduplication.
Use `--dry-run` to inspect the plan. The default whole-file path remains available.
The report distinguishes planned range bytes, kernel-accepted range bytes and
whole-file sharing. None of these is a measure of recovered device space.

## Pipeline

1. Scan regular files and record identity, length and change timestamps.
2. Stream FastCDC-style chunks through BLAKE3. Cache fingerprints in the existing
   SQLite index, keyed by identity, timestamps and chunk parameters. Large files
   use bounded pages stored in a single transaction; interrupted writes roll back.
   The reader validates coverage and the file identity before using cached data.
3. Index chunk hashes as hints for earlier files on the same volume. Keep the
   first and two recent source anchors for each fingerprint. Version names in
   the same directory and with the same extension (`-vN`, `_vN`, `(N)`) help
   break ties. Files can serve as both targets and sources for later files.
4. Coalesce adjacent matches, retain aligned interiors, and intersect them with
   allocated target extents that FIEMAP does not mark shared. Discard holes,
   uncertain mappings and overlapping target ranges. Choose sources by score
   with stable tie breaking; a target can use several sources.
5. Estimate the benefit from unshared allocated bytes. The policy charges for
   range count, fragmentation, comparison I/O, estimated chunking and hashing,
   expected write amplification and workload latency, and considers CPU and I/O
   headroom. It requires a minimum
   net saving. Workload and future writes are estimates from available evidence,
   not predictions of actual writes. The model conservatively charges half a
   read per target byte for chunking and hashing, even when cached or reused.
   This estimate penalizes sparse matches. The benchmark measures actual cold
   and cached costs. Compressed or uncertain target layouts are excluded.
6. Validate the complete plan, including source order, identities, volume,
   bounds, alignment and target overlap. Journal each pair and invoke the native
   compare-and-share primitive. Revalidate open descriptors and paths between
   requests. Stop and report partial results if the kernel refuses, the file
   changes or cancellation occurs.

Memory is bounded by the working set, index, range and file limits. Large files
are fully streamed as targets; only deterministic samples of contiguous blocks
are retained as source anchors. The index may omit matches when a limit is
reached, and the plan reports that it was capped. The SQLite retention budget
and pruning limit persistent growth; an individual streamed entry that exceeds
the configured index budget is not cached. Cache failures fall back to reading
the file. Fingerprints never authorize mutation.

## Native capability boundaries

| Filesystem | Partial sharing | Reason |
| --- | --- | --- |
| Linux Btrfs | Conditional | `FIDEDUPERANGE` compares and shares in the kernel. |
| Linux XFS | Conditional | Requires a reflink enabled volume and kernel acceptance. |
| macOS APFS | Disabled | Whole-file clones exist; no validated atomic range compare and share is available here. |
| Windows ReFS | Disabled | Block cloning can copy extents, but does not atomically compare the destination first. The existing scratch trial does not replace user files. |
| Other filesystems | Disabled | No validated native range operation. |

Linux requests use checked descriptors, regular files owned by the effective
user with one link, and bounded requests of at most 16 MiB. The kernel compares
content before sharing; it can reject any request. Short results are handled
explicitly. Sharing preserves normal file reads and writes through filesystem
copy on write. No file rewriting or custom chunk container is used.

On ReFS, enabling `FSCTL_DUPLICATE_EXTENTS_TO_FILE` for existing files would
require a proven way to exclude concurrent changes, including mapped writes,
through content verification and the clone operation. The scratch trial only
copies to a new file and verifies that copy; it does not establish those
guarantees for existing destinations. Partial sharing therefore remains off.

FIEMAP is read without forcing writeback. Unknown, encoded, inline, delayed or
otherwise unsuitable mappings are not eligible. Shared mappings can also
belong to snapshots. Filesystem metadata, replication, other references and
background work prevent an exact prediction of recovered device space.

## Benchmarks

Build and run the disposable benchmark:

```sh
cargo build --release -p veliqo --example bench_partial
target/release/examples/bench_partial
```

The default temporary directory may not support native sharing. Set
`VELIQO_BENCH_ROOT` to a disposable directory on the desired filesystem.
The benchmark creates and removes its own fixture directory and uses a separate
temporary home for its state. `VELIQO_BENCH_MIB` sets the base fixture size
(1–256 MiB, default 16); disk images are eight times that size. The fixtures
cover document versions, source snapshots, isolated backups, binary insertions
and deletions, model files and disk images. Each mode starts with fresh copies.

On Linux, the following script creates disposable loop volumes with Btrfs and
reflink enabled XFS. It requires root, loop mount support, and `mkfs.btrfs`,
`mkfs.xfs`, `mount`, `umount` and `mountpoint`:

```sh
sudo env VELIQO_BENCH_MIB=32 scripts/bench-native-volumes.sh \
  "$(pwd)/target/release/examples/bench_partial"
```

The output is JSON lines. It includes cold chunking and SQLite write throughput,
warm cache read time, database bytes per chunk, optimizer time, kernel accepted
logical bytes, allocated blocks, mapped shared bytes, extent counts and warm
random read p50/p95. File hashes are checked after optimization. Linux also
measures the union of FIEMAP physical data intervals within the isolated
filesystem. This excludes metadata and references outside the fixtures. Unknown
maps produce null. The script enables isolated volume free space deltas and
`syncfs` only for its disposable mounts; ordinary benchmark runs do not report
or synchronize volume free space.

`aligned_cross_file_reference_bytes` exhaustively compares aligned blocks in
the fresh fixtures. It counts allocated, unshared target blocks that match a
block in an earlier file, verifying hash matches byte for byte. Unsupported
layouts and runs exceeding the block limit produce null. `mapped_reference_fraction`
divides the observed reduction in mapped data by this reference when both are
available. Whole-file clones can also share an unaligned tail, so the fraction
can slightly exceed one. The reference omits policy costs and kernel rejection;
it is an upper bound for these fixtures, not a general guarantee of savings.
Reference calculation runs outside the optimizer timer and warms the file cache.

### Observed results

One run used 32 MiB base fixtures and 256 MiB disk images in Linux loop volumes
inside a container on an Apple Silicon host. Values below are bytes. Whole
deduplication saved zero mapped bytes in all cases except backups, where an
identical copy saved 33,554,432 bytes on both filesystems. Partial mode also
includes whole-file deduplication.

| Filesystem | Fixture | Kernel range bytes | Mapped data saved | Extents before → after | Warm p95 ns before → after |
| --- | --- | ---: | ---: | --- | --- |
| Btrfs | Documents | 67,047,424 | 67,047,424 | 3 → 7 | 1292 → 1416 |
| Btrfs | Source | 33,521,664 | 33,521,664 | 2 → 4 | 1875 → 1250 |
| Btrfs | Backup | 33,513,472 | 67,067,904 | 4 → 8 | 1375 → 1333 |
| Btrfs | Binary | 33,529,856 | 33,529,856 | 3 → 5 | 1583 → 1417 |
| Btrfs | Model | 33,529,856 | 33,529,856 | 2 → 4 | 1333 → 1417 |
| Btrfs | Disk image | 268,423,168 | 268,423,168 | 2 → 4 | 1916 → 1667 |
| XFS | Documents | 67,047,424 | 67,047,424 | 3 → 7 | 1708 → 1708 |
| XFS | Source | 33,521,664 | 33,521,664 | 2 → 6 | 1458 → 1666 |
| XFS | Backup | 33,513,472 | 67,067,904 | 4 → 12 | 1625 → 1750 |
| XFS | Binary | 33,529,856 | 33,529,856 | 3 → 7 | 1708 → 1583 |
| XFS | Model | 33,529,856 | 33,529,856 | 2 → 6 | 1500 → 1750 |
| XFS | Disk image | 268,423,168 | 268,423,168 | 2 → 6 | 1958 → 1959 |

Cold chunking with index writes ranged from 588 to 836 MiB/s; the database used
44.8–52.2 bytes per chunk. Btrfs volume free-space deltas were often zero even
when the mapped data union shrank. The Btrfs disk-image delta was 134,217,728
bytes. These observations do not establish device recovery. The latency
samples are 256 warm cached 4 KiB reads and are sensitive to scheduling; they
cannot establish cold or sustained access performance. The generated model and
disk images are synthetic, and results need validation on real workloads.

## Research

- [FastCDC, USENIX ATC 2016](https://www.usenix.org/conference/atc16/technical-sessions/presentation/xia)
- [A Study of Practical Deduplication, FAST 2011](https://www.usenix.org/conference/fast11/study-practical-deduplication)
- [Linux FIDEDUPERANGE](https://man7.org/linux/man-pages/man2/ioctl_fideduperange.2.html)
- [Linux FIEMAP](https://www.kernel.org/doc/html/latest/filesystems/fiemap.html)
- [duperemove](https://github.com/markfasheh/duperemove) and
  [bees](https://github.com/Zygo/bees): examples of persistent and bounded
  deduplication indexes.
- [Windows block cloning](https://learn.microsoft.com/en-us/windows/win32/fileio/block-cloning)
