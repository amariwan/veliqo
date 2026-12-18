# Core rules

Priority order: **data integrity > correctness > security > maintainability >
performance**. A lower priority never overrides a higher one.

## Scope and ownership

- Work inside the requested scope. Do not refactor unrelated code, rename
  unrelated items, or overwrite concurrent changes.
- One behavior has one owner in the workspace. Reuse the existing module before
  adding a new one.
- Canonical instructions live in this directory and in `INVARIANTS.md`. Agent
  runtime files are adapters and must point here rather than restate the rules.
- Treat unfamiliar files and uncommitted changes as someone else's work.
  Investigate before editing or deleting.

## Context discipline

- Load the smallest context that answers the question: the relevant module, its
  tests, its docs. No repository-wide scans when a targeted search works.
- Skill metadata is always visible; a skill body and its references are loaded
  only when the task matches.
- Do not paste whole files or long tool output into a report. Extract the
  relevant lines.

## Engineering

- Reject speculative abstraction, duplicate implementations, dead code and
  unjustified dependencies.
- Prefer simple, typed, deterministic solutions. Bound every resource.
- Fail closed on uncertainty.
- Complete the behavior. No placeholder, stub or documentation-only substitute
  for requested functionality.

## Definition of done

The change is correct, safe, maintainable, tested and documented. The output
contract in `AGENTS.md` is satisfied and every claim has evidence. See
`.agents/workflows/feature.md`.
