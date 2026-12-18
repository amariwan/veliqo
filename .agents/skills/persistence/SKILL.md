---
name: persistence
description: Use when changing Veliqo SQLite schemas, migrations, cache records, journal transactions, durability or crash-consistency behavior in crates/persistence.
---

# Persistence

## Activate when

A change touches `crates/persistence`, `crates/persistence/sql`, rusqlite
configuration, schema migrations, transactions, WAL settings, cache records or
journal recovery.

## Inputs

- The requested behavior and the affected tables, statements or recovery path.
- `crates/persistence/docs` and `docs/architecture/sql-persistence.md`.
- Current schema files under `crates/persistence/sql/runtime` and `sql/index`.

## Workflow

1. Read the schema, the Rust access layer and the existing tests before editing.
2. Classify the change: new schema, migration, query, durability setting or
   recovery logic. A schema change needs a forward migration and a test that
   opens an existing database.
3. Preserve atomicity. Group related writes in one transaction and make
   interruption safe. Never trade durability for convenience on the journal path.
4. Bound resources: limits, busy timeouts, statement caching and file size are
   part of the contract, not tuning afterthoughts.
5. Validate externally supplied SQL values through parameters. Treat database
   content as untrusted input.
6. Test round trips, reopen, corrupt or truncated input, concurrent access and
   the failure point you changed.

## Source map

- `crates/persistence/src` - cache and journal access.
- `crates/persistence/sql/runtime/schema.sql` - runtime schema.
- `crates/persistence/sql/runtime/finalize.sql` - finalization statements.
- `crates/persistence/sql/index` and `sql/diagnostics` - index and inspection SQL.
- `crates/persistence/tests` - journal simulation and integration tests.
- `docs/architecture/sql-persistence.md`.

## Verification

```sh
cargo test -p veliqo-persistence --locked
cargo clippy -p veliqo-persistence --all-targets -- -D warnings
just crash-simulation
```

Run Kani for the touched persistence harness when available:
`cargo kani -p veliqo-persistence --harness cache_records_round_trip`.

## Acceptance criteria

- Existing databases migrate forward without data loss.
- Interrupted writes leave a consistent state on reopen.
- Queries are parameterized and bounded.
- Durability and recovery tests cover the changed behavior.

## Output

Schema or code changes, migration notes, tests and crash simulation results,
and any durability trade-off made explicit.

## Failure and escalation

Block when a migration cannot be made forward-safe, when corruption handling is
undefined, or when durability evidence cannot be produced. Ask before discarding
or rewriting existing data.

## References

- `INVARIANTS.md`
- `docs/architecture/sql-persistence.md`
- `docs/trust/crash-consistency.md`
