# crates/persistence

SQLite cache and journal. Owns schema, migrations, transactions, durability and
crash recovery.

- Read the root `AGENTS.md`, `INVARIANTS.md` and load
  `.agents/skills/persistence` before changing SQL or the access layer.
- Schema changes are forward migrations with a reopen test on an existing
  database.
- Related writes share one transaction; interruption must leave a consistent
  state on reopen.
- Bound resources: timeouts, limits, statement cache and file growth.
- Parameterize SQL. Treat stored values as untrusted input.
- `just crash-simulation` is required for journal changes.

```sh
cargo test -p veliqo-persistence --locked
cargo clippy -p veliqo-persistence --all-targets -- -D warnings
```
