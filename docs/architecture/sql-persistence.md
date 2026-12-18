# SQL persistence

The content index and runtime queue use SQLite through rusqlite. SQL lives in
`crates/persistence/sql` and is embedded in the binary. The registry in
`crates/persistence/src/sql` assigns stable names to statements and defines
their parameter counts and result shapes. The point lookups also have typed Rust
bindings and row projections. Tests prepare every registered query against the
migrated schema and check parameter counts and result column order. SQLite checks
the actual stored value types when rows are read.

## Technology choices

| Option | Evaluation |
| --- | --- |
| [rusqlite](https://docs.rs/rusqlite/0.41.0/rusqlite/) | Retained. Existing synchronous connections, transactions, SQLite backup and statement APIs meet the requirements. |
| [rusqlite_migration](https://docs.rs/rusqlite_migration/) | Offers ordered migrations. Existing version markers and per-step transactions already support the deployed databases. Introducing a second migration owner would complicate compatibility. |
| [refinery](https://docs.rs/refinery/) | Supports migration runners and history tracking. Its additional migration state is unnecessary for the existing application IDs and versions. |
| [SQLx](https://docs.rs/sqlx/latest/sqlx/) | Query macros validate against a database or offline metadata. Adoption would add an async connection layer and metadata maintenance. No measured benefit justified that change. |
| [Prepared statement caching](https://docs.rs/rusqlite/0.41.0/rusqlite/struct.CachedStatement.html) | Reuses compiled statements per connection. The cache is bounded to 64 entries. Access profile reads use tiles of at most 64 identities. |
| [SQLite query plans](https://sqlite.org/eqp.html) and [statement counters](https://sqlite.org/c3ref/stmt_status.html) | Used by explain and profiling to inspect index searches, full scans, sorts and VM work. Plan text is intended for human inspection. |

## Storage and safety

The index uses application identity and schema version 10. The runtime queue uses
its own identity and version 1. Each index migration is committed in an
immediate transaction. Existing supported databases are migrated in place.
Unrecognized identities and future versions are rejected for writable opens.
The queue checks the original schema before adopting an unversioned database.

Chunk-parameter consistency is tracked transactionally by triggers. An unchanged
index reads two metadata values on open. A mixed or changed configuration takes
the write lock, rechecks the state and invalidates incompatible chunk data in the
same transaction. Fingerprints and content plans remain observations. Filesystem
mutation still requires live identity, content and metadata validation.

## Adaptive access profiles

The access profile cache holds at most 8,192 validated profiles per index
connection. It samples up to 16 identities per batch while bypassing the cache,
rotates the sample offset to avoid periodic patterns, and returns to bypass
after eight batches without a hit. Sampling affects performance only. Explicit
`Bypass` disables admission; `TinyLfu` is the default, using an aged frequency
sketch and FIFO victim selection. `S3Fifo` is an alternative with a small
probation queue, a main queue with bounded second chances, and a bounded ghost
queue. These are local adaptations of [TinyLFU](https://arxiv.org/abs/1512.00727)
and [S3-FIFO](https://www.cs.cmu.edu/~rvinayak/papers/s3-fifo-sosp-2023-fifo-queues-are-all-you-need-for-cache-eviction.pdf),
not reference implementations. The sketch is allocated only after use.
`access_cache_stats` reports admissions, hits, misses, bypasses and invalidations.

Writes reserve the SQLite writer before reading, and publish cached profiles only
after commit. SQLite's `data_version` detects commits from other connections;
`total_changes` detects local changes made outside the cache. Either invalidates
the cache. Reads check the version again before publishing and retry without
cached values if another connection committed during the read. A fingerprint
change remains a miss. Reads spanning multiple SQL tiles share a transaction,
including when admission is bypassed. For same second reads of a narrowly
validated profile, guarded SQL updates avoid reading and decoding the row,
including when the timestamp advances within the profile window.
Other profiles use the full Rust validation path. An immutable access snapshot is limited to 8,192 profiles;
its compact directory bounds probing and uses a keyed map for overflow. Call
`is_current` at batch boundaries. Neither cache nor snapshot authorizes a
filesystem operation.

```mermaid
flowchart LR
  B["Bounded batch"] --> A{"Sample reuse"}
  A -->|low reuse| D[("SQLite index")]
  A -->|active| C["Validated profile cache"]
  C -->|miss| D
  D -->|read in transaction| T["Validated profiles"]
  T -->|commit| C
  V["Data version and local changes"] -->|invalidate on change| C
  D -->|bounded read| S["Advisory snapshot"]
  S --> L{"Live filesystem validation"}
```

The transaction boundary protects counter updates. The cache and snapshot are
disposable; live validation remains mandatory at execution.

### Scaling choices

Content plans can store a deterministic Merkle treap over path, fingerprint
and optional digest. Delta writes update the affected paths and commit the root
with the plan revision in the same SQLite transaction. A replacement rebuilds
the tree from a sorted stream; the in-memory spine is capped at 128 nodes.
Excessive depth fails the transaction. Legacy plans can be rebuilt with
`rebuild_plan_fingerprint` using the expected revision. For staged imports,
`begin_plan_build` leaves the fingerprint unavailable until `finish_plan_build`
commits the completed checkpoint. A root describes stored observations only.
It does not prove that the live files still match.

SQLite remains the durable index. Streamed plan pages and bounded lookup batches
avoid materializing the full dataset. SQLite's optional `mmap_bytes` uses the
SQLite pager and is disabled by default; mapping does not remove page faults or
replace SQLite's locking and recovery. The packed shard experiment in
`bench_plan_store` explores prefix sharing and immutable indexes. Its prototype
is not a persistent authority and does not provide production recovery or
cross-process publication. A separate mapped index would need measured benefit,
bounded mapping and validation, atomic publication, and recovery before adoption.

The local AXVORA database and storage crates were checked for reusable admission
or scan-resistant cache components. No matching component was found; the bounded
cache stays in the persistence crate alongside the transaction checks.

Read-only diagnostics open an existing database without following a final
symlink. A snapshot uses the [SQLite online backup API](https://sqlite.org/backup.html)
and is checked and synced before publishing to a new destination. Existing
destinations are never replaced. Source and destination need sufficient disk
space and a filesystem supporting hard links for atomic publication.

## Inspection

```sh
veliqo db schema --index /path/to/index.sqlite
veliqo db tables --index /path/to/index.sqlite
veliqo db stats --index /path/to/index.sqlite
veliqo db queries
veliqo db explain index.tree.lookup --index /path/to/index.sqlite --param hex:01
veliqo db profile index.tree.lookup --index /path/to/index.sqlite --param hex:01 --iterations 100
veliqo db integrity --index /path/to/index.sqlite
veliqo db migrations --index /path/to/index.sqlite
veliqo db export-schema --index /path/to/index.sqlite
veliqo db snapshot --index /path/to/index.sqlite --output /path/to/new-copy.sqlite
```

Open the completed snapshot in Outerbase Studio or another SQLite client.
`tables` and `integrity` can scan large databases. Profiling accepts only
registered read queries, limits iterations and returned rows, and reports
SQLite statement counters. A query may still scan many rows before returning.
Schema inspection limits object counts, identifier lengths, column counts and
exported SQL sizes. Oversized metadata is rejected.
Parameter values accept `null`, `i:<integer>`, `s:<text>` and `hex:<bytes>`.

Set `VELIQO_SQL_METRICS=1` for process-local registered query timings. Latency
percentiles are logarithmic bucket upper bounds. Counters do not include
SQLite's internal trigger statements or transaction control. Streaming query
timings include row decoding and any visitor work performed during the query.
Dynamic identity batches are counted under their single-pair query identifier.
Profiling and snapshot creation are explicit diagnostic operations. The default
path leaves timing disabled.

## Reproduce

```sh
cargo run --release --locked -p veliqo-persistence --example bench_sql
cargo run --release --locked -p veliqo --example bench_telemetry
cargo run --release --locked -p veliqo-persistence --example bench_adaptive -- 1000000 all 1 all
cargo run --release --locked -p veliqo-persistence --example bench_adaptive -- 1000000 tinylfu 4 mixed
cargo run --release --locked -p veliqo-persistence --example bench_adaptive -- 1000000 tinylfu 4 mixed shared
cargo run --release --locked -p veliqo-persistence --example bench_adaptive -- 1000000 tinylfu 1 write-advance
cargo run --release --locked -p veliqo-persistence --example bench_adaptive -- 1000000 tinylfu 1 write-new
cargo run --release --locked -p veliqo-persistence --example bench_adaptive -- 1000000 tinylfu 8 read-update
cargo xtask benchmark index --scales 1000000,10000000,100000000
cargo run --locked -p veliqo-persistence --example generate_schema > /tmp/veliqo-schema.md
```

The SQL benchmark creates private temporary databases. It compares the previous
unchanged-configuration update with the current metadata lookup, uncached and
cached preparation, and individual and batched WAL/FULL transactions. The
telemetry benchmark also measures immutable snapshot lookups and verifies
batched write results. Snapshot construction is excluded from lookup timings.
`bench_adaptive` creates only a private temporary database and streams its
fixture in batches of 1,024. It measures sequential scans, a deterministic
random permutation, mixed and scan/hot reads, and disjoint updates. `write-advance`
advances the observation time; `write-new` inserts new identities into an empty
index. Workers use separate SQLite connections by default; `shared` uses one
index and its connection lock. `probe` samples up to one million random identities
across the full index. `read-update` assigns one worker in four to update hot
profiles while the others read hot and random profiles; it requires at least
four workers. The OS page cache is not flushed, so scan timings
are not cold device measurements. Peak process RSS is a high water mark for the
whole run. The file count denotes access profile identities, not actual files.
The benchmark checks available disk space before seeding and accepts up to one
billion identities. It does not allocate an array proportional to the count.
The capture script writes [adaptive benchmark evidence](../metrics/adaptive.json).
Select `1000000000` explicitly for the billion-profile probe; this requires
substantial free disk space and time. The [generated schemas](schema.md) cover
the index and runtime queue.

## Measured results

See the [SQLite microbenchmarks](../diagrams/performance/micro.md) and
[telemetry measurements](../diagrams/performance/telemetry.md) and
[adaptive workloads](../metrics/adaptive.json) for captured
results, hardware, sample sizes and limitations. Snapshot construction is
excluded from lookup timings. The telemetry reference uses an indexed read and
update per event inside one transaction. Unique identities can cost more to
validate than the reference path. The adaptive capture records workload arguments,
hardware and raw output. Results are affected by OS page cache and background
load. Synthetic profile counts do not establish end to end filesystem performance
or a general speedup.
