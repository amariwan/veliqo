# Command line interface

Parses commands with Clap and presents SDK reports, progress and runtime controls.

## Command flow

```mermaid
flowchart LR
U["Terminal"] --> C["Clap arguments"]
  C --> S["SDK or runtime"]
  S --> R["Text or JSON report"]
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

The CLI delegates optimization to the SDK; dry runs are previews and runtime commands use their own state.

## Interfaces

Use `--help` for flags and `runtime --help` for scheduler commands. The generated command reference is in [the CLI guide](docs/cli.md).

## Example

```sh
cargo run --locked -p veliqo-cli -- --help
cargo run --locked -p veliqo-cli -- --dry-run --json /path/to/data
```

## Behavior and limits

Clap parses options and delegates to the SDK; reports can be emitted as JSON. Database inspection is read only, and recovery requires an explicit apply option. Long operations can be interrupted cooperatively.

The CLI follows SDK platform support. Options override presets where documented by `--help`. See [the generated CLI reference](docs/cli.md) and [runtime guide](docs/runtime.md).

## Integration boundaries

Depends on Clap and `veliqo`; Unix signal handling is target gated. The CLI owns argument parsing and presentation, while the SDK owns execution and report semantics. Its command reference is generated from the built binary. Use `--dry-run` to inspect work before permitting mutations.

See the [workspace dependency map](docs/dependencies.md) for related crates and feature targets.

## Development

From the workspace root, run `cargo test --locked -p veliqo-cli`.
See the [workspace guide](docs/visual-guide.md) for boundaries and
[the safety contract](docs/safety-contract.md) for mutation rules.
