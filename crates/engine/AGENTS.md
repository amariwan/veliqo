# crates/engine

Planning and execution orchestration. Decides what to attempt; the safety layer
decides what may happen.

- Read the root `AGENTS.md` and `INVARIANTS.md`. Load
  `.agents/skills/filesystem-safety` for execution changes and
  `.agents/skills/architecture` for planning interfaces.
- A plan is not authorization: every mutation still passes identity, metadata
  and capability checks (`INV-008`, `INV-012`).
- Keep planning deterministic and explainable. No hidden I/O in a pure decision.
- Bound work: no unbounded parallelism, memory or retry loops.
- Unsupported capabilities are skipped and reported, never silently downgraded.

```sh
cargo test -p veliqo-engine --locked
cargo clippy -p veliqo-engine --all-targets -- -D warnings
```
