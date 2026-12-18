# Dependencies

This page inventories the direct dependencies Veliqo declares, with their
version requirements, locked versions and features. `Cargo.lock` remains the
authoritative record of the full resolved graph; this page summarizes what the
workspace intentionally depends on and which graph exceptions are justified.

Last reviewed: 2026-12-17, after the strict modernization pass (`notify` 9,
`proptest` without the `fork`/`timeout` default features, centralized
`[workspace.dependencies]`, MSRV 1.91).

## Toolchain and policy

- Edition 2024, Cargo resolver 3, minimum supported Rust version (MSRV) 1.91.
- The MSRV is derived, not guessed: it is the highest `rust-version` in the
  resolved graph (`notify` 9 and `notify-types` 2.3.1 require 1.91).
  `cargo xtask deps check` recomputes that floor and fails when the declaration
  drifts below it, or above it without a documented override.
- Development and CI use the latest stable toolchain; a dedicated CI job
  compiles the workspace with the declared MSRV.
- Shared version requirements live in `[workspace.dependencies]` in the root
  `Cargo.toml`. Crates opt in with `{ workspace = true }`, including
  target-specific dependencies and dev-dependencies.
- Version requirements are caret ranges (for example `0.44`); `Cargo.lock`
  pins the exact build.
- `dependency-exceptions.toml` is the only place where a package may stay
  behind the newest stable version or resolve in more than one version. Every
  entry names the upstream constraint and a reason, and an entry that is no
  longer needed fails the gate.
- Releases and CI builds use `--locked`; a dependency change therefore always
  includes a reviewed `Cargo.lock` change.
- `deny.toml` applies license and source policy. RustSec advisories, duplicate
  versions, unused crates and MSRV drift are checked by `cargo xtask deps check`.
- Release evidence in `RELEASE_EVIDENCE.json` and `release/evidence.json` is
  bound to the sealed 0.0.1 candidate. A dependency change does not rewrite it;
  a new candidate must recapture the evidence.

~~~sh
just deps-check       # freshness, duplicates, MSRV floor, exception hygiene
just deps-upgrade     # cargo upgrade --incompatible + cargo update, then check
just deps-security    # cargo audit across all workspaces + cargo deny
just deps-unused      # cargo machete across all workspaces
just deps-duplicates  # duplicate and legacy Windows shims only
~~~

## Workspace dependencies

Requirements and features are as declared in the root manifest. "Locked" is
the resolved version in `Cargo.lock`.

| Dependency | Requirement | Locked | Features | Direct consumers |
| --- | --- | --- | --- | --- |
| `rusqlite` | `0.44` | 0.44.0 | `bundled`, `backup`, `limits`, `fallible_uint` | persistence; veliqo (dev) |
| `blake3` | `1.8` | 1.8.9 | default | apfs (macOS), core, persistence, system (Windows), veliqo |
| `libc` | `0.2` | 0.2.191 | default | apfs (macOS), cli (Unix), persistence (Unix), system (Unix), veliqo (macOS and dev) |
| `rayon` | `1.12` | 1.12.0 | default | apfs (macOS), system (macOS), veliqo |
| `proptest` | `1` | 1.12.0 | `std` only (`default-features = false`) | domain (dev), persistence (dev) |
| `clap` | `4.6` | 4.6.10 | `derive` | apfs (macOS), cli |
| `serde` | `1` | 1.0.230 | `derive` | domain, persistence, policy, veliqo |
| `serde_json` | `1` | 1.0.157 | default | domain, persistence, system, veliqo |
| `toml` | `1.2` | 1.2.3 | default | policy, veliqo |
| `notify` | `9.0` | 9.0.0 | default | veliqo |
| `memmap2` | `0.9` | 0.9.12 | default | veliqo (dev) |
| `foldhash` | `0.2` | 0.2.0 | default | veliqo (dev) |
| `criterion` | `0.8` | 0.8.2 | `cargo_bench_support` (`default-features = false`) | core (dev), domain (dev), engine (dev) |
| `loom` | `0.7` | 0.7.3 | default | apfs (dev, macOS) |
| `cc` | `1` | 1.14.0 | default | system (build) |
| `windows-sys` | `0.101` | 0.101.0 | per crate | cli, persistence, system, veliqo (dev) |

Internal workspace dependencies: `veliqo-domain`, `veliqo-core`,
`veliqo-policy`, `veliqo-engine`, `veliqo-apfs`, `veliqo-persistence`,
`veliqo-system` and `veliqo`, all `0.0.1` by path.

## Crates

### `veliqo-domain`

| Dependency | Kind | Requirement | Notes |
| --- | --- | --- | --- |
| `serde` | normal | workspace | Derive support for domain types. |
| `serde_json` | normal | workspace | Report and configuration serialization. |
| `proptest` | dev | workspace | Property tests. |
| `criterion` | dev | workspace | Benchmarks (`safety_kernel`). |

Platform-independent crate; no target-specific dependencies.

### `veliqo-policy`

| Dependency | Kind | Requirement | Notes |
| --- | --- | --- | --- |
| `serde` | normal | workspace | Policy document deserialization. |
| `toml` | normal | workspace | Versioned TOML policy parsing. |
| `veliqo-domain` | normal | path | Shared policy types. |

### `veliqo-core`

| Dependency | Kind | Requirement | Notes |
| --- | --- | --- | --- |
| `blake3` | normal | workspace | Content hashing. |
| `veliqo-domain` | normal | path | Shared types and reports. |
| `veliqo-policy` | normal | path | Exclusion and policy decisions. |
| `criterion` | dev | workspace | Benchmarks (`planning`). |
| `libc` | dev (Unix) | workspace | Platform tests. |

### `veliqo-engine`

| Dependency | Kind | Requirement | Notes |
| --- | --- | --- | --- |
| `veliqo-domain` | normal | path | Shared execution types. |
| `veliqo-core` | normal | path | Plans and portable operations. |
| `veliqo-policy` | normal | path | Capability and exclusion decisions. |
| `criterion` | dev | workspace | Benchmarks (`execution`). |

### `veliqo-apfs`

| Dependency | Kind | Target | Requirement |
| --- | --- | --- | --- |
| `veliqo-domain` | normal | all | path |
| `blake3` | normal | macOS | workspace |
| `libc` | normal | macOS | workspace |
| `rayon` | normal | macOS | workspace |
| `clap` | normal | macOS | workspace |
| `veliqo-persistence` | normal | macOS | path |
| `veliqo-policy` | normal | macOS | path |
| `loom` | dev | macOS | workspace (0.7.3) |
| `veliqo-domain` | dev | macOS | path |
| `veliqo-persistence` | dev | macOS | path |

### `veliqo-persistence`

| Dependency | Kind | Target | Requirement | Notes |
| --- | --- | --- | --- | --- |
| `rusqlite` | normal | all | workspace | Features come from the workspace. |
| `blake3` | normal | all | workspace | Content hashing for cache entries. |
| `serde` | normal | all | workspace | Journal records. |
| `serde_json` | normal | all | workspace | Journal payloads. |
| `veliqo-domain` | normal | all | path | Shared records. |
| `proptest` | dev | all | workspace | Journal property tests. |
| `libc` | normal | Unix | workspace | File synchronization primitives. |
| `windows-sys` | normal | Windows | workspace | `Win32_Foundation`, `Win32_Storage_FileSystem`, `Win32_System_IO`. |

### `veliqo-system`

| Dependency | Kind | Target | Requirement | Notes |
| --- | --- | --- | --- | --- |
| `veliqo-domain` | normal | all | path | Runtime contracts. |
| `veliqo-persistence` | normal | all | path | Capability and cache state. |
| `serde_json` | normal | all | workspace | Runtime metadata. |
| `veliqo-apfs` | normal | macOS | path | Native APFS backend. |
| `veliqo-core` | normal | macOS | path | Portable planning. |
| `veliqo-policy` | normal | macOS | path | Policy decisions. |
| `rayon` | normal | macOS | workspace | Parallel probing. |
| `libc` | normal | Unix | workspace | Filesystem and mount APIs. |
| `blake3` | normal | Windows | workspace | Content hashing. |
| `windows-sys` | normal | Windows | workspace | `Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System`, `Win32_System_SystemInformation`, `Win32_System_IO`, `Win32_System_Ioctl`, `Win32_System_SystemServices`, `Win32_System_Threading`, `Win32_System_Power`, `Win32_System_Performance`, `Win32_UI_WindowsAndMessaging`. |
| `cc` | build | all | workspace | Compiles the macOS support code (1.14.0 locked). |

### `veliqo`

| Dependency | Kind | Target | Requirement |
| --- | --- | --- | --- |
| `notify` | normal | all | workspace (9.0.0) |
| `serde` | normal | all | workspace |
| `serde_json` | normal | all | workspace |
| `toml` | normal | all | workspace |
| `blake3` | normal | all | workspace |
| `rayon` | normal | all | workspace |
| `veliqo-core` | normal | all | path |
| `veliqo-domain` | normal | all | path |
| `veliqo-engine` | normal | all | path |
| `veliqo-persistence` | normal | all | path |
| `veliqo-policy` | normal | all | path |
| `veliqo-system` | normal | all | path |
| `libc` | normal | macOS | workspace |
| `veliqo-apfs` | normal | macOS | path |
| `rusqlite` | dev | all | workspace |
| `memmap2` | dev | all | workspace |
| `foldhash` | dev | all | workspace |
| `libc` | dev | macOS, Linux | workspace |
| `windows-sys` | dev | Windows | workspace (`Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_IO`, `Win32_System_Ioctl`) |

### `veliqo-cli`

| Dependency | Kind | Target | Requirement | Notes |
| --- | --- | --- | --- | --- |
| `clap` | normal | all | workspace | Command parsing. |
| `veliqo` | normal | all | path | SDK entry point. |
| `libc` | normal | Unix | workspace | Signal and terminal handling. |
| `windows-sys` | normal | Windows | workspace | `Win32_System_Console`. |

## Justified dependency exceptions

`Cargo.lock` contains multiple versions of a crate when upstream consumers
disagree. Each group below is recorded in `dependency-exceptions.toml`; all
parents are the newest stable releases, so the alternative would be forcing an
incompatible transitive version.

| Package | Versions | Upstream consumer | Status |
| --- | --- | --- | --- |
| `syn` | 2.0.119, 3.0.10 | `criterion` -> `ciborium` -> `half` -> `zerocopy-derive` uses syn 2; `clap_derive` and `serde_derive` use syn 3 | Proc-macro build-time only. |
| `windows-sys` | 0.61.2, 0.101.0 | `notify`/`mio`, `loom` -> `tracing-subscriber`, and `criterion` -> `walkdir` -> `winapi-util` use 0.61; Veliqo's Windows backends use 0.101 | Incompatible generated bindings; Windows-only. |
| `windows-link` | 0.2.1, 0.101.0 | Follows the two `windows-sys` generations, plus `loom` -> `generator`/`windows-result` | Link-time shim; Windows-only. |
| `winapi` | 0.3.9 | `criterion` -> `page_size` | Legacy Windows shim, dev-only. |
| `winapi-util` | 0.1.11 | `criterion` -> `walkdir` -> `same-file` | Legacy Windows shim, dev-only. |
| `generator` | 0.8.11 (latest 0.8.15) | `loom` -> `generator` | 0.8.15 requires Rust 1.95; held back by MSRV 1.91. |

`proptest` is declared with `default-features = false` and only `std`. That
drops its `fork`/`timeout`/`rusty-fork`/`tempfile` branch, which used to pull a
third `windows-sys` generation. Property tests still run and shrink; they no
longer fork the process for timeouts.

## Platform notes

- macOS on Apple Silicon with APFS is the primary supported platform.
- Windows and Linux dependencies exist for portability; a successful cross
  build is not native validation.
- The lockfile resolves dependencies for every target, so a Windows-only shim
  can appear in a macOS build's lockfile without being linked.

## Independent workspaces

These are excluded from the release workspace and keep their own lockfiles.
Both are checked by `just deps-check` and `just deps-security`.

### `fuzz`

| Dependency | Requirement | Locked |
| --- | --- | --- |
| `libfuzzer-sys` | `0.4` | 0.4.13 |
| `serde_json` | `1` | 1.0.157 |
| `veliqo-domain` | path | 0.0.1 |
| `veliqo-policy` | path | 0.0.1 |
| `veliqo-persistence` | path | 0.0.1 |

## Inspect and refresh

~~~sh
# Full resolved graph
cargo tree --workspace --all-features --target all

# Duplicate versions only
cargo tree --workspace --all-features --target all --duplicates

# What the gates would do
just deps-check
just deps-duplicates

# Apply upgrades, then re-run the gates
just deps-upgrade

# Verify the change
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
cargo build --workspace --locked
~~~

For a machine-readable inventory, generate the CycloneDX SBOM with
`cargo xtask verify sbom --output target/veliqo-sbom.json`.
