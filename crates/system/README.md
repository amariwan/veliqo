# Native filesystem adapters

Detects filesystem capabilities and supplies native probes, event sources and backend operations. Platform implementations are selected at compile time.

## Capability gate

```mermaid
flowchart LR
P["Path or descriptor"] --> N["Platform probe"]
  N --> C{"Supported operation?"}
  C -->|no| R["Read only or skip"]
  C -->|conditional| K["Kernel validation"]
  K --> O["Outcome"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

Conditional support requires kernel acceptance on the actual volume. Unknown capabilities remain unsupported.

## Interfaces

`NativeBackend` implements `FilesystemBackend`. Compression trials use scratch files where supported; they do not prove exclusive savings.

## Example

```rust
use std::path::Path;
use veliqo_domain::filesystem::FilesystemBackend;
use veliqo_system::NativeBackend;

fn main() -> std::io::Result<()> {
    let capabilities = NativeBackend.capabilities(Path::new("."))?;
    println!("{capabilities:?}");
    Ok(())
}
```

## Behavior and limits

Linux may use kernel compare and share on Btrfs or XFS. Windows scratch trials and staging do not enable portable existing-file mutation. macOS reports APFS capability after a native probe.

The backend selects platform modules at compile time. Conditional support still requires per-volume acceptance; unknown filesystems remain read only. See [the capability matrix](docs/filesystems.md).

## Integration boundaries

Depends on `veliqo-domain`, `veliqo-persistence` and JSON support. Compile-time platform modules implement probes and backend operations; the SDK consumes this adapter. Native capabilities vary by volume. Run platform tests on the target filesystem; cross-compilation alone does not validate mutations.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo-system`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
