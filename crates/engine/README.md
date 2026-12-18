# Capability gated execution

Validates portable plans and coordinates whole-file or range sharing through a filesystem backend.

## Execution path

```mermaid
flowchart LR
P["Portable plan"] --> V{"Valid plan?"}
  V -->|no| X["Reject"]
  V -->|yes| B["Native backend"]
  B --> O["Per target outcome"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

A plan is checked before work starts. Native operations can refuse changed or unsupported files; results retain the reason.

## Interfaces

`portable::execute_checked_with_progress` rejects malformed plans before filesystem operations; observers can record mutation boundaries.

## Example

```rust
use veliqo_engine::portable::{Execution, Outcome};
let mut counts = Execution::default();
counts.record(Outcome::Unsupported);
assert_eq!(counts.skipped, 1);
```

## Behavior and limits

Execution validates plan structure and checks backend capability before attempting sharing. Work is bounded by the plan; native I/O and journal observers dominate execution cost.

Portable orchestration requires a backend implementation. Unsupported or changed files are reported per target. Native mutation depends on the platform and volume.

## Integration boundaries

Depends on `veliqo-domain`, `veliqo-core` and `veliqo-policy`. It consumes plans and a filesystem backend supplied by the caller; native implementations live in `veliqo-system` and `veliqo-apfs`. No optional Cargo features are required. The planning cost is separate from backend I/O.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo-engine`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
