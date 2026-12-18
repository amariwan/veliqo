# Release evidence

The release evidence manifest records the candidate and verification scope;
the readiness page is rendered from that record. Both are generated per
candidate and attached to the release run instead of being checked in. Results
must identify the exact source digest and revision.

```sh
cargo xtask evidence check
cargo xtask docs readiness --check-rendered
cargo xtask evidence capture --name workspace --scope "Workspace tests" -- cargo test --workspace --all-features --locked
```

For candidate package verification, run `cargo xtask release package-verify`.
It checks each archive using the candidate workspace libraries for dependencies
that have not yet been published. `cargo xtask release install-test` exercises
installation, an upgrade from a temporary previous version, and removal in a
temporary installation root.

Seal a separate snapshot with `cargo xtask publication seal`, then record each
gate with `cargo xtask publication run` against that snapshot. The runner checks
the source digest before and after the command. Render the collected results
with `cargo xtask release report`; use `--expect-digest` to require a specific
source digest.

Raw logs and private review material stay in local output directories. Stable
release approval is enforced separately by `cargo xtask release check`.
