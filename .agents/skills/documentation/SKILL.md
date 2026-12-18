---
name: documentation
description: Use when Veliqo behavior changes and README, Rustdoc, CLI help, guides, diagrams or changelog must be updated and checked in the same change.
---

# Documentation

## Activate when

The task changes user-visible behavior, public API, CLI flags, policy format,
schema, or asks for a guide, README, Rustdoc or diagram update.

## Inputs

- The behavior change and the documents that describe it.
- `docs/README.md` and the content index.
- `just docs-check` and the tooling in `docs/tooling.md`.

## Workflow

1. Find every document that asserts the old behavior: README, crate docs,
   Rustdoc comments, CLI help, examples, diagrams, policy/schema references.
2. Update behavior and documentation in one change. A documentation-only patch
   is not a substitute for requested functionality.
3. Write for the reader's task: a quick start stays short, reference docs stay
   exact, explanations state trade-offs.
4. Add a runnable example when a code sample changed; examples are tested.
5. Regenerate generated docs instead of hand-editing them:
   `cargo xtask docs generate`.
6. Run the documentation gate and review generated diffs.

## Source map

- `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `TRUST.md`.
- `docs/` - architecture, trust, security, ADRs, metrics, diagrams.
- `crates/*/docs` - crate-level documentation.
- `xtask/src/docs.rs` and related documentation scripts.

## Verification

```sh
just docs-check
cargo doc --workspace --all-features --no-deps --locked
cargo test --workspace --all-features --doc --locked
```

`just docs-check` also runs Markdownlint, examples, package docs and the site check.

## Acceptance criteria

- Every document that described the old behavior is updated.
- Code examples compile and run.
- Public items have Rustdoc with a contract, not a restatement of the name.
- Link, fence and generated-content checks pass.

## Output

Documents changed, the behavior they now describe, and the checks run.

## Failure and escalation

Block when documentation would require publishing private material; follow
`.agents/skills/publication-safety` instead. Report checks that need a browser or
network as skipped.

## References

- `INVARIANTS.md`
- `docs/README.md`
- `docs/tooling.md`
