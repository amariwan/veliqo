# Release engineering

Veliqo remains at version 0.0.1. The source and release artifacts are checked
locally with the Rust engineering task runner. Publishing requires explicit
authorization and the protected GitHub release environment.

## Publication order

Publish dependencies first and verify each package before its dependents:

1. `veliqo-domain`
2. `veliqo-policy`
3. `veliqo-core`
4. `veliqo-engine`
5. `veliqo-persistence`
6. `veliqo-apfs`
7. `veliqo-system`
8. `veliqo`
9. `veliqo-cli`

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
