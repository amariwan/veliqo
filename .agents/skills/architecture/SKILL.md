---
name: architecture
description: Use when deciding Veliqo module or crate boundaries, dependency direction, interface shape, or recording a design decision in an ADR.
---

# Architecture

## Activate when

The task adds a crate or module, moves responsibility between layers, changes a
public interface, introduces a dependency, or asks for a design decision or ADR.

## Inputs

- The responsibility that needs a home and its callers.
- `docs/architecture/workspace.md`, `docs/architecture/runtime.md` and existing
  ADRs in `docs/adr`.
- The current dependency graph from `Cargo.toml` files.

## Workflow

1. Describe the responsibility in one sentence and list its inputs, outputs and
   failure modes.
2. Find the existing owner before proposing a new module. Reuse beats addition.
3. Prefer a deep module: a small interface over substantial behavior. Keep
   domain policy out of platform code and platform details out of domain types.
4. Check dependency direction: `domain` must not depend on `apfs` or `cli`;
   policy decisions must not bypass engine safety checks.
5. Compare at least two options with their costs. Choose the simplest that
   satisfies the requirement and record rejected options.
6. Write an ADR for a significant, hard-to-reverse decision. Implement the
   smallest sound change and update the architecture docs.

## Source map

- `crates/domain`, `core`, `policy`, `engine`, `apfs`, `persistence`, `system`,
  `cli`, `veliqo`.
- `docs/architecture/workspace.md`, `runtime.md`, `schema.md`.
- `docs/adr` - decision records.

## Verification

```sh
cargo metadata --no-deps --format-version 1 > /dev/null
cargo check --workspace --all-features --locked
cargo test --workspace --all-features --locked
just docs-check
```

Add or update a dependency-direction test when the boundary is critical.

## Acceptance criteria

- The responsibility has exactly one owner.
- Dependency direction stays acyclic and layered.
- The interface is smaller than the behavior it hides.
- A significant decision is recorded, and documentation matches the code.

## Output

The decision, the alternatives rejected with reasons, the implemented boundary
and verification results.

## Failure and escalation

Block when the requirement forces a circular dependency or a safety bypass.
Escalate a breaking public interface change before implementing it.

## References

- `INVARIANTS.md`
- `docs/architecture/workspace.md`
- `docs/adr`
