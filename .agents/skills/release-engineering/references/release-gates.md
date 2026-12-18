# Release gates

Evidence is only valid for the revision it was captured at. Recapture after any
change.

## Gate order

| Gate | Command | Blocks when |
| --- | --- | --- |
| Version consistency | `cargo xtask release check --tag v0.0.1` | mismatch or stale evidence |
| Evidence freshness | `cargo xtask evidence check` | digest does not match |
| Workspace tests | `cargo test --workspace --all-features --locked` | any failure |
| Lints | `cargo clippy --workspace --all-targets --all-features -- -D warnings` | any warning |
| Docs | `just docs-check` | link, example or Rustdoc failure |
| Dependencies | `cargo deny check` | policy violation |
| Distribution | `cargo dist build` | build or artifact error |
| Artifacts | `cargo xtask release artifacts target/distrib --checksums` | missing or unexpected file |
| Source archive | `cargo xtask release source-archive target/veliqo-source.tar.gz` | policy mismatch |
| Reproduction | `cargo xtask release repro --output target/trust-evidence/repro.json` | digest mismatch |

## Authorization record

Before tagging or publishing, record explicitly: repository, version, commit,
tag, push and publication - each authorized or not. Absence of a "no" is not a
"yes".

## Stop conditions

- Failed gate, stale evidence, non-reproducible artifact.
- Unclassified file in the source archive.
- Workspace changed during capture without recapture.
- Any request to skip a gate for schedule reasons.
