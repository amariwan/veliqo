# Crash-Consistent Execution & Recovery

How Veliqo makes compression, deduplication and materialization safe to
interrupt at any point, and how it recovers from the interruption.

## Operation protocol (per mutated file)

1. **Journal start** — append `Started` operation record with the
   target's identity (dev, ino, size, ctime, mtime, generation) and
   `sync_data`. If this fails, the mutation does not happen and the run
   stops further mutations (fail-closed).
2. **Prepare** — build and verify the replacement beside the target
   (compressed copy, clone, or materialized copy), under a
   `.veliqo-tmp.*` name owned via xattr, in a privately-writable
   directory. Content is read back and compared before this point.
3. **Sync the replacement** — `fsync`, or `F_BARRIERFSYNC` when durable
   mode is on, so its data reaches the disk before the swap can expose
   it (Pillai et al., OSDI '14: ordering of data and metadata writes is
   the application's job; macOS has no `fdatasync` ordering guarantee
   past the barrier operation).
4. **Atomic swap** — `renameatx(RENAME_SWAP)` exchanges target and
   temp names. Before it, the target identity is re-validated
   (descriptor + name + generation). After it, the swapped-out file is
   re-inspected: unchanged → unlinked; changed → kept as
   `<name>.veliqo-changed[.n]`, never deleted.
5. **Journal settlement** — append `Completed`/`Failed` and sync. A
   settlement failure stops further mutations; the in-flight record
   stays for recovery.

## Typed state machine

`veliqo_domain::OpState` (`NotStarted → Running → Completed|Failed`)
with `OpTransition::{Begin, Complete, Fail}` (`crates/domain/src/opstate.rs`).
Transitions are idempotent (re-applying the same transition in the same
state is a no-op) and refuse to move a settled operation. The four
states × three transitions are enumerated exhaustively in tests —
stronger here than property sampling because the space has 12 cases.

## Journal

Append-only JSONL, one record per line, each append synced
(`crates/persistence/src/journal.rs`). Appends hold an exclusive
`flock` across torn-line check, write and sync (scans take a shared
lock), so concurrent threads/processes cannot interleave records.
Creating the journal file syncs its parent directory, as does the
cache rename, so the directory entry itself is durable.

Startup/completion is never inferred from changed identity alone:
`Complete` additionally requires the preserved size and mtime, the
operation's end state, and — when recorded (`content_hash`, BLAKE3
hex from the verified prepared copy) — a matching content hash.

- Truncated/foreign lines are **counted as corrupt, never trusted,
  never fatal**.
- A torn final line is terminated before the next append so the
  following record stays readable instead of gluing onto the fragment.
- Schema version mismatch → line counted corrupt.
- Records written before the `identity` field existed deserialize with
  `identity: None` and are treated as unclassifiable (below).

## Recovery (`veliqo_apfs::recovery::recover`)

Read-only and repeatable. For each in-flight operation (start without
settlement), against a fresh scan:

| Classification | Condition | Meaning |
| --- | --- | --- |
| `Retry` | Target identity still equals the recorded identity | Never replaced; may be redone |
| `Complete` | Identity changed **and** target is in the end state (compressed / pure clone / plain+unshared) | Mutation is in place; may be settled |
| `Blocked` | Identity changed but not the end state; target missing/renamed/outside scan; record has no identity; journal unreadable | Completion cannot be established; target left exactly as found |

Ambiguous artifacts — orphaned `.veliqo-tmp.*` files and
`.veliqo-changed` files in scanned directories — are **reported,
never deleted**. Recovery never modifies, unlinks or renames user
files; acting on `Retry`/`Complete` is the next ordinary run's job,
which re-validates everything again.

Inspect a tree without touching it via `veliqo --recover <paths...>`
(macOS): it scans the roots, classifies the platform journal's
in-flight operations, and also sweeps the roots for artifact names
(the scan only lists directories holding a retained file, so an
orphan beside only small files would otherwise be missed). Exit 0 =
clean, 2 = attention needed (blocked finding, corrupt lines,
unreadable journal, or artifacts present).

`veliqo --recover --apply` additionally executes recovery actions
(`apply_recovery`): `Complete` findings are re-verified live and
settled `Completed`; `Retry` findings are re-executed from the
recorded identity (compress / materialize / dedupe with a verified
source) and settled by outcome; `Blocked` findings are never
touched. Settlements are journal records, so a second apply is a
no-op. The first journal failure stops all further actions.

Identity equality is the proof (`Ino`+`ctime`+`mtime`+`size`+
`generation`): a replacement always creates a new inode, and writes
through a descriptor change ctime/generation. This is what makes
restart recovery sound without trusting the journal's silence —
absence of a settlement record is never taken as evidence.

### Process crash vs power loss

The tests simulate **process death** (abandoned prepared copies via
`mem::forget`, unsettled journal records, injected write/sync/swap
failures, and child processes terminated with `process::exit` at the
journal-start, after-prepare, after-swap and torn-write boundaries in
`crates/apfs/tests/crash_recovery.rs`). That proves the state machine and classification logic.
Real power loss additionally needs hardware/drive honesty about
fsync — hence the durable-mode barrier sync before every swap — but
is not claimed as tested here; on APFS the volume journal bounds the
damage window, and recovery classification does not depend on which
records survived, only on target identity + state.

## Autonomous runtime gate

The background runtime (`optimize_with_budget`, the single execution
choke point for scheduled and one-shot runs) inspects the journal
before any mutation: an unreadable journal or any unsettled
in-flight operation returns `WouldBlock` ("recovery required") until
the findings are resolved via `--recover [--apply]`. Historical
corrupt lines alone only warn — a torn fragment cannot hide a
mutation, which is journaled before it happens.

## Fault injection (deterministic, test-only)

| Fault | Where | Simulates |
| --- | --- | --- |
| `JsonlJournal::with_faults(partial_record, failed_sync)` | persistence | Disk-full mid-append; failed journal sync |
| `sys::arm_sync_failure()` (thread-local, once) | apfs `sys::fsync`/`barrier_fsync` | Failed replacement sync before swap |
| `replace::tests::arm_swap_failure()` (thread-local, once) | apfs `Tmp::replace` | Failed atomic swap |
| `replace::tests::BEFORE_SWAP` hook (pre-existing) | apfs `Tmp::replace` | Concurrent writer between check and swap |

## Research basis

- **Pillai et al., OSDI '14** — crash-consistency bugs come from
  unordered persistence, not from the operations themselves. Mapped
  to: sync-before-swap ordering, journal-before-mutation ordering,
  and recovery that re-derives truth from the filesystem.
- **Mohan et al. (CrashMonkey/ACE), OSDI '18** — bounded black-box
  crash testing at every persistence boundary. Mapped to: the
  crash-window tests in `recovery.rs` covering "before start",
  "started, not done", "done, not settled", "settled".
- **`fsync(2)` semantics** — `fsync` alone does not order later
  writes; macOS `F_BARRIERFSYNC` is the ordering barrier used in
  durable mode.

## Tool evaluation

- **proptest** — used where the space is large (`index_properties`,
  `opstate` monotonicity). For the 12-case state machine, exhaustive
  enumeration supersedes random sampling.
- **loom** — not applicable: no lock-free algorithms or custom
  atomics ordering in the new code (state machine is pure; journal
  faults use one-shot `AtomicBool` flags; `TouchedDirs` striping uses
  `std::Mutex`).
- **Miri** — not applicable: the apfs backend is macOS FFI + syscalls,
  which Miri cannot execute.
- **Kani** — the state machine is already exhaustively verified by
  enumeration; a Kani harness would prove the same 12 cases. Not
  adopted (no Kani toolchain in CI).
- **cargo-fuzz** — the journal line parser (bounded to 16 MiB,
  panic-free serde) is a suitable future fuzz target; not added here
  to avoid introducing libFuzzer infrastructure this workspace does
  not otherwise use. Corruption cases are covered by deterministic
  unit tests.

## Test inventory (mapping to requirements)

| Requirement | Coverage |
| --- | --- |
| Termination at every critical transition | `recovery::tests` — before start / started-only / done-unsettled / settled, for compress, dedupe, materialize |
| Interrupted writes, sync failures | journal partial-write + failed-sync tests; `a_failed_sync_preserves_the_original…`; `mutations_record_the_target_identity…` |
| Concurrent modification | `concurrently_modified_target_is_blocked_and_preserved`; pre-existing `replace` BEFORE_SWAP tests |
| Journal corruption | truncated + foreign-schema + corrupt-line recovery tests |
| Failed replacement | `a_failed_swap_preserves_the_original_and_leaves_no_temp` |
| Repeated recovery | idempotence assertions (report equality, files untouched) |
| Insufficient disk space | `materialize_space_guard_is_fail_closed_at_the_boundary`; journal partial write (`WriteZero`) |
| Content & metadata preservation | compressed-target test asserts content, mode, xattr after recovery; dedupe/materialize content asserts |
| Ambiguous artifacts never auto-deleted | orphaned temp + kept-changed tests assert files remain after recovery |
