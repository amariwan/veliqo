# Agent harness

The repository-local agent harness lives in `.agents`. It gives coding agents
one canonical source for rules, skills, workflows and evaluation instead of
duplicating instructions per tool.

## Layout

| Path | Purpose |
| --- | --- |
| `AGENTS.md` | Always-loaded operational summary (budgeted). |
| `INVARIANTS.md` | Numbered safety and engineering invariants (`INV-*`). |
| `.agents/registry.toml` | Index of skills, activation metadata, scope and priority. |
| `.agents/rules/` | Cross-cutting rules: core, safety, git/release, verification. |
| `.agents/workflows/` | Feature, review, debugging, release and multi-agent procedures. |
| `.agents/skills/` | Focused skills with references. |
| `.agents/schemas/` | JSON Schemas for skills, registry, eval tasks and handoffs. |
| `.agents/hooks/` | Project hook and its tests. |
| `.agents/evals/` | Routing tasks, held-out split, measured baseline, engineering suite and fixture. |
| `.agents/lessons.toml` | Versioned, evidence-backed registry of recurring failures. |

## Commands

```sh
just agents-check    # schema, registry, budgets, links, secrets, hooks
just agents-eval     # routing and context metrics
just agents-doctor   # installed runtimes and adapter wiring
just skills-list     # registered skills and token estimates
just agents-context "APFS clone replacement identity check"   # minimal task context
just handoff-check .agents/workflows/handoff.example.json
just handoff-conflicts a.json b.json   # overlapping file ownership
just verify-handoff handoff.json       # re-run claimed checks independently
just agent-eval-validate              # prove every seeded task fails
just agent-eval-run model="mimo-v2.6:latest"
just model-matrix                    # measure local model capabilities
just agent-loop-test                 # bounded execution supervisor
just architecture-check              # workspace dependency direction
just quality-check                   # architecture, harness and strict Clippy
just graph-sync                      # incremental code index update
just graph-query "where is X"         # Graphify navigation (falls back to rg)
just graph-metrics                   # measured tokens, latency and accuracy
```

## Code discovery

Graphify indexes the repository into `graphify-out/` (generated, gitignored)
and is the primary navigation layer. Ripgrep is the exact-match and fallback
layer. `.graphifyignore` keeps build artifacts, dependencies, caches and
secrets out of the index.

```sh
just graph          # full local AST index (no LLM)
just graph-sync     # incremental update when stale
just graph-check    # structure, exclusions and freshness
just graph-query "where is the journal transaction defined"
just graph-metrics  # tokens, latency and retrieval accuracy
just search PATTERN # ripgrep
just symbol NAME    # definition lookup
just references NAME
just read FILE      # RTK-compressed read
```

Queries fall back to ripgrep when the index is missing, stale or unknown.
Serena and fd are optional; their questions are covered by the commands above.
Git hooks are opt-in with `just graph-hooks`.

## Measure before believing

- [EVALUATION.md](EVALUATION.md) - routing, context and real agent results with
  documented negative results.
- [MODEL_MATRIX.md](MODEL_MATRIX.md) - measured local model capabilities.
- [FAILURE_TAXONOMY.md](FAILURE_TAXONOMY.md) - failure modes, detection and
  mitigation.

## Adding or changing a skill

1. Create `.agents/skills/<name>/SKILL.md` with `name` and a discriminative
   `description` in the frontmatter.
2. Add the entry to `.agents/registry.toml` with activation phrases, scope and
   priority.
3. Use the standard sections: Activate when, Inputs, Workflow, Source map,
   Verification, Acceptance criteria, Output, Failure and escalation,
   References.
4. Run `just agents-check` and `just agents-eval`.
5. Keep the body under the 1,500-token budget and move detail to `references/`.

## Principles

- One owner per rule; adapters point to the canonical file.
- Progressive disclosure: descriptions are always loaded, bodies and references
  only when the task matches.
- Deterministic enforcement where possible: schemas, the registry checker,
  Cargo and Clippy, tests and release gates.
- Evidence over assertion: every metric in [EVALUATION.md](EVALUATION.md) is
  reproducible from the recorded command.
