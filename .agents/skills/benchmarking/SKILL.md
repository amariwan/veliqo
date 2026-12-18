---
name: benchmarking
description: Use when designing, running or reviewing Veliqo benchmarks, choosing sample sizes, judging variance, or recording reproducible performance evidence.
---

# Benchmarking

## Activate when

The task needs a benchmark, a measurement protocol, a statistical comparison, a
flamegraph or an evidence record for a performance claim.

## Inputs

- The question the benchmark must answer.
- The workload, hardware, filesystem and build profile.
- Existing harnesses in `crates/*/benches` or `scripts/bench_*`.

## Workflow

1. Write the question and the decision it informs. Benchmarking without a
   decision wastes time.
2. Fix the workload: same inputs, same filesystem state, same build profile,
   same machine. Record all of them.
3. Choose warmup, sample count and statistic before looking at results. Prefer
   Criterion's defaults unless the variance demands more samples.
4. Run a baseline and the candidate alternately to reduce drift. Report median,
   spread and the comparison test, not a single best run.
5. Treat differences inside variance as no change. State the smallest
   detectable effect.
6. Store raw captures outside the public tree; summarize reproducible commands
   and results in the task output.

## Source map

- `crates/core/benches`, `crates/engine/benches` - Criterion suites.
- `xtask/src/benchmark.rs`, `xtask/src/benchmark.rs`.
- `xtask/src/benchmark.rs`, `xtask/src/benchmark.rs` - evidence helpers.
- `docs/benchmarks` - captured measurements, publication classified.

## Verification

```sh
cargo bench -p veliqo-core --locked -- --save-baseline before
cargo bench -p veliqo-core --locked -- --baseline before
cargo test --workspace --all-features --locked
```

Report the machine, OS, filesystem and Rust version with every number.

## Acceptance criteria

- The workload and environment are reproducible from the report.
- Sample size and statistic are stated before interpretation.
- Variance is reported and conclusions respect it.
- No safety or correctness check is disabled for measurement.

## Output

Question, protocol, environment, table of results with spread, interpretation
and the raw evidence location.

## Failure and escalation

Block when the environment cannot be held stable or the effect is below the
noise floor; report that instead of a favorable number. Never fabricate or
cherry-pick measurements.

## References

- `INVARIANTS.md`
- `docs/benchmarks`
- `.agents/skills/performance/SKILL.md`
