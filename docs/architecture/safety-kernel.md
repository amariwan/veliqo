# Safety kernel

The safety kernel and its native adapters authorize APFS replacement and
Linux range sharing in every build. The `experimental-safety-kernel` feature
remains available for compatibility and does not control authorization.
Temporary test files and recovery operations have separate boundaries.
Kernel proofs cover the production predicates they invoke.

Certificates bind identity, generation, content, metadata, filesystem
capabilities, policy and synchronization requirements. Native adapters
construct them from fresh descriptor observations and recheck live objects at
the mutation boundary. Permits are consumed by the issuing kernel. Recovery
recognizes the original using identity, generation, timestamps, length and
content. A committed result also requires the destination identity, generation
and binding from durable protocol evidence. A digest alone never settles an
operation. Older records without destination evidence remain manual when the
original cannot be established.

APFS replacement rejects hardlinks, ACLs and unsupported resource forks.
It checks staged content and metadata, retains the old inode on uncertainty,
and synchronizes the directory before removing the old name. Linux sharing
uses the kernel compare-and-share operation and verifies the target afterward.
The adapters cannot exclude every race with an uncooperative writer or provide
a portable atomic conditional unlink. Filesystem and storage hardware behavior
remain part of the trust base.

## Verification

The revision, source digest, commands, results and limitations are recorded in
[VCE-01.3 evidence](../../verification/vce-01.2.json). Run
`cargo xtask verify safety-source-digest` to compare the current checkout with
the recorded digest. The [source manifest](../../verification/vce-01.3-source-manifest.json)
contains per-file hashes, including untracked source and deleted tracked files;
`cargo xtask verify safety-source-digest --manifest` prints them.
The digest covers the source and build inputs selected by the command. It excludes
documentation and generated evidence. The Git revision is the base of the dirty
working tree.
If the checkout's Git metadata is unavailable, set `GIT_DIR` to a recovered
repository and `GIT_WORK_TREE` to the checkout before running the digest
command. The content digest identifies the tested source even when the working
tree differs from the base revision.

The [transition manifest](../../crates/domain/tests/fixtures/safety-transitions.json)
covers the defined public execution, recovery and private permit transitions.
Its coverage does not measure all instructions or filesystem behavior.
The final transition checks cover all 33 defined cases. The safety and
certificate mutation run caught 224 mutants, with 30 unviable and no surviving
mutants or timeouts. The final source was checked against the mutation snapshot
before its results were reused.
Kani checks bounded calls to production code. Verus extracts production
certificate, descriptor matching and recovery decision predicates and checks
them against the abstract model in `verification/verus/evidence_model.rs`.
The proofs trust native descriptor observations, evidence construction, hash
collision resistance, the compiler and verification tools. They do not prove
OS syscall behavior, storage persistence or power-loss durability.
The final checks verified seven safety and one certificate Kani harnesses and
seven Verus obligations.

~~~sh
cargo test -p veliqo-domain --features experimental-safety-kernel --lib --test safety_transitions --test safety_kernel_adversarial --locked
cargo kani -p veliqo-domain --features experimental-safety-kernel --harness safety::proofs
cargo kani -p veliqo-domain --features experimental-safety-kernel --harness certificate::proofs
cargo xtask verify safety-verus --verus /path/to/verus
cargo xtask verify safety-mutants --state target/new-safety-mutants
bash scripts/verify_linux_filesystems.sh
cargo test -p veliqo-apfs --test crash_recovery --locked
~~~

Mutation testing uses an isolated snapshot. Use a new state directory for
changed inputs. The `--reuse` option checks the snapshot, outcomes and current
domain and build inputs before accepting a completed run. Unviable mutants are
reported separately from caught and surviving mutants. Linux native tests run
on disposable Btrfs and XFS loop images in Docker with and without default
features. The source is mounted read only. Btrfs snapshot checks run on Btrfs.
APFS tests use temporary files on the host filesystem.

Build the benchmark with the command below and pass the executable reported by
Cargo to the harness. The harness requires macOS on AC power, checks thermal
warnings and load before and after each process, and rejects frequency drift
above 5% when frequency is readable.

~~~sh
cargo bench -p veliqo-domain --features experimental-safety-kernel --bench safety_kernel --locked --no-run
cargo xtask verify safety-bench --binary BINARY --output OUTPUT
~~~

The primary workload performs three 1 MiB BLAKE3 hashes in each path. The
safety path includes certificate verification and execution. Certificate
issuance is outside the measurement. Twenty processes each warm both paths
and measure 24 balanced randomized pairs of 64 iterations. The primary
statistic is the median of process medians. A 20,000-resample percentile
bootstrap estimates the 95% interval. A circular block bootstrap with block
length 4 checks sensitivity to short-range dependence. Raw pairs and environment
readings are in the [benchmark evidence](../../verification/vce-01.3-benchmark.json).

The measured median was 0.120% with a 95% interval of -0.305% to 0.410%.
The block interval was -0.288% to 0.332%. Paired p95 was 4.076% and p99 was
7.938%. The paired log-ratio effect size was -0.051 and the variance was
13.526 percentage points squared. The upper bound for the primary statistic
was below 1%. The shared host reported no thermal warnings and ran on AC.
Load averages ranged from 6.45 to 9.89 on 18 logical CPUs. Frequency could
not be read or pinned. These measurements cover the defined in-memory workload.
They do not establish native I/O performance or a tail bound.

Physical power-loss validation remains **NOT VERIFIED**. The
[lab protocol](../trust/physical-power-loss-protocol.md) specifies the dedicated
hardware, instrumentation and measurements required.
