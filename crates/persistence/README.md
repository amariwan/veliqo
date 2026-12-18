# Durable local state

Owns SQLite indexes and runtime queues, SQL statements, migrations and the operation journal.

## Persistence boundaries

```mermaid
flowchart LR
P["Planner"] --> C[("Fingerprint index")]
  R["Runtime"] --> Q[("Job queue")]
  E["Executor"] --> J["Append only journal"]
  J --> V["Recovery classification"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

The fingerprint index is disposable. Journal records and identity checks govern recovery; cached hashes never authorize mutation.

## Interfaces

`sql::REGISTRY` exposes stable statement definitions; `diagnostics::Database` opens owned databases for inspection.

## Example

```rust
use veliqo_persistence::sql::REGISTRY;
assert!(!REGISTRY.is_empty());
```

## Behavior and limits

SQLite transactions store index and queue state; the statement registry exposes stable query names and typed access. Cached fingerprints are revalidated before native operations. Database size and WAL activity depend on workload.

`IndexConfig::access_cache_policy` selects adaptive TinyLFU, S3-FIFO or bypass
for access profiles. The cache is bounded to 8,192 profiles per connection and
invalidated on database changes. Writes enter it only after commit. Use
`ChunkIndex::access_cache_stats` to inspect admission and bypass decisions.
`AccessSnapshot` provides a bounded immutable view; check `is_current` at batch
boundaries. Both are advisory and cannot authorize filesystem mutations.

Content plans can maintain a Merkle fingerprint with their revision. Use
`rebuild_plan_fingerprint` for legacy plans, or `begin_plan_build` and
`finish_plan_build` to defer tree construction during an import. The root
describes stored observations and never replaces live validation.

The streaming benchmark exercises scan, random, mixed and unique write workloads:

```sh
cargo run --release --locked -p veliqo-persistence --example bench_adaptive -- 1000000 all 1 all
```

Arguments are profile count, policy, worker count, workload and connection mode
(`separate` or `shared`). Workloads also include `write-advance`, `write-new`,
`read-update` and `probe`. See the [visual guide](docs/visual-guide.md) and
[query registry](docs/sql-queries.md) for boundaries and SQL contracts.

Bundled SQLite works across supported targets. Inspect [the schema](docs/schema.md) and [query registry](docs/sql-queries.md). Run `cargo run --release -p veliqo-persistence --example bench_sql` for database overhead.

## Integration boundaries

Uses bundled SQLite through rusqlite, BLAKE3 and `veliqo-domain`. SQL and migrations are included in the package; the SDK and system adapter use the index and journal. Connections own their caches and transactions. Benchmark with synthetic databases; never treat cached data as live mutation authority.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo-persistence`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
