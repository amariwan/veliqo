---
name: formal-verification
description: Use when proving Veliqo invariants with Kani, TLA+, Loom or exhaustive state exploration, or when reviewing proofs, harnesses and model bounds.
---

# Formal verification

## Activate when

The task mentions a proof, Kani harness, TLA+ specification, Loom test,
exhaustive state exploration, or a safety invariant that needs stronger
evidence than example tests.

## Inputs

- The invariant to prove, stated precisely over named state.
- The existing harness or specification under `crates/*/src/proofs`,
  `verification/tla` or `#[cfg(kani)]` modules.
- The environment limits: Kani, TLC and Loom availability and runtime budget.

## Workflow

1. Write the invariant in one sentence with its scope and assumptions. An
   unstated assumption is a hole in the proof.
2. Model the smallest faithful state machine. Over-approximate inputs, not
   behavior. Keep the harness aligned with production code rather than copying
   it.
3. Add a cover property or witness so the proof is not vacuous.
4. Run the harness with bounded resources. Record the bound: a proof at depth N
   is not a proof for all N.
5. When the proof fails, reduce the counterexample and decide whether it is a
   real defect or a modeling error. Fix production code for real defects.
6. Keep the harness in the repository and wire it into `just formal`.

## Source map

- `verification/tla` - TLA+ specifications and configuration.
- `crates/*/src/proofs` and `#[cfg(kani)]` - Kani and Loom harnesses.
- `xtask/src/verification.rs` - formal runner and evidence writer.
- `docs/trust/verification.md`.

## Verification

```sh
cargo kani -p veliqo-domain
cargo kani -p veliqo-core
cargo kani -p veliqo-persistence --harness cache_records_round_trip
cargo xtask verify formal --output target/trust-evidence/tla.json
```

## Acceptance criteria

- The invariant is explicit and the assumptions are documented.
- The harness is non-vacuous and bounded, with the bound recorded.
- A failing proof yields a counterexample that is triaged, not ignored.
- Evidence is reproducible with the recorded commands.

## Output

Invariant, model, bounds, commands, results, counterexamples and remaining
unproven behavior.

## Failure and escalation

Block when the tool is unavailable or the state space exceeds the budget; report
the exact bound and what remains unproven. Never present a bounded check as an
unbounded proof.

## References

- `INVARIANTS.md`
- `docs/trust/verification.md`
- `verification/tla`
