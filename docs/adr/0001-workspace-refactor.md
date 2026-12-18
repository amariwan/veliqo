# ADR 0001: Workspace Refactor

## Status

Accepted (implemented).

## Decision

Refactor the single crate into a Cargo workspace with explicit domain/policy/core/engine/apfs/persistence/system/cli crates.

## Rationale

- Make safety-critical APFS code isolated.
- Separate deterministic policy decisions from execution.
- Keep CLI compatibility while enabling structured reporting and future automation.
- Allow incremental evolution without duplicating models.

## Notes

- Existing APFS safety-critical code was migrated with minimal semantic changes.
- Policy/config is advisory; filesystem safety invariants remain authoritative.
- No background automation/daemon is activated.
