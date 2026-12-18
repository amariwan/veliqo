# Content index

The content index is the durable fingerprint store used by planning. It is a
disposable cache: losing or rebuilding it costs hashing and walking time, never
user data. A cached entry is a hint for choosing candidates. Every mutation is
still decided by the native backend after it revalidates identity and compares
content.

Implementation: `crates/persistence/src/index.rs` (storage),
`crates/persistence/src/incremental.rs` (change reconciliation),
`crates/core/src/portable.rs` (`scan_with_tree`), `crates/veliqo/src/watch.rs`
(change source).

## What is stored

One SQLite database (WAL mode), schema version 10. The portable scan uses
these tables:

| table | key | contents |
| --- | --- | --- |
| `files` | `(volume, file)` | length, mtime, ctime, generation, chunk params, encoded chunk fingerprints, whole-file BLAKE3 digest, last run seen |
| `tree` | `path` | identity, kind, length, mtime, ctime, generation, last run seen |
| `volumes` | `volume` | filesystem identity, anchor path, last run seen |
| `dirty` | `path` | paths whose cached listing must not be trusted |
| `meta` | `key` | run counter, clean-shutdown flag |

Chunk fingerprints are packed records (offset, length, digest); the file key
contains no path, so a rename keeps its cached work. `tree` is the path to
identity map that makes a scan incremental. `generation` is zero where the
platform exposes no inode generation; it is carried through the schema and the
`TreeEntry` contract so Windows file references can fill it.

## Why SQLite

SQLite was already the persistence choice for this index, and the requirements
reinforce it: crash recovery through a WAL, cross-process locking with a busy
timeout, bounded page-cache memory, SQL for pruning and range deletes, and a
well-tested corruption story (`quick_check`, application id). `redb` remains a
fine pure-Rust alternative, but it would leave recovery, concurrent writers,
migration and budget enforcement to this crate. No measurement here justifies
that switch, so no storage engine is changed.

## Identity and trust

* A fingerprint is valid only for the exact `(volume, file, length, mtime,
  ctime)` it was recorded with. Any difference is a miss.
* Device numbers are reused across mounts. `observe_volume` stores a
  filesystem identity per device number and discards every row of that volume
  when it changes.
* The `tree` is only consulted while its trust flag is up. The flag is never
  persisted: each process starts untrusted, and only a live change watcher that
  covered the interval may raise it. Offline changes therefore always trigger a
  full walk.

## Incremental reconciliation

A watcher reports changes. `ChunkIndex::reconcile` folds one complete batch
into the index atomically:

* `Modified`, `Removed`, `Remounted`: drop the path's recorded subtree and mark
  the whole ancestor chain dirty, so the parent listings are re-read rather
  than streamed from a cached listing that cannot know about new entries.
* `Renamed { from, to }`: both endpoints are invalidated.
* `Overflow`: the tree is discarded and trust stays down until a full scan
  finishes.

`watch.rs` already treats native events as hints: queue overflow, watcher
errors, rescan requests, a rearmed watcher, or a changed watch root set the loss
marker and trigger a full rescan. It now also carries that knowledge into the
index as `IncrementalHints::{None, Tracked, Lost}`.

A trusted, unchanged directory is streamed from `tree` in bounded batches
instead of being listed and statted again; unchanged files keep their recorded
stamps. Anything dirty, missing, or mismatched falls back to a normal walk.

## Memory, batching, budgets

* The page cache is bounded by `IndexConfig::memory_kib` (default 16 MiB).
* Writes and subtree streams use bounded batches (`record_many`,
  `store_chunks_many`, `store_content_hash_many`, 1024 rows per streamed read).
  The index never loads the whole table into memory.
* `prune` removes rows from old runs and enforces `max_entries` / `max_bytes`,
  shedding the least recently seen file rows first and then tree rows.
* `compact` runs `incremental_vacuum` and `PRAGMA optimize`.

## Corruption and recovery

The database carries an application id and a schema version. Foreign files are
never modified. On open, a database whose clean-shutdown flag is unset is
verified with `quick_check`; a damaged owned database is kept intact and a
replacement is created beside it (`*.recovered-v1`), which is an automatic
reconstruction. Older owned schemas are migrated in place in one transaction;
newer schemas are rejected so an old binary never rewrites them.

## Measured behaviour

Historical results from `cargo run --release -p veliqo --example bench_index`
(Apple Silicon, APFS, release build). The harness simulates a trusted unchanged
tree; these ratios do not measure complete optimization runs. Repeat them with
`cargo xtask benchmark trust`:

| | 4 000 files, 38 MiB | 50 000 files, 476 MiB |
| --- | --- | --- |
| initial index | 64 ms (62 496 files/s) | 926 ms (54 008 files/s) |
| unchanged scan | 14x faster (26 -> 1.8 ms) | 14x faster (448 -> 32 ms) |
| 1% modified scan | 16x faster | 13x faster |
| 5% modified scan | 16x faster | 14x faster |
| 10% modified scan | 16x faster | 14x faster |
| end-to-end unchanged | 3.9x faster | 4.0x faster |
| content reads avoided | 4 000 / 4 000 | 50 000 / 50 000 |
| batched hash lookup | 0.8 us/file | 0.9 us/file |
| storage overhead | 7.9% of data | 7.6% of data |
| peak memory | 25 MiB | 182 MiB |
| rebuild after discard | 26 ms | 456 ms |
| recovery of a damaged copy | 2.4 ms | 2.3 ms |

Peak memory includes read-only file pages of the dataset, so it is not all
avoidable: the index itself keeps a bounded 16 MiB page cache and streams rows.

These historical scan ratios apply only to the simulated tree. The planner
validates every cached digest against a fresh stat before using it. The original
source revisions and raw samples for this table are unavailable. See the
[native verification capture](../trust/reproducibility.md) for a later run,
including the lower total ratios.

Earlier notes attributed improvements to batched tree writes, conditional
digest upserts and batched hash lookups with parallel identity validation.
The reported 10x, 2x and 3x figures lack archived raw samples and are
unverified.

The scan target describes a simulated unchanged tree. End-to-end time includes
validation of every cached digest against a fresh stat.

## Scope and follow-up

The index drives the portable discovery and planning pipeline
(`veliqo::core::portable`). The macOS APFS engine keeps its existing flat
fingerprint file; moving it onto this index is a follow-up that needs its own
measurements.

The portable scan does not replay a cross-run change log into its `tree`.
Content plans separately replay native event checkpoints where supported, as
hints only. Event delivery can lag filesystem changes, so those plans still
reconcile the live tree. Neither mechanism establishes live continuity.

## Content plan fingerprints (schema 10)

Content plans additionally maintain a deterministic Merkle treap ordered by
encoded path, with priorities derived from BLAKE3 of the path. Each leaf binds
the path, complete recorded stamp and optional content digest. Internal hashes
bind the leaf and both child hashes with domain separation. Equal observations
produce equal roots independent of insertion order. A delta updates the paths
to the affected nodes, with expected logarithmic work per changed path. Depth
is capped at 128; exceeding it fails the transaction.

```mermaid
flowchart TD
    A[Live scan or supplied paths] --> B[Validate and hash changed files]
    B --> C[Revision checked SQLite transaction]
    C --> D[Update members and candidate groups]
    C --> E[Update Merkle paths]
    D --> F[Commit revision and root]
    E --> F
    F --> G[Read stored root]
```

Initial builds defer tree construction until the member and digest passes
finish. Construction streams members in path order and retains the tree spine.
The builder carries child hashes on that spine and reuses a prepared insert,
avoiding a database read for every child during construction.
The final checkpoint and root are committed together. Existing schema 9
plans have no root until replaced or explicitly processed with
`rebuild_plan_fingerprint`; this operation scans the stored plan once and
checks the expected revision. A failed write rolls back the tree and plan
together.

A root describes only the stored observation. It cannot establish filesystem
continuity or authorize mutations. Native events remain hints, and live refresh
still checks membership and stamps. Tree storage is additional to the existing
logical payload budget; SQLite and WAL disk usage must be monitored separately.

`plan_directory_fingerprint` computes the same root as a tree restricted to
the encoded directory prefix. It reuses stored hashes for complete subtrees
and visits boundary paths in one read transaction. Supply an absolute path
with the same spelling used when recording the plan. This operation does not
inspect the directory on disk.

`plan_read_snapshot` captures at most 1024 requested paths and their revision
in one SQLite read transaction. Its immutable, shared in-memory map allows
concurrent lookups without a database lock. Missing requested paths are distinct
from paths outside the snapshot. It remains valid as an observation of that
revision after a writer commits. Opening it costs work proportional to the
requested paths; it is not a full index mapping or a live validation.

`plan_snapshot_header` opens the state and optional Merkle root for a known
scope in one SQLite read. Clones share the immutable state. The header does not
open files or check the root identity. Callers must inspect the checkpoint
before using an incomplete or legacy plan.

Live reconciliation checks the revision again after an unchanged walk. A
concurrent plan update causes a retryable error instead of reporting a stale
result. Deltas already use revision comparison in their write transaction.

Portable planning groups files by size before requesting cached digests.
Only files in groups that can contain duplicates need snapshot hints; singleton
files skip the database lookup. The planner still validates live identities,
and the caller checks the plan revision after consuming the batches.

An empty `apply_snapshot_delta` checks the expected revision and returns the
stored state without writing a new checkpoint. The empty list is supplied by
the caller; it does not certify that the live tree is unchanged.
