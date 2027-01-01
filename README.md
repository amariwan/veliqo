<!-- markdownlint-disable MD033 MD041 -->
<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="veliqo-brand/horizontal-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="veliqo-brand/horizontal-light.svg">
    <img alt="Veliqo — Native Storage Engine" src="veliqo-brand/horizontal-light.svg" width="420">
  </picture>

  <p><strong>Store less. Keep native access.</strong></p>
  <p>Library-first storage optimization, written in Rust.</p>
  <p>
    <a href="LICENSE"><img alt="License: ISC" src="https://img.shields.io/badge/license-ISC-087F80"></a>
    <a href="TRUST.md"><img alt="Release status: pre-release" src="https://img.shields.io/badge/status-pre--release-64748b"></a>
  </p>
  <p>
    <a href="#quick-start">Quick start</a> ·
    <a href="#rust-sdk">Rust SDK</a> ·
    <a href="#cli">CLI</a> ·
    <a href="#platform-support">Platforms</a> ·
    <a href="#architecture">Architecture</a> ·
    <a href="TRUST.md">Trust Center</a>
  </p>
</div>
<!-- markdownlint-enable MD033 MD041 -->

## Overview

Veliqo discovers redundant content, plans storage optimizations and applies
native filesystem operations where supported. It uses BLAKE3 content hashing,
filesystem-native sharing and transparent APFS compression rather than a
proprietary archive format. Optimized files remain accessible through ordinary
filesystem paths without a mandatory Veliqo service.

Veliqo is a Rust SDK and CLI, not a replacement filesystem or cloud storage server.

> **Release status:** The initial v0.0.1 release is in preparation. Native platform
> validation and release approval remain incomplete. See the [Trust Center](TRUST.md).
> Start with a dry run and keep a verified backup before enabling mutations.

## Capabilities

| Capability               | Description                                                                     |
| ------------------------ | ------------------------------------------------------------------------------- |
| Whole-file deduplication | BLAKE3 candidate discovery and native sharing on eligible filesystems           |
| Partial deduplication    | Content-defined chunking and kernel-verified range sharing on Btrfs and XFS     |
| Transparent compression  | Native APFS compression with configurable algorithms and sampled read budgets   |
| Incremental intelligence | Persistent fingerprints and content plans, with live reconciliation             |
| Adaptive optimization    | Workload policies, resource pressure controls and optional continuous operation |
| Integrity and recovery   | Identity checks, native comparison, journaling and interruption handling        |
| Developer integration    | Rust SDK, typed reports, JSON output and cross-platform CLI                     |

Native operations are capability-gated. Unsupported mutations are skipped;
Windows mutation remains disabled. See [platform support](#platform-support)
for the precise boundaries.

## Product at a glance

```mermaid
flowchart LR
U["User or SDK host"] -->|"preview or request optimization"| A["Veliqo"]
  A -->|"inspect and plan"| F[("Native filesystem")]
  A -->|"optional native operations"| F
  A -->|"cache and journal"| D[("Local state")]
  class A component
  class F,D data
  class U decision
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

The preview produces a plan; an eligible execution uses native filesystem operations. Local state is a cache and recovery record. Files remain readable through their ordinary paths. See the [visual guide](docs/diagrams/README.md).

## Quick start

Build with Rust 1.91 or newer.

```sh
cargo build --release -p veliqo-cli
cargo run --release -p veliqo-cli -- --dry-run --json /path/to/data
```

On Windows, pass a Windows path such as `C:\\Data`. The built executable is
`target/release/veliqo` on macOS and Linux and `target/release/veliqo.exe` on
Windows.

Run without `--dry-run` to allow eligible native operations.

```sh
cargo run --release -p veliqo-cli -- --no-compress /path/to/data
cargo run --release -p veliqo-cli -- --no-dedupe /path/to/data
```

Compression is currently available only through the APFS backend.

## Rust SDK

Use the `veliqo` crate as the application entry point. For a local checkout,
add a path dependency to your application's Cargo manifest.

```toml
[dependencies]
veliqo = { path = "../veliqo/crates/veliqo" }
```

Preview an optimization without changing files.

```rust,no_run
use std::path::PathBuf;
use veliqo::{CancellationToken, OptimizeConfig, Optimizer};

fn main() -> Result<(), std::io::Error> {
    let config = OptimizeConfig {
        paths: vec![PathBuf::from("data")],
        min_size: 16 * 1024,
        ..Default::default()
    };

    let cancellation = CancellationToken::new();
    let report = Optimizer::new().simulate(&config, &cancellation)?;
    println!("{}", report.to_json());
    Ok(())
}
```

Call `Optimizer::optimize` with the same configuration to permit native
mutations. Set `dry_run` to enforce a preview through that method. Clone a
`CancellationToken` and call `cancel()` from another thread to request a
cooperative stop. An operation already in progress may finish first.

Reports expose typed scan, plan, action, warning, space, and duration fields.
JSON reports carry `schema_version: 1`. The SDK returns I/O errors for invalid
configuration and fatal setup failures. Per-file failures are recorded in the
report.

Runtime capabilities can also be inspected directly.

```rust,no_run
use std::path::Path;
use veliqo::domain::filesystem::FilesystemBackend;
use veliqo::system::NativeBackend;

fn main() -> Result<(), std::io::Error> {
    let capabilities = NativeBackend.capabilities(Path::new("data"))?;
    println!("{capabilities:?}");
    Ok(())
}
```

### Progress and adaptive concurrency

`Optimizer::optimize_with_progress` reports typed `ProgressEvent`s while it
runs. The portable path emits scan, plan, per-target execution, and completion
events; the native APFS path reports completion only.

```rust,no_run
use std::path::PathBuf;
use veliqo::{CancellationToken, OptimizeConfig, Optimizer};
use veliqo::domain::progress::ProgressEvent;

let config = OptimizeConfig { paths: vec![PathBuf::from("data")], dry_run: true, ..Default::default() };
let mut sink = |event: ProgressEvent| eprintln!("{event:?}");
Optimizer::new().optimize_with_progress(&config, &CancellationToken::new(), &mut sink)?;
```

Hashing is streamed with BLAKE3 and runs on a bounded worker pool. On macOS and
the portable backend, `OptimizeConfig::threads` sets an upper limit (default:
available parallelism). Resource pressure can reduce the worker count. The
portable backend also clamps it to the candidate count. Hard links of one inode are hashed
once. Results are deterministic and independent of the worker count. Mutating
filesystem operations remain sequential so that each replacement can be
revalidated.

The portable report distinguishes logical bytes shared (cloned bytes) from
physical space reclaimed. The latter is only a free-space delta, is zero for dry
runs and when no sharing occurred, and can be affected by other processes.

## CLI

```text
veliqo [OPTIONS] <PATHS>...

  -n, --dry-run             Preview without changing files
      --history             Print recorded runs and exit (no paths needed)
      --watch               Optimize changes until interrupted
      --watch-interval <S>  Full rescan interval in seconds (default: 900)
      --watch-min-free <SIZE> Pause below this free space (default: 1g)
      --no-dedupe           Disable deduplication
      --partial-dedupe      Find aligned shared ranges on Linux Btrfs and XFS
      --no-compress         Disable transparent compression
      --deoptimize          Materialize compressed or shared APFS files
  -a, --algorithm <ALGO>    APFS algorithm: auto, lzbitmap, lzfse, lzvn
      --profile <PROFILE>   custom, conservative, maximum-performance, balanced,
                            maximum-savings or adaptive
      --min-size <SIZE>     Minimum candidate size, such as 16k or 1m
      --min-saving <PCT>    Minimum APFS compression saving percentage
      --max-read-overhead <PCT>  Skip APFS compression above the sampled read slowdown
      --cooldown-seconds <S>     Wait after journaled mutations (default: 86400)
      --max-compression-payload <SIZE>  Limit reserved compression payload per run
      --smartctl <PATH> --endurance-device <PATH>  Check configured device health
      --max-percentage-used <PCT>  Defer at the reported NVMe threshold (default: 90)
  -e, --exclude <NAME>      Exclude a file or directory name, repeatable
  -j, --threads <N>         Maximum worker count
      --durable             Request durable APFS compression writes
      --no-cache            Disable APFS compression and fingerprint caches
      --config <PATH>       Load a versioned TOML policy
      --json                Write a machine-readable report
  -v, --verbose             Print additional APFS diagnostics
```

Use `veliqo --help` for the current options. The CLI returns 2 for fatal errors
and 130 after a cooperative interrupt.

`veliqo --history` reads the run journal and prints one line per recorded run:
its start time, duration, estimated freed bytes and settled operations. A run
without an end record is marked unfinished instead of being guessed at. The
journal is the only source; history never changes or reopens the files it
mentions.

The default 5% read budget compares random and sequential reads of a staged APFS
copy with the original before replacement. `--max-read-overhead` overrides it.
A dry run cannot measure this budget
and reports the candidate as unmeasured. The sample does not predict every
application's latency. Protected workloads such as database files, VM images,
cloud sync folders, `.git`, dependency trees and build directories are skipped
even when selected explicitly.

Profiles set compression thresholds and read budgets. `maximum-performance`
disables compression; `balanced` uses a 5% sampled read budget, while
`maximum-savings` accepts 15% and a lower minimum saving. `adaptive` uses the
balanced limits and pauses compression under detected resource pressure.
Explicit size, saving and read-budget options override the preset. The SDK
offers `OptimizeConfig::default().with_profile(Profile::Adaptive)`; set other
options after applying the profile. The default `custom` preserves existing
settings. Profiles never bypass workload protection or integrity checks.

`--hash-memory 8M` and `--hash-reads 4` set the hashing buffer and concurrent
read limits. They do not bound total process memory or device throughput.

Efficiency reports separate process, submitted payload and device counters.
See [JSON reports](docs/json-report.md) for efficiency fields and measurement limits.

### Continuous optimization

`veliqo --watch --profile adaptive /path/to/data` runs in the foreground
until interrupted. Normal runs never start a watcher or install a service.
Watch roots must be directories. Native events are debounced and changed
directories are rescanned; a full scan every 900 seconds also finds duplicates
across directories and covers missed events. Queue overflow or watcher errors
trigger a full rescan. The watcher pauses on available power, thermal, memory,
load or free-space pressure signals and retries with backoff after failures.
Set `--watch-min-free 0` to disable the free-space threshold; use
`--watch-interval` to change the full scan interval. All mutations use the
normal optimizer's safety checks. `--json` emits one report per line.

The SDK exposes `Optimizer::watch`, `watch::WatchOptions` and typed
`watch::WatchEvent` callbacks. Events describe changes, not reads; they
cannot establish a complete read history. Cancelling the token stops the loop.

For persistent scheduling, use `veliqo runtime enable --config runtime.toml`.
Automation is disabled by default. The runtime has a durable queue, resource
controls and optional user service integration. See the [runtime guide](docs/architecture/runtime.md)
for configuration, commands, SDK usage and platform limits.

`--deoptimize` reverses APFS storage sharing: each compressed or block-sharing
file is read through the kernel's native interface into a verified independent
copy, which then replaces the original with its metadata preserved. It runs
alone (deduplication and compression are disabled for that run), reserves free
space before writing, and keeps the original until the copy has been read back
and compared. Materializing many clones can need as much free space as their
logical size, so it is an explicit, opt-in operation. A dry run reports the
candidates without creating a copy. Other filesystems report the request as
unsupported and change nothing.

## Platform support

| Environment                     | Scan, hash, plan, report                    | Native deduplication                                                | Transparent compression                     | Validation scope                                   |
| ------------------------------- | ------------------------------------------- | ------------------------------------------------------------------- | ------------------------------------------- | -------------------------------------------------- |
| macOS with APFS roots           | Yes                                         | APFS clones                                                         | APFS decmpfs                                | macOS tests on APFS                                |
| macOS with other or mixed roots | Yes                                         | Read-only fallback                                                  | Read-only fallback                          | Portable tests                                     |
| Linux                           | Yes                                         | Btrfs and XFS candidates through `FIDEDUPERANGE`; OpenZFS read-only | Btrfs scratch evaluation, mutation disabled | Disposable Btrfs and reflink-enabled XFS volumes   |
| Windows                         | Yes                                         | ReFS scratch staging is unverified and outside release support; replacement disabled | NTFS scratch evaluation, mutation disabled | NTFS CI; no ReFS runner configured                 |
| Other filesystems               | Yes, where standard file APIs are available | Read-only                                                           | Read-only                                   | No native mutation support                         |

Linux checks the filesystem at runtime. Btrfs and XFS are candidates, and the
kernel must accept each range. XFS also depends on the volume's features.
Use `--partial-dedupe` to discover aligned ranges in otherwise distinct files.
The bounded CDC index is only a candidate filter; the kernel compares each range
before sharing. Range bytes are reported separately from whole-file sharing and
do not establish physical space savings. This option is unavailable on APFS.
Unsupported operations are skipped. A dry run cannot establish whether a
conditional kernel operation would succeed, so it reports the duplicate plan
without claiming the range was shared.
See [native partial deduplication](docs/native-partial-deduplication.md) for
the planner, safety gates, benchmark commands and measured results.

OpenZFS is detected and reported as read-only: ZFS manages compression and
deduplication itself, and Veliqo does not perform file-level block cloning on
it. OpenZFS pools benefit from `zfs` properties set outside Veliqo.

Windows discovers features per volume. ReFS staging uses a new delete-on-close
file and verifies its contents. NTFS compression trials also use an exclusive
scratch file. Neither operation replaces the source or a user file. Windows
deduplication and compression mutation remain disabled in the optimizer.
ReFS staging is not part of v0.0.1 supported functionality until native tests
pass on a dedicated ReFS runner.
See [native filesystems](docs/native-filesystems.md) for safety limits and
native test instructions.

Shared logical bytes do not establish physical space savings. Portable reports
include free-space observations per volume. Other activity and snapshots can
affect these observations. The portable `freed_estimated_bytes` field remains
zero because a volume delta cannot be attributed to Veliqo. Unknown allocation
is counted separately, including compressed Btrfs extents whose physical length
FIEMAP does not expose.

## Safety

- APFS operations retain descriptor-based identity checks, metadata
  preservation, checked replacement and recovery, and shared-block safeguards.
- APFS mutations require a directory owned by the current user, without
  group or other write access or an extended ACL. Directories with uncertain
  permissions are skipped. Cleanup and timestamp restoration failures are
  included in the report.
- Linux uses the kernel's compare-and-share operation on checked descriptors.
  Files must be regular, owned by the current user, single-linked, and on the
  same filesystem. The kernel compares the data before sharing ranges.
- Portable scanning skips symlinks and Windows reparse points. Hashing checks
  file metadata before and after reading.
- Unsupported or uncertain mutations are skipped. Veliqo never substitutes
  hard links for unsupported deduplication.
- Dry runs do not modify scanned files or save the APFS cache. Native results
  and space estimates can differ from a preview.
- The APFS fingerprint index reuses full hashes only after checking the open
  file's identity, timestamps and generation. It is bounded and checksummed;
  a damaged index is reported and hashing resumes without it. Native byte
  comparison still precedes replacement. Use `--no-cache` to disable both caches.
- APFS mutation may stop when open-file inspection cannot establish a safe
  state. Changed files are retained for recovery where required.
- Every mutation-capable backend writes a durable run journal to the platform
  cache directory: a start record, one record before and after each portable
  target, and an end record. The next run warns about a run that never ended
  and about operations that were interrupted. Recovery only reports those
  files; it never rewrites or deletes them automatically.

Veliqo is a filesystem tool. Keep backups and validate native operations on a
disposable volume before using them on valuable data.

## Policies

A policy restricts candidate selection. Rules cannot override backend safety
checks. Load one explicitly with `--config` or `OptimizeConfig::policy_path`.

```toml
schema_version = 1
excludes = [".git"]

[[rules]]
id = "keep-private"
priority = 100
action = "deny"
reason = "Private files are excluded"
when = { path_contains = "Private" }
```

Rules are evaluated by descending priority and then by ID. The first match
wins. Supported actions are `allow`, `deny`, and `exclude`. Files without a
matching rule are allowed. Conditions include `path_prefix`, `path_contains`,
`extension`, `min_size_bytes`, `max_size_bytes`, `workload`, `default`, and
combinations using `all`, `any`, or `not`. A `workload` condition matches
`hot`, `warm`, `cold` or `unknown`. Recent access or modification indicates
activity; old timestamps cannot prove inactivity. Cold classification requires
a complete read history covering 30 days, bound to the file identity, and
old modification and change times. The SDK accepts such histories through
`OptimizeConfig::read_histories`; without them, old files remain unknown.
The adaptive profile protects hot files from changes. Rules can exclude files
but never bypass filesystem safety checks. See `config/` for examples.

## Architecture

| Crate                | Responsibility                                                  |
| -------------------- | --------------------------------------------------------------- |
| `veliqo`             | Public SDK, validation, and orchestration                       |
| `veliqo-domain`      | Typed options, cancellation, filesystem contracts, and reports  |
| `veliqo-core`        | Portable discovery, hashing, planning, and report assembly      |
| `veliqo-policy`      | Versioned policy parsing and deterministic decisions            |
| `veliqo-engine`      | Capability-gated portable execution                             |
| `veliqo-system`      | Runtime filesystem discovery and native backend integration     |
| `veliqo-apfs`        | macOS APFS scanning, cloning, compression, and recovery         |
| `veliqo-persistence` | Incompressibility cache, run journal, and interruption recovery |
| `veliqo-cli`         | Cross-platform command-line interface                           |

The SDK and CLI share the same execution path. Platform-specific system calls
are isolated behind the system and APFS crates. A backend reports unsupported,
conditional, or native capabilities. Conditional operations must still be
accepted by the filesystem.

See the [SQL persistence guide](docs/architecture/sql-persistence.md) for
database inspection, schema generation, safety boundaries and benchmarks.

## Visual architecture

Start with the [visual guide](docs/diagrams/README.md), then inspect the [generated dependency graph](docs/diagrams/architecture/dependencies.md) and [safety boundaries](docs/diagrams/security/boundaries.md).

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo build --workspace
```

The CI matrix runs these checks on macOS, Linux, and Windows. Separate Linux
jobs mount temporary Btrfs and reflink-enabled XFS volumes and require native
compare-and-share to succeed. Btrfs also tests a real snapshot. Windows runs
NTFS tests and can run ReFS tests on a dedicated self-hosted runner. APFS-specific
tests require an APFS volume.

Real-filesystem integration tests live in `crates/veliqo/tests/integration_fs.rs`.
They create and remove their own temporary files and assert content
preservation unconditionally. Set `VELIQO_TEST_ROOT` to run them on a specific
volume:

```sh
VELIQO_TEST_ROOT=/mnt/btrfs cargo test -p veliqo --test integration_fs
```

Set `VELIQO_TEST_REQUIRE_DEDUPE=1` to require native sharing on Linux.

Content-defined chunking has its own reproducible benchmark, including chunk
size percentiles and how many chunks survive an insertion:

```sh
cargo run --release -p veliqo-core --example bench_chunking
```

Persistent content plans can reuse validated full-hash hints. Live refresh
still reconciles the tree when event continuity cannot be established.
See the [content index](docs/architecture/content-index.md) for usage and safety limits.

Planning benchmarks are reproducible (deterministic content) and compare
bounded worker counts:

```sh
cargo bench -p veliqo-core --bench planning
```

Execution is benchmarked against a synthetic in-memory backend, so it measures
planner-to-executor overhead rather than disk time:

```sh
cargo bench -p veliqo-engine --bench execution
```

The metrics harness measures scanning, hashing, and planning with wall time,
throughput, CPU time, peak RSS, and block I/O counters:

```sh
cargo run --release -p veliqo-core --example bench_metrics
```

## Engineering and research

Veliqo maintains a separate experimental research track for persistent indexes,
formal verification and native access performance. Experimental prototypes and
research targets are not release guarantees. Consult the current release evidence
for verified results and limitations.

- [Trust Center](TRUST.md)
- [Security policy](SECURITY.md)
- [Documentation](docs/README.md)

## License

ISC. See [LICENSE](LICENSE).
