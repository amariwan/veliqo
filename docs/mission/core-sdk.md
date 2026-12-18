# Core and SDK mission checklist

The acceptance criteria are registered in [core-sdk.toml](../../verification/core-sdk.toml).
This checklist covers the nine core crates and their SDK and CLI. Platform,
desktop, GUI and server infrastructure are outside the mission.

## Status and evidence

Complete means the stated criterion has reproducible evidence for its stated
scope. Partial means an implementation exists but the full criterion remains
unverified or unmet. The source revision and commands for each evidence set are
recorded below and in the linked measurement files. A passing test does not
establish a broader native or performance guarantee.

| Requirement | Status | Acceptance criterion | Evidence and remaining limitation |
|---|---|---|---|
| Core contracts | Complete | Core, domain, policy and engine contract tests and lint pass. | Workspace tests and strict Clippy; see gate evidence. |
| Integrity | Partial | Safety certificates and journal recovery pass tests, bounded fuzzing and mutation checks. | Safety and journal tests, fuzz and mutation runs passed; native failure coverage remains open. |
| Formal | Complete | Configured bounded Kani and TLA+ checks pass. | `just formal`; bounded models only. |
| SDK | Complete | SDK integration contracts pass on this host. | SDK integration and native backend tests; see gate evidence. |
| SDK progress | Complete | Scan, plan and finish events are ordered on the caller thread. | `progress_events_are_ordered_and_finish` in the SDK integration suite. |
| Performance | Partial | At least 90% of a controlled hardware scan baseline, near-linear scaling and less than 5% regression at millions of entries. | Million-entry synthetic run passed; controlled hardware and scaling comparisons remain open. |
| Native integrity | Partial | Native filesystem failure and power loss evidence covers supported backends. | Disposable APFS, Btrfs and XFS tests; physical power loss and Windows runtime remain unverified. |
| Cross-platform | Partial | SDK and native contracts pass on every supported platform. | macOS runtime and Linux disposable volume tests passed; Windows cross-compilation is not runtime validation. |
| Accounting | Partial | Distinguish logical, allocated, estimated and observed physical bytes with uncertainty. | Native extent and volume measurements distinguish these quantities; attribution with external references and snapshots remains unproven. |
| Incremental | Partial | Equivalent plans achieve 10–100× on mostly unchanged representative datasets. | [Planning and discovery measurements](core-sdk-benchmarks.json) compare equal plans and an immutable trusted tree. Live reconciliation and representative end-to-end workloads remain open. |
| Compression | Partial | Preserve native access and attain 95% of safely realizable reference potential. | [Native measurements](core-sdk-native-benchmarks.json) cover six synthetic cases; the aligned reference is an upper bound and the representative study remains open. |
| Resources | Partial | Enforce memory budgets and protect foreground workloads. | Bounded planner, resource policy and tests exist; sustained pressure validation remains open. |
| Access | Partial | Preserve native access and measure search and read latency percentiles. | Native access and document benchmarks passed on disposable data; representative application and search workloads remain open. |
| Lifecycle | Partial | Reconcile lost events and concurrent index updates within storage bounds. | Watch, reconciliation, concurrency and pruning tests cover bounded cases; sustained native event loss remains open. |
| Recovery | Partial | Fault inject every journal transition and verify recovery on disposable native volumes. | Journal simulation and native recovery tests passed; physical power loss remains open. |
| SDK and CLI | Complete | Stable typed contracts, cancellation and reproducible integration tests. | SDK and CLI workspace tests on this host; cross-platform runtime is tracked separately. |
| Engineering | Partial | Workspace gates and Core/SDK fuzz, mutation, concurrency and formal checks pass. | Gate, fuzz, mutation and formal evidence below; current source matching and native scope must be checked for each run. |
| Documentation | Partial | Document contracts and reproducible evidence while preserving the sealed release candidate. | This checklist and linked reports cover the Core and SDK; release readiness checks remain subject to the sealed candidate. |

## Reproduction

Run from the checkout under test:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
cargo build --workspace --locked
cargo test -p veliqo --test integration_fs --test native_backends --locked
just formal
VELIQO_VERIFY_BENCH=1 bash scripts/verify_linux_filesystems.sh
cargo xtask benchmark core-sdk --rounds 7 --output /tmp/core-sdk-benchmarks.json
```

The native command uses disposable Linux volumes and requires Docker with
privileged container support. The formal command requires Kani and Java.
Benchmarks should run on an idle host; report the hardware, workload, cache
state and concurrent load. The planning benchmark excludes scan and index
opening, simulates a cold clock and unshared extents, and checks plan equality.
Trusted discovery uses a complete immutable change history; normal live
discovery reconciles the tree. The reference for native savings excludes policy
and kernel rejection and is an upper bound. Mapped savings and volume free
space are separate measurements.

## Additional evidence

- Safety and journal fuzzing: 120 seconds each; 13,057,301 and 182,124
  executions respectively. Reproduce with the commands in
  [the coordinator registry](../../verification/core-sdk.toml).
- Mutation testing: 254 safety and certificate mutants, 224 caught and 30
  unviable; none missed. The run used an isolated workspace.
- The synthetic million-entry run used 92,000,000 logical bytes. Initial
  indexing took 26,910.585 ms, warm refresh 2,967.996 ms and a one-path
  incremental refresh 2,910.270 ms. Snapshot delta took 0.289 ms. The
  database occupied 1,012,781,056 bytes after close. These are host observations,
  not hardware baseline or CPU scaling measurements.
- Native APFS whole-file sharing is supported. APFS partial sharing remains
  disabled because it cannot provide the required atomic compare and share
  guarantee. Windows mutation remains disabled pending native validation.
  See [native partial deduplication](../native-partial-deduplication.md).
- Physical power loss, energy, sustained resource pressure, Windows runtime,
  and a controlled representative efficiency study require additional
  evidence. The sealed release candidate remains unchanged.
