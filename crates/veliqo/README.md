# SDK and optional runtime

Provides the application facade, platform dispatch, access recording, file watching and the optional scheduler.

## Supported operations

Capability reports describe what a filesystem may support; they do not prove a
mutation will succeed. Veliqo rechecks file identity and native operation
results before reporting completed work.

| Filesystem | Existing-file deduplication | Existing-file compression |
| --- | --- | --- |
| macOS APFS | Native, subject to runtime safety checks | Native, subject to runtime safety checks |
| Linux Btrfs and XFS | Conditional kernel compare-and-share | Unsupported |
| Other Linux filesystems | Unsupported | Unsupported |
| Windows filesystems | Unsupported | Unsupported |

Windows may report NTFS compression or ReFS block cloning for bounded scratch
trials. Those reports do not enable mutation of existing files. Btrfs/XFS
support is conditional on the mounted filesystem and kernel accepting each
operation. The `experimental-safety-kernel` feature is experimental and is not
required for ordinary SDK use. `native-fs-validation` is a debug-only test hook
that confines native Linux/Windows mutations to an explicitly selected
disposable fixture; it does not add production filesystem support.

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
use veliqo::{
    CancellationToken, OptimizeConfig, Optimizer,
    domain::filesystem::FilesystemBackend,
    system::NativeBackend,
};

fn main() -> std::io::Result<()> {
    let path = PathBuf::from("data");
    let capabilities = NativeBackend.capabilities(&path)?;
    println!("{}: {:?} dedupe, {:?} compression", capabilities.filesystem,
        capabilities.deduplication, capabilities.compression);

    let config = OptimizeConfig { paths: vec![path], dry_run: true, ..Default::default() };
    let optimizer = Optimizer::new();
    let cancellation = CancellationToken::new();
    let preview = optimizer.simulate(&config, &cancellation)?;
    println!("preview: {}", preview.to_json());

    // This call is also a preview because config.dry_run is true.
    let result = optimizer.optimize(&config, &cancellation)?;
    println!("result: {}", result.to_json());

    // For an explicitly intended mutation, set dry_run to false and call
    // optimize only after reviewing the supported capability and policy.
    Ok(())
}
```

`simulate` forces dry-run mode. `optimize` may modify files when the selected
filesystem supports an operation; set `config.dry_run = true` to request a
preview through that method. Both methods return a structured report and
`std::io::Error`. `optimize_with_progress` emits typed phase and target events
on the calling thread. Cancellation is cooperative and is reported in the
result.

## Behavior and limits

The facade reexports domain, policy, planning and backend interfaces. The optional scheduler coordinates jobs through local state. Access recording is opt in; applications supply observations of their own I/O.

Platform dispatch selects native support at runtime. Preview can scan and read
files. No new filesystem backend is implied by cross-compilation or a
capability report. The optional scheduler coordinates explicit jobs; it is not
a background service.

## Integration boundaries

Composes domain, policy, core, engine, persistence and system crates, with APFS dispatch gated to macOS. Notify supplies filesystem events and Rayon supports bounded parallel work. The CLI is a separate consumer. Benchmark planning independently from native writes; cancellation is cooperative.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
