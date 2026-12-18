# Review workflow

Use for a code review, merge decision or independent verification.

## Rules

- Reviewers are read-only. They report, they do not edit.
- Review the diff and its surrounding context, not only the changed lines.
- Severity: **blocker**, **high**, **medium**, **low**, **nit**.
- Every finding cites file and line, explains impact and proposes a fix.
- Distinguish verified behavior from suspicion. Mark unverified items.

## Axes

1. **Correctness** - does it do what the task says, including error paths?
2. **Safety** - identity, metadata, recovery, shared blocks, concurrency.
3. **Security** - trust boundaries, paths, symlinks, secrets, permissions.
4. **Tests** - do they fail without the fix and cover the risky branches?
5. **Simplicity** - duplication, dead code, speculative abstraction.
6. **Compatibility** - API, MSRV, platforms, documentation.
7. **Evidence** - are the claimed commands and results real and current?

## Procedure

1. Read the task and acceptance criteria.
2. Read the diff fully, then the touched modules.
3. Run the focused checks yourself when cheap; otherwise mark unverified.
4. Rank findings. State clearly whether the change is safe to merge.
5. Produce a handoff with `status`, findings and residual risk.

## Verdict

- **Approve** - no blockers and evidence is sufficient.
- **Approve with comments** - only low or nit findings.
- **Request changes** - any blocker or high finding, or missing evidence.

Do not approve on the author's assertion alone when a check is cheap to run.
