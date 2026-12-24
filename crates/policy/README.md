# Policy and access decisions

Parses versioned rules and evaluates evidence in deterministic priority order. Access predictions and cost scores help choose work.

## Decision flow

```mermaid
flowchart LR
E["File evidence"] --> P{"Protected or excluded?"}
  P -->|yes| D["Deny"]
  P -->|no| R["Evaluate ordered rules"]
  R --> A["Decision and notes"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

A policy may exclude work; it cannot bypass backend identity and safety checks.

## Interfaces

`PolicySnapshot::from_text` validates the policy before evaluation; `access` predicts workload from bounded evidence.

## Example

```rust
use veliqo_policy::PolicySnapshot;

fn main() -> std::io::Result<()> {
    let policy = PolicySnapshot::from_text("schema_version = 1")?;
    assert_eq!(policy.profile(), None);
    Ok(())
}
```

## Behavior and limits

Rules are evaluated in priority order after mandatory protection checks. Access and cost estimates can be incomplete; they influence scheduling and do not authorize mutation.
Scoring rounds estimated costs up and estimated savings down. Missing cost
observations incur a policy penalty and are not treated as measured values.

Portable, with no optional Cargo features. Parse errors and unsupported schema versions return I/O errors. Policy configuration lives in [the reference](docs/config.md).

## Integration boundaries

Uses Serde, TOML and `veliqo-domain`; it has no optional Cargo features. The core planner and engine consume policy decisions. Parsing validates schema and rule structure before evaluation; policy cannot relax mandatory safety checks.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo-policy`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
