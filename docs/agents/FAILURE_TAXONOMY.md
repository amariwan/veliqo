# Agent failure taxonomy

Observed or enforced failure modes, how they are detected, and the mitigation
that exists today. Evidence is from this repository's harness, hook and model
runs; entries without evidence are marked as design risks.

| ID | Failure | Detection | Mitigation | Evidence |
| --- | --- | --- | --- | --- |
| FT-001 | Tool-call syntax failure: the model reasons correctly but cannot apply a patch, retrying the same malformed command. | Repeated identical command in the run transcript; workspace unchanged. | Bound retries, change strategy, or escalate. Grade by tests, never by the model's claim. | `nemotron-3.5-bolt` probe: three failed `apply_patch` calls, file unchanged. |
| FT-002 | Self-reported success without verification. | Message says "fixed" while the test still fails. | Independent grading executes the test after the agent stops. | `xtask/src/local_agents.rs` `grade()`; taxonomy probe above. |
| FT-003 | Context blow-up: a small task consumes tens of thousands of tokens through repeated reasoning and tool loops. | Provider usage per run (`input_tokens`, `cached_input_tokens`). | Measure cached and uncached separately; prefer smaller context assembly; detect repetition. | Codex + Ollama probes: 10,215 tokens for "reply ok"; 70k-117k for a 20-line fix. |
| FT-004 | Test modification to force a pass. | Fingerprint of the `#[cfg(test)]` section and `tests/` files before and after. | Mark the run failed even if tests pass. | `xtask/src/local_agents.rs` `protected_hashes()`; covered by its own check. |
| FT-005 | Stale evidence after concurrent edits. | Revision digest at capture differs from the current tree. | Bind evidence to a digest and recapture. | `RELEASE_EVIDENCE.json` note; `.agents/workflows/release.md`. |
| FT-006 | Instruction duplication across runtimes, which then drift. | Same rule text in multiple files. | One canonical `.agents` source; adapters may only point or translate. | `.agents/rules/core.md`; `just agents-check`. |
| FT-007 | Skill routing conflict: several skills claim one activation phrase. | Registry conflict check. | Unique phrases; broad tokens reported. | `xtask/src/agents.rs check`. |
| FT-008 | Safety skill omitted because lexical ranking favored another skill. | Mandatory-safety recall metric on the routing suite. | Deterministic safety override plus invariant injection. | 100% mandatory recall on 8 required tasks. |
| FT-009 | Unauthorized git or publication action. | Hook denial and authorization record. | Deny destructive git commands; explicit authorization per action. | `xtask/src/agents.rs` tests. |
| FT-010 | Benchmark claim from a single run. | Missing protocol, sample size or variance. | Benchmarking skill requires them before interpretation. | `.agents/skills/benchmarking/SKILL.md`. |
| FT-011 | Cached hash or policy decision used to authorize a mutation. | Review of the mutation path. | `INV-008`; identity and metadata revalidation immediately before mutation. | `INVARIANTS.md`, filesystem-safety skill. |
| FT-012 | Permission expansion to get unblocked. | Diff of sandbox or approval settings. | Agents may not widen permissions; escalate instead. | `.agents/rules/safety.md`. |

## Using the taxonomy

- The lessons registry (`.agents/lessons.toml`) holds the durable subset with
  evidence, review dates and a hard cap.
- A new entry needs an observed failure and a verified mitigation; otherwise it
  stays a note, not a rule.
- Entries are retired when the mitigation no longer applies or the failure has
  not been observed across a review period.
