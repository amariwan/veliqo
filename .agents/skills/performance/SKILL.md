---
name: performance
description: Use when Veliqo is slow or memory-heavy, when optimizing scans, hashing, planning or execution, or when a performance regression must be explained and fixed.
---

# Performance

## Activate when

The request reports slowness, high memory use or a performance regression, or
asks to optimize a hot path in scanning, hashing, planning, deduplication,
compression or persistence.

## Inputs

- The workload and its shape: file count, sizes, filesystem, hardware.
- A reproducible command or benchmark that shows the problem.
- The suspected hot path, confirmed by measurement rather than intuition.

## Workflow

1. Reproduce with a fixed workload and record wall time, CPU and peak memory.
2. Profile before changing code. Name the hot function and its cost.
3. State the hypothesis and the expected effect. Change one thing at a time.
4. Preserve correctness and safety invariants. A faster path that skips
   identity checks or bounds is rejected.
5. Re-measure with the same workload and report variance. Keep the change only
   when the improvement exceeds noise.
6. Add a benchmark or regression guard when the path is stable enough.

## Source map

- `crates/core/benches`, `crates/engine/benches` - Criterion benchmarks.
- `xtask/src/benchmark.rs`, `xtask/src/benchmark.rs` - volume benchmarks.
- `crates/apfs/src` - scanning, hashing, clone and compression work.
- `crates/core/src` - planning and report assembly.
- `docs/benchmarks` - captured evidence (publication classified).

## Verification

```sh
cargo bench -p veliqo-core --locked
cargo bench -p veliqo-engine --locked
cargo test --workspace --all-features --locked
```

Use `docs/benchmarks` captures or a scratch APFS volume for end-to-end numbers.
Report the exact hardware and workload.

## Acceptance criteria

- A before/after measurement on the same workload, with variance.
- No correctness or safety regression; full tests pass.
- The bottleneck is identified by evidence, not assumed.
- Memory and CPU effects are both reported.

## Output

Hypothesis, change, before/after table, variance, test results and residual
risk. If no improvement is proven, say so and revert.

## Failure and escalation

Block when the workload cannot be reproduced or the measurement is dominated by
noise. Do not claim an optimization without evidence and do not trade data
integrity for speed.

## References

- `INVARIANTS.md`
- `docs/benchmarks`
- `.agents/skills/benchmarking/SKILL.md`
