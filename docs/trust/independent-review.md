# Independent review

Record the current revision and source digest:

```sh
git rev-parse HEAD
cargo xtask publication digest
cargo xtask release repro --output target/trust-evidence/repro.json
cargo xtask verify sbom --output target/trust-evidence/veliqo.cdx.json
```

The security reviewer and reproduction reviewer must be distinct and independent.
Their protected release record must bind the revision and source digest to
HTTPS report URLs and SHA-256 report hashes. Security must approve with zero
open critical findings; the independent reproduction must match both clean
build hashes. See `xtask/src/release.rs` for the enforced schema. The record
is supplied through `VELIQO_STABLE_REVIEW` in the protected environment.
