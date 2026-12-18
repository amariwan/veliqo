# macOS native engine

Implements APFS discovery, clone replacement, transparent compression and journal based recovery.

## Replacement protocol

```mermaid
flowchart LR
J["Journal start"] --> T["Prepare and verify temporary file"]
  T --> S["Sync replacement"]
  S --> R{"Identity valid?"}
  R -->|yes| W["Swap and inspect original"]
  R -->|no| B["Stop"]
  W --> F["Settle journal"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

The macOS modules use checked descriptors and preserve changed originals. Other targets expose only the portable crate surface.

## Interfaces

`replace` owns temporary files; `runner` coordinates execution; `recovery` classifies interrupted work. Native code is macOS gated.

## Example

```rust
use veliqo_apfs::format_size;
assert_eq!(format_size(4096), "4 KiB");
```

## Behavior and limits

Native code is compiled only on macOS. Compression and replacement preserve checked file identity and relevant metadata; ambiguous recovery artifacts are retained. The exported size formatter is portable.

APFS operations require an APFS volume and live checks. Measure native behavior only on a disposable APFS volume. Process interruption tests do not establish power loss guarantees.

## Integration boundaries

Depends on `veliqo-domain` for operation states and outcomes. Native bindings are compiled for macOS; other targets retain the portable surface. The runner is used by the SDK, while the system adapter provides portable backend dispatch. Validate replacement and recovery on disposable APFS fixtures; native filesystem costs dominate.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo-apfs`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
