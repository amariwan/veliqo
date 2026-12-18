# SDK and optional runtime

Provides the application facade, platform dispatch, access recording, file watching and the optional scheduler.

## SDK and scheduler

```mermaid
flowchart LR
A["Application"] --> S["Optimizer"]
  R["Optional runtime"] --> S
  S --> P["Plan and policy"]
  P --> N["Native backend"]
  N --> O["Typed report"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

Simulation uses the same planning path without file mutation. The runtime persists jobs and rechecks the journal before autonomous work.

## Interfaces

`Optimizer::simulate` forces preview; `runtime::Runtime` manages explicit scheduling and cooperative cancellation.

## Example

```rust,no_run
use std::path::PathBuf;
use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

fn main() -> std::io::Result<()> {
    let config = OptimizeConfig { paths: vec![PathBuf::from("data")], ..Default::default() };
    let report = Optimizer::new().simulate(&config, &CancellationToken::new())?;
    println!("{}", report.to_json());
    Ok(())
}
```

## Behavior and limits

The facade reexports domain, policy, planning and backend interfaces. The optional scheduler coordinates jobs through local state. Access recording is opt in; applications supply observations of their own I/O.

Platform dispatch selects native support at runtime. Preview can scan and read files; cancellation is cooperative. Run `cargo run --release -p veliqo --example bench_incremental` to measure index reuse.

## Integration boundaries

Composes domain, policy, core, engine, persistence and system crates, with APFS dispatch gated to macOS. Notify supplies filesystem events and Rayon supports bounded parallel work. The CLI is a separate consumer. Benchmark planning independently from native writes; cancellation is cooperative.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
