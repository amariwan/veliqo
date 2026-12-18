# Veliqo invariants

Canonical, numbered constraints. Every rule, skill and review cites these IDs
instead of restating them. Changing an invariant requires an explicit decision
and review; an agent never weakens one to make a task pass.

| ID | Invariant | Enforced by |
| --- | --- | --- |
| INV-001 | Data integrity outranks every other goal. | safety review, APFS tests |
| INV-002 | Descriptor-based file identity is revalidated immediately before mutation. | `crates/apfs`, `crates/engine` tests |
| INV-003 | File contents and the relevant metadata survive every supported operation. | regression and round-trip tests |
| INV-004 | Changed, unreadable or uncertain files are treated as unsafe. | fail-closed paths and tests |
| INV-005 | Recovery data is retained until the new state is verified. | journal simulation |
| INV-006 | APFS shared blocks (`SHARED_OUTSIDE`) are respected; shared extents are never overwritten in place. | APFS volume tests |
| INV-007 | Temporary files are removed only when Veliqo ownership is verified. | ownership checks and tests |
| INV-008 | Policy, cache and user rules choose what to attempt; they never authorize mutation. | engine safety gate |
| INV-009 | Concurrent and unrelated work is preserved. | git and multi-agent rules |
| INV-010 | No commit, push, tag or publication without explicit authorization. | release workflow |
| INV-011 | Every claim is backed by reproducible evidence bound to a revision. | `RELEASE_EVIDENCE.json`, reports |
| INV-012 | Unsupported or unvalidated operations fail closed. | capability probes and tests |
| INV-013 | Context is loaded progressively; each canonical rule has one owner. | `.agents/registry.toml`, `just agents-check` |
| INV-014 | Deterministic tools are preferred over model calls for enforcement. | harness scripts |
| INV-015 | Secrets, personal paths and private datasets stay out of published artifacts. | `xtask/src/publication.rs`, `just agents-check` |

## Ownership

- Safety invariants (INV-001 to INV-008, INV-012): filesystem and persistence
  owners; reviewed by the safety agent.
- Process invariants (INV-009 to INV-011, INV-015): lead and release owner.
- Harness invariants (INV-013, INV-014): harness maintainer.

## Applying them

- A task that cannot satisfy an invariant is **blocked**, not approximated.
- A test that requires relaxing an invariant is wrong; change the test.
- A review finding that cites an invariant is a blocker unless it is shown to
  be a false positive.

See `AGENTS.md` for the always-loaded summary and `.agents/rules/` for the
detailed rules.
