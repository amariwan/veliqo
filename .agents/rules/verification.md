# Verification rules

## Evidence, not assertion

- Every completion claim names the command and its result.
- Never fabricate output, benchmarks or test results. Never describe a check as
  passed when it was skipped or failed.
- Report pre-existing failures separately from regressions you introduced.

## Choose the smallest sufficient gate

1. Changed one crate: `cargo test -p <crate> --locked` plus clippy on that crate.
2. Crossed a crate boundary or changed a shared type:
   `cargo test --workspace --all-features --locked`.
3. Release, dependency, documentation or platform change: run the matching gate
   in `.agents/skills/release-engineering`, `.agents/skills/documentation` or
   `.agents/skills/cross-platform`.
4. Safety-critical change: add the focused crash, native or formal check.

## Required gates for code changes

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
cargo build --workspace --locked
```

## Reporting

- State each check as pass, fail or skipped with the reason.
- A skipped check is a limitation, not a pass.
- Keep output bounded: summarize long logs and cite the file or command.
- Bind performance and release evidence to the revision and environment.

## When a gate fails

Fix it if it is in scope. If it is unrelated or environmental, report it with the
exact error and continue with the checks that can run. Do not disable a lint, test
or safety check to get a green result.
