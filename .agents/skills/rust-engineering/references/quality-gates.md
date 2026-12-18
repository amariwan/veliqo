# Rust quality gates

## Order

1. `cargo fmt --all -- --check` - cheap, catches churn.
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`.
3. `cargo test -p <crate> --locked` while iterating.
4. `cargo test --workspace --all-features --locked` once.
5. `cargo build --workspace --locked`.
6. `cargo doc --workspace --all-features --no-deps --locked` for public API changes.

## Toolchain

- Edition 2024, MSRV 1.91. A dependency that raises the MSRV is a release decision.
- No lint suppressions (`#[allow]`) without a comment naming the reason and an
  issue or invariant.
- `deny.toml` owns dependency policy; run `just deps-check` and `just deps-security` when dependencies change.

## Review questions

- Can an invalid state be constructed? If yes, is there a type that prevents it?
- Is the error type structured, or a stringly-typed catch-all?
- Does a `clone` hide a lifetime or ownership misunderstanding?
- Is `unsafe` minimal, documented and validated at the boundary?
- Does the test fail for the right reason without the fix?
- Is the abstraction used more than once, or speculative?
