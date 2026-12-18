---
name: rust-engineering
description: Use when writing or reviewing Rust in Veliqo: ownership, lifetimes, trait and type design, error handling, clippy findings and unsafe boundaries.
---

# Rust engineering

## Activate when

The task changes Rust source, resolves compiler or clippy errors, designs a
type or trait, touches `unsafe`, or asks for idiomatic Rust in this workspace.

## Inputs

- The affected crate and the failing command or requested behavior.
- Workspace lint and dependency settings in `Cargo.toml`, `deny.toml` and
  `clippy.toml` if present.
- The surrounding modules and tests, read before changing signatures.

## Workflow

1. Reproduce the compiler, clippy or test failure. Read the full diagnostic.
2. Fix the cause, not the symptom: ownership and lifetime errors usually mean
   the data flow is wrong, not that a clone is missing.
3. Prefer domain types over primitives. Make invalid states unrepresentable
   where the cost is small. Avoid speculative generic abstraction.
4. Handle errors explicitly. No `unwrap`, `expect` or `panic!` on recoverable
   production paths. Preserve error context.
5. For `unsafe`, document the invariant, validate every boundary and keep the
   block as small as possible. Prefer safe alternatives.
6. Add a regression test for the behavior, then run the focused checks.

## Source map

- Workspace manifests: `Cargo.toml`, `crates/*/Cargo.toml`, `deny.toml`.
- Crates: `crates/domain`, `core`, `policy`, `engine`, `apfs`, `persistence`,
  `system`, `cli`, `veliqo`.
- Conventions: `CONTRIBUTING.md` and each crate's `docs`.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test -p <affected-crate> --locked
cargo build --workspace --locked
```

## Acceptance criteria

- The diagnostic is resolved without suppressions or lint allows.
- Public behavior is covered by a test.
- No new dependency or abstraction is introduced without justification.
- Formatting, clippy and tests pass for the affected crate.

## Output

The change, the commands run with results, and any remaining compiler or
platform limitation stated explicitly.

## Failure and escalation

Block when a fix would require weakening a safety invariant, when the MSRV
(1.91) is exceeded by a dependency, or when a check cannot run on this host.
Report the exact command and error instead of guessing.

## References

- `INVARIANTS.md`
- `CONTRIBUTING.md`
- [quality gates](references/quality-gates.md)
