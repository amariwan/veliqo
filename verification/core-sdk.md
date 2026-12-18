# Core and SDK engineering coordination

The verification registry is `verification/core-sdk.toml`. Mission ownership,
dependencies, priorities and VCE mappings are in
`verification/core-sdk-missions.toml`. The VCE labels are inferred from sealed
candidate area titles. Confirm them against the original mission brief before
treating the mapping as authoritative.

## Verification

Use a dedicated Cargo target directory for the coordinator. Other linked
checkouts can share the default target directory, so their artifacts must stay
separate from the coordinator executable and its verification builds.

```sh
export CARGO_TARGET_DIR="$(git rev-parse --path-format=absolute --git-common-dir)/veliqo-core-sdk/bootstrap-target"
cargo xtask coordinator status
cargo xtask coordinator mission status
cargo xtask coordinator snapshot
cargo xtask coordinator snapshot-run format core-tests sdk-tests
cargo xtask coordinator snapshot-run all --wait-external --cpu 4 --memory-mib 8192 --disk-mib 16384 --io-slots 4
```

Snapshots contain the configured source inputs, including untracked files.
Their manifests bind content, Git revision, toolchain and host. Source files are
read-only and build output is stored separately. Snapshot integrity is checked
before and after execution. Development may continue in the active checkout.

Jobs reserve CPU, memory, disk and I/O across coordinator processes. These are
scheduler reservations, not operating system limits. Benchmarks wait for
exclusive coordinated access and known external verification workloads.
Benchmark evidence also records the processor, operating system build, memory
and logical CPU count. Benchmark-specific environment overrides are removed.
Measurements above half the detected logical CPU count are rejected.
`--wait-external` waits for resources and matching workloads. Without it,
blocked jobs remain available for a later run. A time limit can be set with
`--budget-seconds N`. Interruptions stop child process groups and persist
checkpoints. Repeating the command reuses valid results, fuzz corpora and
mutation checkpoints in the common Git directory under
`veliqo-core-sdk/artifacts/`. Proofs restart at job boundaries.

Evidence keys include the command and acceptance checks, declared source scope,
shared dependencies, compiler and relevant tool versions, and host. Scope
definitions must cover local dependencies. Changes invalidate affected evidence;
independent jobs retain their results. Changes to shared inputs or registry
configuration require restarting the coordinator. Manual evidence binds to the
full revision. Do not use a successful command alone to close criteria that
require independent native or performance evidence.

Optional tools include cargo-fuzz with nightly, cargo-mutants, Kani and Java
for TLA+. Missing tools are reported as blocked. No external service is
required.

## Engineering execution

```sh
cargo xtask coordinator mission run --budget-seconds 3600
cargo xtask coordinator mission run --adapter /path/to/local-adapter --timeout-seconds 3600
```

The coordinator discovers a local `codex` executable on PATH when no adapter
is specified. A local adapter receives a JSON request on stdin with the task,
owned paths, source digest, approach and previous attempts. Codex uses its
noninteractive execution interface. No adapter is needed for verification or
status. Verification runs in a separate process against an immutable snapshot. The
mission planner can dispatch failures as checks finish, while other checks continue.
Only failed automated jobs trigger implementation dispatch. External
evidence remains open until reviewed.

For a supported interactive engineering agent, prepare a claimed linked
checkout for a ready mission and record the printed source digest. The agent
works only within the mission's declared paths. Integrate the resulting
uncommitted changes with the recorded digest after the agent finishes.

```sh
cargo xtask coordinator mission checkout access
cargo xtask coordinator mission integrate access SOURCE_SHA256
```

Integration verifies the original snapshot, checks ownership and conflicts,
and runs targeted verification on a new snapshot. The linked checkout is
retained for inspection. A failed integration retains the claims and worktree.

Each task gets an isolated linked worktree populated from the source snapshot.
Exclusive claims protect overlapping paths. Proposals are integrated against
the original snapshot with conflict detection, durable recovery journals and
backups. Targeted verification follows each integration. Interrupted work and
attempt history remain on disk. A task may try a second distinct approach after
an unsuccessful attempt. Failed or conflicted worktrees are retained for
inspection. No commit, push, tag or publication is performed.

```sh
cargo xtask coordinator claim task-name crates/veliqo/src/example.rs
cargo xtask coordinator release task-name crates/veliqo/src/example.rs
cargo xtask coordinator recover-integrations
```

Claims and checkpoints are stored under the repository's common Git directory
in `veliqo-core-sdk/`, shared by linked worktrees. Release a stranded claim
only after inspecting its associated worktree and process. The older
`worktree-add` and `integrate` commands remain available for explicitly
authorized commit-based workflows. Autonomous execution uses uncommitted
integration.

## Independent evidence

```sh
cargo xtask coordinator attest native-integrity evidence.json --reviewed-by REVIEWER
```

The JSON contains `schema: 1`, `requirement`, `head`, `source_sha256`,
`result: "passed"` and a nonempty `evidence` description identifying the
reviewed report and workload. Use the revision printed by status. The reviewer
must validate the underlying evidence. Source changes invalidate the
attestation. Keep secrets out of reports.
