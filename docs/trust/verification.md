# Verification

Run the standard workspace checks:

```sh
cargo xtask verify
cargo xtask security check
cargo xtask deps check
cargo xtask deps unused
cargo xtask verify formal --output target/trust-evidence/tla.json
```

Capture an isolated native APFS run on macOS:

```sh
cargo xtask evidence capture --name apfs --scope "Native APFS tests" --require-apfs -- cargo test -p veliqo-apfs --all-targets --locked
```

Evidence records the command, source digest, revision and result. Native
filesystem tests require their actual platform and filesystem. Cross compilation
does not establish native runtime behavior.
