# Reproducibility

```sh
cargo xtask release repro --output target/trust-evidence/repro.json
cargo xtask verify sbom --output target/trust-evidence/veliqo.cdx.json
cargo xtask benchmark trust --output target/trust-evidence/benchmark.json
cargo xtask benchmark apfs-volume --output target/trust-evidence/apfs-volume.json
```

Reproduction compares two clean unsigned CLI builds on the same host and
toolchain. The result is valid only when the source digest remains unchanged.
Independent reproduction on another host remains a stable release requirement.
Benchmarks use temporary synthetic data; physical sharing and free space are
reported separately. APFS volume measurements require macOS.
