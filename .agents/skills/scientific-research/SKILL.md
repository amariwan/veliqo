---
name: scientific-research
description: Use when a Veliqo question needs literature or standards research, evidence appraisal, experiment design, or a reproducible citation-backed conclusion.
---

# Scientific research

## Activate when

The task asks for research, a comparison of approaches, an evidence-backed
decision, a paper or standard, or a claim that needs appraisal rather than
implementation.

## Inputs

- The question and the decision it informs.
- Available sources: official documentation, specifications, papers, the
  repository's own measurements.
- Access constraints: offline or online, primary or secondary sources.

## Workflow

1. Turn the request into an answerable question with scope and exclusions.
2. Prefer primary sources: specifications, official documentation, peer-reviewed
   papers, upstream source. Record title, version, URL and access date.
3. Appraise each source: authority, recency, method, conflicts of interest and
   whether it actually supports the claim.
4. Separate observation, inference and recommendation. Note disagreements.
5. When designing an experiment, fix the question, variables, controls,
   measurement and stopping rule before running it.
6. Conclude with confidence levels and the evidence behind them. If evidence is
   insufficient, say so.

## Source map

- `docs/research` - unpublished research material (publication classified).
- `docs/architecture`, `docs/trust` - established internal positions.
- `docs/benchmarks` - captured measurements.
- `TRUST.md` - verification claims and their evidence.

## Verification

- Every factual claim has a citation or a reproducible measurement.
- Numbers are checked against the source, including units and conditions.
- A second source confirms any claim that drives a decision, when available.
- Repository-specific claims are checked against code, not assumed.

## Acceptance criteria

- The question is answered or explicitly left open with reasons.
- Sources are primary where possible and cited with versions.
- Uncertainty and conflicting evidence are stated.
- Recommendations are traceable to evidence.

## Output

A short brief: question, findings with citations, evidence quality, open
questions and a recommendation if warranted.

## Failure and escalation

Report when sources are unavailable, inaccessible or contradictory. Never fill
a gap with plausible-sounding uncited claims, and never present a paper's
abstract as if you verified its method.

## References

- `TRUST.md`
- `docs/trust/verification.md`
- `docs/research`
