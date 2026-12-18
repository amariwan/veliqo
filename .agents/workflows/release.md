# Release workflow

Use when preparing or verifying a release. Load
`.agents/skills/release-engineering` and `.agents/skills/publication-safety`.

## Preconditions

- [ ] Explicit authorization recorded for repository, version, commit, tag, push
      and publication - each yes or no.
- [ ] Version consistent across the workspace, documentation and dist config.
- [ ] Workspace frozen, or the lack of a freeze recorded.

## Gates

Run in order and record each result. Stop at the first failure.

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`
3. `cargo test --workspace --all-features --locked`
4. `just docs-check`
5. `cargo deny check`
6. `cargo dist build`
7. `cargo xtask release artifacts target/distrib --checksums`
8. `cargo xtask release source-archive target/veliqo-source.tar.gz`
9. `cargo xtask release repro --output target/trust-evidence/repro.json`
10. `cargo xtask evidence check`

## Evidence

- Capture the revision digest at the start and end. If they differ, recapture.
- Record toolchain, host, commands, timestamps and artifact digests.
- Never reuse evidence from another revision.

## Publication

- Inspect the source archive manifest against the allowlist.
- Confirm no PRIVATE, REVIEW REQUIRED, LOCAL or RESEARCH material is included.
- Publish only with authorization; otherwise leave the candidate isolated.

## Output

Release status, gate table, artifact digests, blockers and the authorization
state.
