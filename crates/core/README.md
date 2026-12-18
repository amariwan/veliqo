# Discovery and planning

Walks files, hashes likely duplicates and builds portable whole-file and partial plans. The chunker streams content without loading an entire file.

## Planning pipeline

```mermaid
flowchart LR
S["Scan roots"] --> I["Check identity and cache"]
  I --> H["BLAKE3 / chunk fingerprints"]
  H --> P["Candidate plans"]
  P --> E["Execution layer"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

Planning does not authorize mutation. Cached fingerprints are hints and are checked against file stamps.

## Interfaces

`portable::scan` and `portable::plan_bounded_cached` work with a filesystem backend; `partial` plans aligned ranges.

## Example

```rust
use veliqo_core::chunking::{Chunker, Params};
let chunks = Chunker::chunks(Params::default(), b"example");
assert_eq!(chunks[0].length, 7);
```

## Behavior and limits

Discovery work scales with visited entries; hashing is restricted to size candidates and can use bounded workers. Content-defined chunking processes streams with bounded buffers. Plans are hints, not permission to write.

Portable planning is available across targets. Platform operations come from the backend. Run `cargo run --release -p veliqo-core --example bench_chunking` for throughput and chunk size percentiles.

## Integration boundaries

Uses `veliqo-domain` for file stamps and `veliqo-policy` for decisions, with BLAKE3 for fingerprints. It produces plans consumed by `veliqo-engine`; it cannot authorize writes. Streaming chunk buffers bound memory while hashing cost follows bytes read.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo-core`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
