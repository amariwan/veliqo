# Multi-agent coordination

Use when independent specialist agents work in parallel. Do not create an
agent hierarchy for a task one agent can finish.

## Roles

| Role | Owns | Must not |
| --- | --- | --- |
| Lead | scope, integration, final verification | delegate a trivial change |
| Implementer | production code and tests in assigned files | touch another owner's files |
| Reviewer | read-only findings and verdict | edit the tree |
| Researcher | sources, options, evidence quality | change code |
| Release engineer | version, artifacts, evidence | publish without authorization |

## Ownership

- Assign explicit file or module ownership before spawning.
- One writer per file. Reviewers and researchers are read-only.
- Independent work uses isolated worktrees or snapshots. The lead integrates.
- Parallelize only when tasks have no shared mutable state and no ordering
  dependency.

## Handoff contract

Every handoff validates against `.agents/schemas/handoff.schema.json`; see
`handoff.example.json`. It contains:

- `task_id`, `owner`, `status` (`completed`, `partial`, `blocked`);
- `base_revision` so evidence is bound to the tree it describes;
- `changes` with path and kind;
- `verification` commands with pass, fail or skipped;
- metrics, remaining risks, blockers and the next owner.

## Conflict detection

Before integrating:

1. Compare changed paths between branches. Overlap is a conflict even when the
   merge is textually clean.
2. Re-run the affected tests on the combined tree.
3. If two agents changed the same behavior, stop and reconcile with the lead.
   Never overwrite one version silently.

## Completion

The lead re-runs the workspace gate on the integrated tree and reports which
evidence was produced by which agent. A reviewer's verdict does not replace the
lead's verification.
