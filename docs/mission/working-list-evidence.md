# Working list evidence

This records the scope of the items in `VISION.md`. A passing simulation,
cross build, or filesystem capability query is not a native mutation test.
Measurements use generated data only. Raw results and source fingerprints are
linked below; rerun them after relevant code changes.

| Item | Evidence and scope |
| --- | --- |
| P0-01 | `just apfs-recovery`: process exit at journal boundaries and selected metadata on a disposable APFS image. ACL and resource fork refusal are tested. This does not simulate physical power loss; see the [power loss protocol](../trust/physical-power-loss-protocol.md). |
| P0-02 | Hosted [Btrfs job](https://github.com/amariwan/veliqo/actions/runs/51643801901/job/159632702712) passed native compare and share, snapshot accounting and privileged extent accounting on a disposable volume. The [XFS job](https://github.com/amariwan/veliqo/actions/runs/51643801901/job/159632702677) passed native compare and share; the [ext4 job](https://github.com/amariwan/veliqo/actions/runs/51643801901/job/159632702532) passed discovery, capability and preservation checks only. Production Linux mutation remains disabled. |
| P0-03 | The hosted [Windows job](https://github.com/amariwan/veliqo/actions/runs/51643801901/job/159632702704) passed native NTFS capability tests; existing-file mutation remains disabled. ReFS tests were skipped because no dedicated `refs` runner is configured, so ReFS is outside release-supported functionality. |
| P0-04 | `just apfs-space` checks external clones and two APFS volumes, including unknown physical attribution. Snapshot creation was denied by macOS on this host; APFS snapshot support is not claimed. Native APFS compression/edit integration passed on a disposable APFS path. Device-level attribution remains unknown. |
| P0-05 | `just apfs-access-bench` measures native opening, first and random reads, sequential reads and search on generated APFS files. [Native access results](native-access.txt) include content, mmap and search checks. The benchmark rejects a median regression exceeding 5% plus a fixed noise allowance. The APFS compression path also checks staged access before replacement. |
| P1-01 / P1-02 | Policy and domain regression tests cover conservative rounding and separate scan time, including empty scans. |
| P1-03 | [Scan workloads](scan-workloads.json) compare full scans, cold index recording, warm scans and 1% changed files. CPU and OS attributed disk reads are recorded. The OS page cache is not flushed. |
| P1-04 | [Hash budgets](budgets.json) measure bounded buffers and concurrent read calls during CPU and synced write load. Oversize requests are rejected. The limits do not bound total process RSS, OS cache or device bandwidth. |
| P1-05 | Read-only sparse planning tests verify zero ranges, alignment, allocation and change handling. A Linux overlay test exercises native extent discovery. Unknown mappings are skipped; sparse writes are not enabled. |
| P1-06 | Index tests inject corrupted state, failed writes and interrupted rebuilds. Incomplete trees lose trust until explicitly rebuilt and certified. |
| P1-07 | `just apfs-recovery` checks materialization, metadata and cancellation on a disposable APFS image. Space boundary tests cover the preflight reserve and overflow; a real full disk was not induced. |
| P2-01 | [Chunking run](chunking.txt) compares candidates with an exhaustive byte reference and forces hash collisions. It does not establish native sharing on an untested filesystem. |
| P2-02 | [Forecast measurements](forecast.json) compare estimates with observed per-file allocation. The calibration treats missing evidence as uncertainty and does not infer exclusive physical recovery from allocation. |
| P3-01 | [SwiftUI SDK plan](../architecture/swiftui-sdk-plan.md) defines the optional bridge and its acceptance checks. The CLI and Rust SDK remain independent. |

## Reproduce

Run the workspace gates from [the contribution guide](../../CONTRIBUTING.md). On
macOS, use `bash scripts/verify_apfs_recovery.sh`,
`bash scripts/verify_apfs_space.sh` and `bash scripts/bench_apfs_volume.sh`.
The scripts create and detach disposable images. The snapshot check is optional
unless explicitly required; a successful run without a snapshot is partial.

Run the measured examples without competing builds:

```sh
cargo run --release --locked -p veliqo --example bench_scan_workloads
cargo run --release --locked -p veliqo --example bench_budgets
cargo run --release --locked -p veliqo --example bench_forecast
cargo run --release --locked -p veliqo-core --example bench_chunking
```

The recorded runs set `CARGO_PROFILE_RELEASE_LTO=false` and
`CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`. To check the recorded source files:

```sh
shasum -a 256 -c docs/mission/working-list-sources.sha256
```

Native Linux and Windows procedures are in [native filesystems](../native-filesystems.md).
Physical power loss needs a dedicated test host and the separate protocol.

## Measurement environment

The recorded macOS runs used macOS 27.4, Apple Silicon (`aarch64`),
18 logical CPUs and 48 GiB RAM. APFS measurements used generated files on a
disposable image. Runs do not flush the OS page cache or measure physical
device recovery. [Source checksums](working-list-sources.sha256) cover the Rust
sources, Cargo manifests, lockfile and relevant scripts used for these results.

Median scan times were 1.56 ms for full discovery, 3.23 ms for cold index
recording, 0.48 ms for a warm scan and 1.77 ms after 1% of files changed.
The warm run was about 3.25 times faster than the baseline, below the proposed
10 to 100 times target. The OS reported zero attributed disk reads for these
cached scans. Hash budgets limited buffers to 128 or 512 KiB and concurrent
reads to 2 or 8. The access gate passed with its fixed noise allowances.
