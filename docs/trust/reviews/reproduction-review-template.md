# Independent reproduction review

## Candidate binding

| Field | Value |
| --- | --- |
| Project | Veliqo |
| Version | |
| Git revision (full SHA) | |
| Source digest (`source_sha256`) | |
| Toolchain | |
| Review date | |

## Environment

Record the operating system, filesystem, CPU architecture, Rust toolchain and
dependency cache state. Use a clean checkout at the bound revision.

## Commands

Run the commands in [independent review](../independent-review.md) and record
each exit status. At minimum:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo build --workspace --release --all-features --locked
cargo xtask release repro --output target/trust-evidence/repro.json --output target/repro.json
xtask/src/verification.rs --output target/veliqo.cdx.json
```

## Results

| Check | Result | Evidence |
| --- | --- | --- |
| Two clean CLI builds match | | normalized SHA256 |
| Source unchanged during builds | | |
| SBOM is byte-identical when regenerated | | |
| Test suite passes | | |

## Conclusion

- Conclusion: `matched` only when both normalized CLI hashes are equal.
- Expected SHA256:
- Observed SHA256:

```text
Reviewer:
Independent of the Veliqo maintainers: yes/no
Report URL:
Report SHA256:
```
