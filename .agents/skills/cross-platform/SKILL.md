---
name: cross-platform
description: Use when Veliqo code targets macOS, Linux or Windows, adds cfg-gated backends, or a change must compile and behave correctly off the primary APFS host.
---

# Cross-platform

## Activate when

The task adds `cfg(target_os)` code, changes a native backend, touches platform
capability detection, or claims support for Linux, Windows or another target.

## Inputs

- The targets involved and the capability each one provides.
- `docs/native-filesystems.md`, `docs/trust/platform-validation.md` and
  `crates/system/src/backend`.
- The host actually available for testing.

## Workflow

1. Separate portable logic from platform-specific operations. Keep platform
   code behind a small trait or module boundary.
2. Define capability detection explicitly. A missing capability must skip or
   refuse the operation, never silently fall back to an unsafe one.
3. Compile every target you claim, even when you can only run one:
   `cargo check --target <triple>`. Distinguish compile evidence from native
   validation.
4. Test the portable path on the host. Native tests require the real filesystem
   and are reported separately.
5. Handle path, permission, case-sensitivity and descriptor differences
   explicitly. Do not assume POSIX on Windows.
6. Update the platform support matrix with what was verified and where.

## Source map

- `crates/system/src/backend` - platform selection and native backends.
- `crates/apfs` - macOS-specific implementation.
- `crates/veliqo/src/runtime` - runtime capability selection.
- `docs/native-filesystems.md`, `docs/trust/platform-validation.md`.

## Verification

```sh
cargo check --workspace --all-features --locked
cargo check --workspace --all-features --target aarch64-apple-darwin
cargo check --workspace --all-features --target x86_64-unknown-linux-gnu
cargo check --workspace --all-features --target x86_64-pc-windows-msvc
cargo test --workspace --all-features --locked
```

Only claim a target you actually compiled. Report run-time validation as
performed on this host or not performed.

## Acceptance criteria

- Portable code has no platform assumptions hidden in it.
- Unsupported operations fail closed and are visible in reports.
- Every claimed target compiles, and the evidence type is stated.
- Documentation distinguishes compile-time from native validation.

## Output

Targets checked, commands and results, native tests run, and an explicit list of
unvalidated platforms.

## Failure and escalation

Block when a target toolchain is unavailable; report it as not verified rather
than assumed. Escalate before changing a safety behavior for one platform.

## References

- `INVARIANTS.md`
- `docs/native-filesystems.md`
- `docs/trust/platform-validation.md`
