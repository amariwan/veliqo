# Git and release rules

## Git

- Preserve unrelated and concurrent work. Stage specific paths, never `git add -A`
  when other agents may be active.
- No commit, push, tag, force-push or history rewrite without explicit
  authorization (INV-010).
- Never discard uncommitted changes to resolve a conflict. Merge or report.
- Keep the repository's existing history and branch conventions.

## Release

- Version consistency comes before building: workspace, docs and dist config
  must agree.
- Evidence is bound to a revision digest. Concurrent edits invalidate it;
  recapture rather than reusing stale results.
- No gate is skipped for schedule. A failed gate stops the release.
- Publication is a separate authorization from tagging.
- The 0.0.1 release candidate is isolated: do not modify its captured artifacts
  or evidence while doing unrelated work.

## Files and publication

- Private runtime state stays out of the published tree: `target`,
  `.publication`, local agent config, caches, databases.
- `xtask/src/publication.rs` is the allowlist authority. Unclassified files
  are reviewed, not assumed public.
- Do not expose credentials, private prompts, personal paths or private
  evaluation datasets.

Use `.agents/skills/release-engineering` or
`.agents/skills/publication-safety` for the full procedure.
