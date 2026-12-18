---
name: implementation
description: Use when a Veliqo task needs working code end to end: wiring a feature through domain, policy, engine, platform and CLI layers with tests.
---

# Implementation

## Activate when

The request is to add a feature, change behavior, fix a defect with code, or
finish a partially implemented path. This is the default execution skill when no
narrower skill owns the task.

## Inputs

- The requested behavior and its acceptance criteria.
- The narrowest owning modules, found by search rather than a repository scan.
- Existing tests and documentation for that behavior.

## Workflow

1. Restate the acceptance criteria as observable outcomes. Ask only when a
   genuine ambiguity blocks correctness.
2. Locate the owning code with `rg` and read the relevant modules, their tests
   and their docs.
3. Implement the smallest complete behavior through the proper layer:
   `domain` types, `policy` decisions, `engine` planning, platform crates for
   native work, `cli` for presentation. No shortcuts around safety checks.
4. Cover edge cases and failure paths, not only the happy path. Preserve
   backward compatibility unless the change is explicitly breaking.
5. Add regression tests. Run focused checks while iterating, then the workspace
   gate once.
6. Update documentation that describes the changed behavior. Do not substitute
   a document for the implementation.

## Source map

- `crates/domain` - shared contracts and types.
- `crates/policy` - versioned rules and deterministic decisions.
- `crates/core` and `crates/engine` - discovery, planning and execution.
- `crates/apfs`, `crates/system`, `crates/persistence` - platform and state.
- `crates/cli`, `crates/veliqo` - CLI and public SDK.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
cargo build --workspace --locked
```

Run the narrower package checks first when the workspace gate is slow.

## Acceptance criteria

- Every acceptance criterion has a passing test or recorded evidence.
- No placeholder, stub or silently skipped path remains.
- Safety invariants hold and the diff is limited to the task.
- Documentation and CLI help match the behavior.

## Output

What changed, commands and results, and any limitation that remains. No claim of
success without evidence.

## Failure and escalation

Block only for a real external blocker: missing capability, ambiguous product
decision, unavailable platform or failing unrelated gate. Report the exact
blocker and what was completed. Never overwrite concurrent work.

## References

- `INVARIANTS.md`
- `.agents/rules/core.md`
- `.agents/workflows/feature.md`
