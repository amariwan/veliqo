# Documentation

Choose a path by the question you need to answer. The source and Rust API
documentation remain authoritative for implementation details.

Start with the [Trust Center](../TRUST.md) for safety and release evidence.

## Learn

- [Quick start](../README.md#quick-start): build and preview a run.
- [SDK usage](../README.md#rust-sdk): call the library and inspect a report.
- [Visual guide](diagrams/README.md): follow the system from context to execution.

## Work on a task

- [Inspect a database](architecture/sql-persistence.md): understand the index and its SQL.
- [Recover an interrupted operation](crash-consistency.md): inspect journal states and retained artifacts.
- [Contribute](../CONTRIBUTING.md): run the workspace and documentation checks.
- [Code guidelines](code-guidelines.md): apply engineering rules and record
  [exceptions](code-exceptions.md).

## Look up a fact

- [CLI commands](reference/cli.md)
- [Direct dependencies and versions](reference/dependencies.md)
- [Policy configuration](reference/config.md)
- [Filesystem capabilities](reference/filesystems.md)
- [SQL registry](reference/sql-queries.md) and [migrated schema](architecture/schema.md)
- [JSON report](json-report.md) and [Rust SDK](../crates/veliqo/README.md)

## Understand the design

- [Workspace architecture](architecture/workspace.md) and [runtime](architecture/runtime.md)
- [Content index](architecture/content-index.md) and [visual execution paths](diagrams/README.md)
- [Roadmap v0.0.1 to v0.1.0](../ROADMAP.md), [SwiftUI SDK plan](architecture/swiftui-sdk-plan.md) and [working list evidence](mission/working-list-evidence.md)
- [Safety contract](security/safety-contract.md) and [native filesystems](native-filesystems.md)
- [Measured performance](diagrams/performance/README.md), [incremental planning](diagrams/performance/incremental.md) and [microbenchmarks](diagrams/performance/micro.md)
- [Architecture decisions](adr/0001-workspace-refactor.md)
- [Documentation tools](tooling.md)
