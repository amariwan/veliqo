# Release engineering

Veliqo remains at version 0.0.1. The source and release artifacts are checked
locally with the Rust engineering task runner. Publishing requires explicit
authorization and the protected GitHub release environment.

## Publication order

The public Rust SDK and its CLI are the nine publishable packages below. `xtask`
is private (`publish = false`); `fuzz` and `reference/pre-sdk` are excluded from
the workspace. Package sizes and file counts below are from `cargo package
--workspace --no-verify --allow-dirty --locked` at the release candidate and
are estimates that change when package contents change. Every archive includes
its manifest, README, license, Rust sources and selected docs/tests/examples;
inspect the exact files with `cargo package -p NAME --list` before publication.

1. `veliqo-domain`
2. `veliqo-policy`
3. `veliqo-core`
4. `veliqo-engine`
5. `veliqo-persistence`
6. `veliqo-apfs`
7. `veliqo-system`
8. `veliqo`
9. `veliqo-cli`

| Order | Crate | Version | Direct Veliqo dependencies | Archive | Files |
| ---: | --- | --- | --- | ---: | ---: |
| 1 | `veliqo-domain` | `0.0.1` | — | 61.8 KiB | 38 |
| 2 | `veliqo-policy` | `0.0.1` | `veliqo-domain` | 23.4 KiB | 22 |
| 3 | `veliqo-core` | `0.0.1` | `veliqo-domain`, `veliqo-policy` | 49.4 KiB | 23 |
| 4 | `veliqo-engine` | `0.0.1` | `veliqo-domain`, `veliqo-core`, `veliqo-policy` | 16.7 KiB | 14 |
| 5 | `veliqo-persistence` | `0.0.1` | `veliqo-domain` | 152.5 KiB | 225 |
| 6 | `veliqo-apfs` | `0.0.1` | `veliqo-domain`, `veliqo-persistence`, `veliqo-policy` | 90.7 KiB | 28 |
| 7 | `veliqo-system` | `0.0.1` | `veliqo-domain`, `veliqo-persistence`, plus macOS `veliqo-apfs`, `veliqo-core`, `veliqo-policy` | 61.4 KiB | 45 |
| 8 | `veliqo` | `0.0.1` | `veliqo-domain`, `veliqo-core`, `veliqo-engine`, `veliqo-persistence`, `veliqo-policy`, `veliqo-system`, plus macOS `veliqo-apfs` | 113.5 KiB | 50 |
| 9 | `veliqo-cli` | `0.0.1` | `veliqo` | 31.3 KiB | 18 |

All nine names returned HTTP 404 from the crates.io crate API during this
qualification, so they appeared unclaimed at that time; registry ownership can
change before publication. Publish and verify one package at a time in this
topological order. Cargo strips workspace path overrides from packaged
manifests, leaving versioned registry dependencies.

After the required CI and native APFS checks pass, authenticate with a crates.io
API token that has publish rights. Prefer `cargo login` with the token entered
at the prompt, or provide `CARGO_REGISTRY_TOKEN` through the secret store of
the publication environment. Never put the token in source, shell history or
release logs. For each row, run:

```sh
cargo package -p CRATE --locked
cargo publish -p CRATE --dry-run --locked
cargo publish -p CRATE --locked
```

Replace `CRATE` with the table entry, then wait for the registry index to expose
that exact version before dry-running its dependents. `--dry-run` verifies the
upload without publishing. `cargo publish` is the irreversible step and is
reserved for the separately authorized publication operation.

If publication stops partway through, record exactly which immutable versions
are present with `cargo search` or the crates.io API. Do not retry an already
published version and do not assume a timed-out upload failed. If the uploaded
crate is correct, continue at the first unpublished dependent after the
registry index sees it. If an uploaded crate is defective, leave it
un-overwritten, release a corrected version (for `0.0.x`, update each affected
dependent's exact compatible version and publish those dependents at new
versions), then continue in dependency order. A dependent that was already
published against the defective version also needs a new version. Record the
published set and recovery versions before resuming.

Check this order with `cargo xtask release order-check`.

## Prepare and verify

```sh
cargo xtask publication check
cargo xtask publication check-index
cargo xtask release plan
cargo xtask release source-create target/veliqo-source.tar.gz
cargo xtask release source-archive target/veliqo-source.tar.gz
cargo xtask release repro --output target/trust-evidence/repro.json
cargo xtask evidence check
```

The source archive is built from approved Git index blobs. Candidate snapshots
capture the allowlisted working source and record the Git revision separately.
The existing sealed snapshot is preserved. Create a new snapshot at a new path
only when needed:

```sh
cargo xtask publication build .publication/rc-next
cargo xtask publication seal .publication/rc-next
cargo xtask publication verify .publication/rc-next
cargo xtask publication check-source .publication/rc-next
```

The candidate marker binds the source digest and the complete manifest.
Verification runs record the manifest digest, command, environment, exit code
and log hash. The fixed release epoch in release/evidence.json is used for
clean reproducibility builds and remains available without a Git directory.
Generated readiness documents are checked after the evidence report is rendered.

## Stable release gate

`cargo xtask release check --tag v0.0.1` requires a clean checkout, matching
source and revision, a protected `VELIQO_STABLE_REVIEW` value, distinct
independent security and reproduction reviews, and matching reproduction
evidence. The workflow verifies archives and installer artifacts before
release. Native platform checks and independent reviews remain required.
See [independent review](trust/independent-review.md).

The release workflow owns the distribution configuration and adds verification
and provenance steps around cargo-dist. Changes to targets or installers must
also be reflected in the workflow. No local command publishes a release.
