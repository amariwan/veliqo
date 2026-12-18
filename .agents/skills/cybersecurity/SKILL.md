---
name: cybersecurity
description: Use when assessing trust boundaries, untrusted input, path handling, symlinks, permissions, secrets or privilege in Veliqo code and configuration.
---

# Cybersecurity

## Activate when

The request mentions a security review, threat model, vulnerability, untrusted
input, path traversal, symlink handling, permissions, sandboxing, secret
handling or a privilege boundary.

## Inputs

- The code or configuration under review and the assets it can reach.
- `docs/security/threat-model.md`, `SECURITY.md` and `INVARIANTS.md`.
- The trust boundary: what is attacker-controlled, what runs privileged.

## Workflow

1. State the assets, actors and trust boundaries before judging code. Name what
   an attacker controls.
2. Trace untrusted data from entry to sink: paths, file names, policy files,
   database rows, environment variables, archives and network content. Check
   canonicalization, symlink resolution, descriptor-relative access and TOCTOU.
3. Check permissions and least privilege: who can read or mutate state, what
   runs as root, which temporary files are predictable.
4. Check secrets: none in source, logs, errors, test fixtures or agent context.
   Redact values in findings.
5. Rank findings by exploitability and impact, with file and line references.
   Separate verified issues from hypotheses.
6. Add a regression test or a deterministic check for every fixed issue.

## Source map

- `crates/system/src/backend` - native backend and platform boundaries.
- `crates/apfs/src` - descriptor-relative filesystem operations.
- `crates/persistence/src` - SQL and stored data.
- `crates/policy/src` - versioned policy input.
- `docs/security/threat-model.md`, `SECURITY.md`, `xtask/src/publication.rs`.

## Verification

```sh
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
cargo deny check
```

Run the fuzz target that covers the touched parser when one exists. Report
checks that could not run.

## Acceptance criteria

- Every trust boundary touched is named and tested.
- Untrusted paths and values are validated at the boundary, not by convention.
- No secret or personal path appears in the change.
- Findings are reproducible and ranked, with fixes verified.

## Output

A ranked finding list (severity, location, impact, fix), or the implemented
hardening with tests and evidence. State residual risk.

## Failure and escalation

Escalate immediately for a live secret, an exploitable privilege boundary or a
possible data-loss path. Do not weaken a check to make a test pass and do not
publish a vulnerability outside `SECURITY.md` policy.

## References

- `INVARIANTS.md`
- `docs/security/threat-model.md`
- `SECURITY.md`
