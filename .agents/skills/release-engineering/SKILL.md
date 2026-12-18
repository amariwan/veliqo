---
name: release-engineering
description: Use when preparing, verifying or defending a Veliqo release: version, evidence, reproducible artifacts, SBOM, tags, signing and cargo-dist configuration.
---

# Release engineering

## Activate when

The task mentions a release candidate, version bump, tag, artifact, SBOM,
reproducible build, release evidence, signing or `cargo-dist`.

## Inputs

- The intended version and authorization state.
- `RELEASE_READINESS.md`, `RELEASE_EVIDENCE.json`, `dist-workspace.toml`.
- The current workspace version in `Cargo.toml` and the release scripts.

## Workflow

1. Confirm authorization. Never commit, tag, push or publish without it
   (`INV-010`). Record what was authorized and what was not.
2. Freeze the workspace or record that it was not frozen. Evidence must be bound
   to a revision digest; concurrent edits invalidate stale evidence.
3. Verify version consistency across the workspace, documentation and dist
   configuration before building.
4. Run the release gates: workspace tests, clippy, deny/audit, docs, formal
   checks where required, and the distribution build.
5. Reproduce the artifact from a clean source archive and compare digests.
   Generate the SBOM from the same inputs.
6. Record evidence with exact commands, toolchain and timestamps. Do not claim
   a gate that did not run.
7. If a gate fails, stop the release. Fix the defect or report the blocker.

## Source map

- `dist-workspace.toml`, `release/`, `xtask/src/release.rs`.
- `xtask/src/publication.rs`, `xtask/src/report.rs`, `xtask/src/distribution.rs`.
- `RELEASE_EVIDENCE.json`, `RELEASE_READINESS.md`, `docs/RELEASING.md`.
- `.publication/` - local release candidates (never published as source).

## Verification

```sh
cargo xtask release check --tag v0.0.1
cargo xtask evidence check --snapshot .publication/rc-v0.0.1
cargo xtask release artifacts target/distrib
cargo xtask release repro --output target/trust-evidence/repro.json
just deps-check
just deps-security
cargo dist build
```

## Acceptance criteria

- Version is consistent and the authorization state is explicit.
- Every claimed gate has evidence bound to the revision.
- The artifact is reproducible and the SBOM matches it.
- No tag, push or publication happened without authorization.

## Output

A release status: gates run with results, evidence locations, artifact digests,
unresolved blockers and the authorization state.

## Failure and escalation

Block on any failed gate, stale evidence, unreproducible artifact or missing
authorization. Never paper over a failure with a note.

## References

- `INVARIANTS.md`
- `docs/RELEASING.md`
- [release gates](references/release-gates.md)
