<!-- Generated from docs/architecture/runtime.md by cargo xtask docs generate. -->

# Optional runtime

Automation is off by default. Create a version 1 TOML file outside the watched
directories. Relative paths resolve beside the file. Roots must exist, must be
directories, and must not be symlinks or protected locations.

```toml
version = 1
paths = ["/absolute/path/to/files"]
# policy = "/absolute/path/to/policy.toml"
cooldown_seconds = 60
reconcile_seconds = 900
queue_depth = 256
budget_seconds = 300
min_free_bytes = 1073741824
max_workers = 4
```

```sh
veliqo runtime enable --config runtime.toml
veliqo runtime status
veliqo runtime jobs --limit 50
veliqo runtime pause
veliqo runtime resume
veliqo runtime reload --config runtime.toml
veliqo runtime cancel 42
veliqo runtime schedule
veliqo runtime run-once
veliqo runtime disable
```

Each command accepts `--state PATH` after the subcommand. Use a dedicated
directory outside the roots; on Unix it must be owned by the current user and
have mode 0700. `runtime run` runs the scheduler in the foreground when enabled.
`run-once` uses the saved configuration without installing or enabling a service.
`schedule` requests discovery from the running scheduler. Cancelling a job does
not permanently exclude its path from later discovery.

The user service uses launchd on macOS, systemd user units on Linux, and
Task Scheduler at logon on Windows. The Windows task uses the interactive user
token, restarts on failure, and has no execution time limit. The relevant service
manager must be available; installation failures are returned to the caller. Windows filesystem
mutations remain subject to the existing backend gates. No elevation is requested.

SDK hosts can use `veliqo::runtime::Runtime`: call `configure` with `false`,
then `enable_service_with` with the installed Veliqo CLI executable, or use
`enable` and `run` to manage the scheduler in their own process. `pause`,
`resume`, `reload`, `cancel`, `status`, `jobs`, `schedule`, and `run_once` are
available directly. Cancellation is cooperative.

SQLite stores jobs, the incremental discovery frontier and immutable policy
text. Reload validates before switching the active snapshot and cancels
superseded jobs. Recovery requeues interrupted jobs for a fresh scan; it never
replays file mutations. Unsettled or unreadable journal records block autonomous
mutation. Inspect with `veliqo --recover`; unreadable records require manual review.
The optimizer retains its normal identity and replacement
checks. A process lock serializes mutations across volumes, including nested
mounts; per-volume locks and controllers coordinate root volumes conservatively.
Files remain directly accessible without the runtime.

The scheduler uses a bounded native filesystem notification channel, SQLite
transactions and cooperative worker threads. A periodic reconciliation repairs
missed notifications. This avoids an async runtime dependency for the blocking
filesystem and APFS operations.

Resource decisions use available memory, disk space, CPU, throughput, metadata
probe latency, thermal and power signals where supported. macOS and Windows also
sample the foreground application's CPU time. Missing counters remain unknown; load is
a proxy for foreground activity. Metadata latency is a probe, not a measurement of
all storage I/O. Two healthy samples are required to resume after pressure.
Measured savings and cost guide future ordering; repeated zero benefit increases
cooldown. Execution budgets cancel cooperatively. Discovery indexes file sizes
incrementally. A directory job also considers up to 2048 size matches from other
discovered directories on the same volume. The optimizer verifies contents and file identity before
sharing blocks. The bound and discovery order can limit matches; use the
foreground optimizer when a full tree comparison is needed.

Run the controller and native telemetry benchmark with
`cargo run --release -p veliqo --example bench_runtime`. It accesses no user files.
