# Shared contracts

Defines file identity, capability, cancellation, report and journal types used across the workspace.

## Contract flow

```mermaid
flowchart LR
B["Backend observations"] --> A["Domain types"]
  A --> P["Policy and planner"]
  A --> R["Reports and journal"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

Consumers interpret these values; the domain crate does not perform filesystem mutations.

## Interfaces

`CancellationToken` requests cooperative cancellation; `OpState` rejects invalid transitions.

## Example

```rust
use veliqo_domain::optimization::CancellationToken;
let token = CancellationToken::new();
token.cancel();
assert!(token.is_cancelled());
```

## Behavior and limits

Shared values use explicit byte and identity types. Reports are serializable; cancellation is cooperative and can be requested across threads. No filesystem I/O is performed here.

All supported Rust targets; no Cargo features. Consumers own resource lifetimes and must validate identity against live descriptors.

## Integration boundaries

Serde and JSON support serializable contracts used by every layer. This crate has no optional Cargo features and does not depend on the execution or platform crates. Keep wire formats and state transitions compatible when extending these types.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo-domain`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
