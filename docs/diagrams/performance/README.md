# Performance methodology

The [incremental chart](incremental.md) uses a captured run of the actual
benchmark. Its [JSON source](../../metrics/incremental.json) records the
machine, OS, input size, worker count, source hash and raw output. Run
`cargo xtask benchmark incremental` to replace the observation, then
`cargo xtask docs generate` to update the chart. Review the change before
sharing it. Timings are not portable across hardware or filesystems.

The [microbenchmark report](micro.md) includes measured peak process memory,
CPU time, chunk throughput and SQLite read and write timings. Run
`cargo xtask benchmark planning` on macOS or Linux to capture new results,
then run `cargo xtask docs generate` to rebuild the charts. The capture
uses `/usr/bin/time` and private temporary databases.

The [telemetry report](telemetry.md) includes measured batch percentiles for
encoding, lookups and writes. Run `cargo bench -p veliqo-persistence`, then
`cargo xtask docs generate` to refresh it. Batch percentiles do not
represent individual request latency.

The [adaptive report](adaptive.md) compares cache policies across scan, random,
mixed and concurrent workloads. Capture new results with
`cargo xtask benchmark index`, then run `cargo xtask docs generate`.
Large profile counts require explicit selection and substantial disk space.

## What is measured

| Question | Reproduce | Interpretation |
| --- | --- | --- |
| Incremental planning | `cargo run --release --locked -p veliqo --example bench_incremental` | Three alternating rounds; equality checked. Scan and index open excluded. |
| Chunking | `cargo run --release --locked -p veliqo-core --example bench_chunking` | Throughput and p50, p95, p99 **chunk lengths**, not latency. Synthetic payload; insertion stability reported. |
| SQLite | `cargo run --release --locked -p veliqo-persistence --example bench_sql` | Median of seven read timings; write batching is a separate run. Uses temporary databases. |
| Resource scheduling | `cargo run --release --locked -p veliqo-system --example bench_scheduling` | Scheduler workload benchmark; consult output for its scope. |
| Native storage | `scripts/bench-native-volumes.sh` | Requires dedicated test volumes; review the script and platform requirements first. |

The default incremental dataset is synthetic and the aligned backend is
read-only. Cached fingerprints are checked against file identity. The index is
populated before timed reuse. Cache temperature is not controlled; the median
of three runs is not a confidence interval. The incremental chart does not
measure p99.9 latency, peak memory, energy or physical recovery. Use a profiler and
filesystem accounting for those questions. Logical shared bytes, filesystem
allocation and recovered device space are different quantities.

## Storage accounting

~~~mermaid
flowchart LR
  A["Two logical files"] --> B["Independent extents"]
  C["After native sharing"] --> D["Shared extents"]
  B --> E["Measure volume allocation"]
  D --> E
~~~

Sharing can reduce allocation while both paths retain their logical lengths.
Snapshots and other references can keep extents allocated. The diagram is
conceptual; it does not assert a measured saving.
