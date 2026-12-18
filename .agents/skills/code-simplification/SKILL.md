---
name: code-simplification
description: Use when Veliqo code is duplicated, over-abstracted, dead, too long or hard to read, and the goal is a smaller equivalent design.
---

# Code simplification

## Activate when

The request says simplify, clean up, remove duplication or dead code, or a
review finds unnecessary abstraction, deep nesting or an oversized function.

## Inputs

- The code to simplify and its tests.
- The behavior that must not change.

## Workflow

1. Pin behavior first: run the existing tests or add characterization tests.
2. Identify the actual problem: duplication, wrong abstraction, mixed
   responsibility, dead branch, or incidental complexity. Name it.
3. Apply the smallest structural fix:
   - inline a single-use abstraction;
   - extract a named function when a block has one job;
   - replace a boolean cluster with a domain enum;
   - delete dead code and its tests;
   - collapse duplicate implementations into one.
4. Do not change behavior, public API or safety checks as part of a cleanup.
   Separate a behavior change into its own task.
5. Re-run tests and compare the diff. A simplification that adds lines or
   indirection needs a better justification than "cleaner".
6. Stop when the code is clear. Further abstraction without a second user is
   speculation.

## Source map

- Any crate, with the relevant tests beside it.
- `crates/domain/src` - shared types that often absorb duplication.
- `crates/engine/src` - planning paths where parallel implementations appear.

## Verification

```sh
cargo test -p <crate> --locked
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
```

## Acceptance criteria

- Behavior and public API are unchanged.
- Tests pass without modification (except deleted dead tests).
- The result has fewer concepts, not merely different names.
- No safety or validation check is removed.

## Output

The problem, the change, a concise before/after diff summary and verification
results.

## Failure and escalation

Stop when simplification would require a behavior change or would remove a
safety check; propose the separate change instead. Do not refactor unrelated
code in the same task.

## References

- `INVARIANTS.md`
- `CONTRIBUTING.md`
