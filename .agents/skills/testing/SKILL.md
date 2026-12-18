---
name: testing
description: Use when adding or repairing Veliqo tests, planning regression coverage, or collecting verification evidence across unit, integration, property and fuzz tests.
---

# Testing

## Activate when

The request adds a test, fixes a failing test, asks for coverage or a test plan,
or needs verification evidence for a change.

## Inputs

- The behavior under test and the code that owns it.
- Existing tests in the crate (`tests`, `#[cfg(test)]` modules, `test_support`).
- The acceptance criteria of the task.

## Workflow

1. State the behavior and the failure it prevents. A test without a claimed
   failure is noise.
2. Choose the smallest level that proves it: unit for pure logic, integration
   for crate boundaries, property tests for invariants, fuzz for parsers,
   simulation for crash paths.
3. Write the test first when fixing a bug, and confirm it fails for the right
   reason before the fix.
4. Use synthetic temporary data. Never point tests at real user files or home
   directories.
5. Make failures diagnostic: assert on structured values, not only `is_ok()`.
6. Run the focused test, then the crate suite, then the workspace gate when the
   change crosses crates.

## Source map

- `crates/*/tests` - integration tests.
- `crates/*/src/**/*.rs` - unit tests beside their modules.
- `crates/core/test_support` - shared fixtures.
- `fuzz` - fuzz targets and curated corpus.
- `verification` - formal and model-based checks.

## Verification

```sh
cargo test -p <crate> --locked
cargo test --workspace --all-features --locked
cargo nextest run --workspace --all-features   # when nextest is configured
cargo xtask verify coverage --output target/trust-evidence/coverage.json                # when coverage is required
```

## Acceptance criteria

- The test fails before the fix and passes after it.
- The failure message identifies the broken behavior.
- No test depends on network access, real user data or execution order.
- Flaky, slow or platform-bound tests are marked and explained.

## Output

Tests added or changed, the exact commands run, their results, and coverage or
platform gaps that remain.

## Failure and escalation

Block when a behavior cannot be tested deterministically without changing
production design; propose the seam instead of weakening the assertion. Report
failing pre-existing tests separately from regressions you introduced.

## References

- `INVARIANTS.md`
- `docs/trust/verification.md`
- `docs/trust/platform-validation.md`
