# Feature workflow

Use for a feature, behavior change or nontrivial bug fix.

## 1. Frame

- Restate the requested behavior as observable acceptance criteria.
- Identify the owner layer and the narrowest files.
- Ask only if a genuine product or safety ambiguity blocks correctness.

## 2. Inspect

- Search with `rg`; read the owning module, its tests and its docs.
- Load at most the matching skill body and the references it names.
- Check `INVARIANTS.md` for constraints on the area.

## 3. Plan

- Choose the smallest sound design. Name rejected alternatives only if the
  choice is non-obvious.
- List the tests that will prove each criterion.
- For a significant interface or safety decision, write an ADR first.

## 4. Implement

- Complete behavior through the proper layer. No stub, no bypass of a safety
  check, no unrelated refactor.
- Keep the diff reviewable. Preserve concurrent work.

## 5. Verify

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features --locked
cargo build --workspace --locked
```

Run the narrower checks first while iterating. Add documentation checks when
user-visible behavior changed.

## 6. Hand off

Report using the output contract: status, changes, verification commands and
results, measured impact, limitations, blockers. Use
`handoff.example.json` when another agent continues the work.

## Exit criteria

- Every acceptance criterion is tested or evidenced.
- No placeholder remains.
- Known limitations are explicit.
