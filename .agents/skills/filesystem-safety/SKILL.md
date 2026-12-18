---
name: filesystem-safety
description: Use when changing or reviewing filesystem mutation, APFS cloning or compression, file identity, metadata preservation, journals or crash recovery in Veliqo.
---

# Filesystem safety

## Activate when

A change touches `crates/apfs`, `crates/engine`, `crates/system` native backends or
`crates/persistence` recovery code, or the request mentions data loss, clone
replacement, compression, identity checks, metadata, TOCTOU, shared blocks or
crash recovery.

## Inputs

- The requested behavior and the files or operations it affects.
- `INVARIANTS.md`, `docs/security/safety-contract.md` and, for recovery,
  `docs/trust/crash-consistency.md`.
- The current planning, execution and recovery path, read from source.

## Workflow

1. Trace the real path: planning in `crates/engine`, APFS operations in
   `crates/apfs`, platform probes in `crates/system`, journal and cache in
   `crates/persistence`.
2. Identify every mutation point and the descriptor, inode or file identity it
   relies on. Confirm identity and relevant metadata are revalidated
   immediately before the mutation, not only during the scan.
3. Check failure behavior: partial replacement, interrupted journal writes,
   concurrent modification, unsupported capabilities and shared APFS blocks
   (`SHARED_OUTSIDE`). Uncertain state must be treated as unsafe (`INV-004`).
4. Keep recoverable data until the new state is verified (`INV-005`). Clean up
   temporary files only when Veliqo ownership is proven (`INV-007`).
5. Add regression tests with synthetic temporary data. Exercise the failure
   points you changed, including concurrent changes where practical. Never
   mutate real user data for tests.
6. Run the focused checks below and state which native filesystem tests could
   not run.

## Source map

- `crates/apfs/src` - scanning, hashing, clone replacement, compression.
- `crates/engine/src` - planning and execution.
- `crates/system/src/backend` - native backend selection and probes.
- `crates/persistence/src` and `crates/persistence/sql/runtime` - journal and cache.
- `docs/security/safety-contract.md`, `docs/trust/data-integrity.md`.

## Verification

```sh
cargo test -p veliqo-apfs -p veliqo-engine -p veliqo-persistence --locked
cargo clippy -p veliqo-apfs -p veliqo-engine -p veliqo-persistence --all-targets -- -D warnings
just crash-simulation
```

On APFS, run the native volume tests from `docs/trust/platform-validation.md`
when a scratch volume is available. Report every skipped check.

## Acceptance criteria

- No path can mutate a file whose identity or metadata changed after planning.
- Failure and interruption leave either the old state or a verified new state,
  with recovery material retained until verification.
- Shared blocks, unsupported capabilities and uncertain states fail closed.
- Tests cover the changed failure points and pass on the supported platform.

## Output

Changed files, the traced mutation path, tests run with results, native checks
skipped, and remaining risks in severity order.

## Failure and escalation

Stop and report as blocked when the safety contract cannot be satisfied, when a
test would require real user data, or when recovery behavior cannot be verified.
Do not relax an invariant to make a test pass.

## References

- `INVARIANTS.md`
- `docs/security/safety-contract.md`
- `docs/trust/crash-consistency.md`
- [mutation checklist](references/mutation-checklist.md)
