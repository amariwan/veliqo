# AGENTS.md

Veliqo is a Rust 2024 workspace: a macOS APFS storage optimizer with a
library-first SDK. Priority: **data integrity > correctness > security >
maintainability > performance**.

## Where the rules live

- `INVARIANTS.md` - canonical safety and engineering invariants (`INV-*`).
- [Code guidelines](docs/code-guidelines.md) - engineering rules (`GOV-*` through
  `TEC-*`); read the sections relevant to the change.
- `.agents/registry.toml` - index of skills with activation metadata.
- `.agents/rules/` - core, safety, git/release and verification rules.
- `.agents/workflows/` - feature, review, debugging, release, multi-agent.
- `docs/` - product documentation.

Always-loaded context is this file plus skill descriptions. Do not inject the
skill catalog, full documentation or the repository into a request.

## Non-negotiables

- Data integrity outranks every other goal. Fail closed on uncertain state.
- Revalidate file identity and metadata immediately before mutation.
- Never mutate real user data in tests.
- Preserve concurrent work; never force-push, hard-reset or clean it.
- No commit, push, tag or publication without explicit authorization.
- No secret, personal path or private dataset in published material.

## Tests

Unit tests are co-located with the code they test, never embedded in
production source files.

- Each module's tests live in a sibling `<module>_tests.rs` file (for
  `mod.rs`, `mod_tests.rs`), kept directly beside the implementation.
- Register them with `#[cfg(test)]`, `#[path = "<module>_tests.rs"]` and
  `mod tests;`.
- Never create centralized `src/tests/` directories. Integration tests stay in
  the crate's `tests/` directory.
- Test files reach private items through `use super::*;`. Never widen a
  production API just to make it testable.
- `cargo xtask ci architecture` (also `just architecture-check`) rejects inline
  `#[cfg(test)] mod ... { ... }` blocks in production sources.

## Work loop

1. Inspect the owning code, its tests and docs with targeted search.
2. Choose the smallest sound change; reuse before adding.
3. Implement the complete behavior with regression tests.
4. Run focused checks, then the workspace gate.
5. Report evidence, not intentions.

## Code discovery

Start narrow; never scan the whole repository.

- Architecture, dependency or cross-module questions: `just graph-query "..."`.
  The Graphify index lives in `graphify-out/`; it is generated, never committed.
- Exact text, regex or file names: `just search PATTERN` (ripgrep).
- A symbol's definition or its callers: `just symbol NAME` / `just references NAME`.
- Read only the hit's file and line range: `just read FILE`.
- The graph is incremental: `just graph` builds it, `just graph-sync` updates it
  when stale, `just graph-check` validates it. Queries fall back to ripgrep when
  the index is missing, stale or unknown, so discovery never blocks on the index.
- `.graphifyignore` excludes build artifacts, dependencies, caches and secrets
  from indexing. Never index or publish private material.
- Keep terminal output compact: `just agent-test`, `just agent-errors COMMAND`,
  `just read FILE` (RTK-filtered).

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
cargo build --workspace --locked
```

Use `just docs-check` for documentation, `just formal` for proofs and
`just crash-simulation` for journal recovery. Report skipped checks.

## Output contract

Status (completed, partial or blocked), implemented changes, verification
commands and results, measured impact, remaining limitations and exact
blockers. Keep it concise.

## Harness commands

```sh
just agents-check   # validate registry, schemas, budgets, links, secrets
just agents-eval    # routing and context metrics
just agents-doctor  # local runtime and wiring check
just skills-list    # registered skills and token estimates
just graph-query "..."  # Graphify architecture lookup (falls back to rg)
just search PATTERN     # exact ripgrep search
just symbol NAME        # symbol definition lookup
just graph-sync         # incremental index update
just graph-metrics      # measured tokens, latency and accuracy
```
