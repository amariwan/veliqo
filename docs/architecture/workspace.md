# Veliqo Workspace Architecture

## Crates

- `crates/domain` — filesystem contracts, shared types and reports.
- `crates/policy` — versioned TOML policy loading and deterministic rule evaluation.
- `crates/core` — report assembly and portable read-only discovery and planning.
- `crates/engine` — APFS execution and capability gated portable deduplication.
- `crates/apfs` — macOS scanning, hashing, clone replacement, compression and filesystem integration.
- `crates/persistence` — incompressible-file cache and journal components.
- `crates/system` — filesystem validation, space probes and native backends.
- `crates/veliqo` — public SDK and platform selection.
- `crates/cli` — CLI parsing and report output.

## Safety contract

- Policy decisions cannot override filesystem safety checks.
- The APFS executor revalidates identities and metadata before replacement.
- APFS swaps use directory descriptors and checked identities.
- Portable mutation uses native compare and share where supported; unsupported operations are skipped.
- Uncertain states are treated as unsafe.
