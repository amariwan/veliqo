---
name: code-discovery
description: Use when navigating the Veliqo repository: locating code, symbols or references, answering architecture questions, keeping the Graphify index in sync, or shrinking context and terminal output.
---

# Code discovery

Make the repository cheap to understand. Pick the narrowest tool that answers
the question, read only what it returns, and never scan the whole tree.

## Tool selection

| Question | Tool |
| --- | --- |
| Architecture, dependencies, cross-module flow | `just graph-query "..."` (Graphify) |
| Exact text, regex, file names | `just search PATTERN` (ripgrep) |
| Symbol definition / callers | `just symbol NAME` / `just references NAME` |
| One file or line range | `just read FILE` (RTK-filtered) |
| Verbose test or build output | `just agent-test`, `just agent-errors COMMAND` |

Graphify is the primary discovery layer; ripgrep is the exact-match and fallback
layer. Serena (semantic symbols) and fd are optional: when absent, `symbol`,
`references` and `search` cover the same questions.

## Index lifecycle

- Build: `just graph`. Update: `just graph-sync` (incremental, only when stale).
- Validate: `just graph-check` (structure, exclusions, freshness).
- Measure: `just graph-metrics` writes `target/agent-discovery/metrics.json`.
- Git hooks are opt-in: `just graph-hooks`.
- The index is generated: `graphify-out/` is gitignored and never published.

Staleness comes from the index manifest's recorded mtimes plus untracked source
files. A query on a missing, stale or unknown index automatically falls back to
ripgrep and says so on stderr. Do not force the graph when the fallback is enough.

## Scope and privacy

`.graphifyignore` excludes `target/`, `graphify-out/`, dependencies, caches,
publication snapshots, agent state and secrets. Never index private material.
`just agents-check` rejects a graph that contains excluded or sensitive paths.

## Context discipline

- Ask one specific question per query; raise `--budget` only when the answer is
  truncated.
- Prefer `--lines A:B` reads over whole files.
- Do not repeat a search whose result is already in context.
- Keep errors and diagnostics intact when compressing output; drop only noise.
