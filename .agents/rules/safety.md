# Safety rules

`INVARIANTS.md` is authoritative. This file explains how to apply the
safety-critical ones.

## Data integrity (INV-001 to INV-008)

- Revalidate descriptor-based identity and metadata immediately before any
  mutation. A value read during the scan is not evidence for the operation.
- Treat a changed, unreadable or uncertain file as unsafe. Skip it and report it.
- Preserve contents, extended attributes, ACLs, flags and timestamps that the
  operation claims to preserve.
- Respect APFS shared blocks. Never overwrite a shared extent in place.
- Keep recovery data until the new state is verified, then delete only
  Veliqo-owned temporary files.
- Policy, cache and user rules choose *what* to attempt; they never authorize a
  mutation that the safety layer rejects.

## Fail closed (INV-012)

Unsupported capabilities, failed probes, ambiguous ownership and partial
metadata are refusals, not fallbacks. Report the reason.

## Concurrency (INV-009)

- Never force-push, hard-reset or clean concurrent work.
- Re-read a file's identity after any wait or I/O that could race.
- Isolate parallel agents by worktree or file ownership; detect overlapping
  edits before merging.

## Authorization (INV-010)

Committing, pushing, tagging and publishing require explicit authorization.
Recording evidence is not authorization.

## Incident behavior

If a safety check fails unexpectedly: stop, preserve state, report the exact
command and path, and do not retry destructively. Load
`.agents/skills/filesystem-safety` for the detailed checklist.
