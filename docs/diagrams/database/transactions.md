# SQLite transaction boundaries

~~~mermaid
sequenceDiagram
  participant P as Planner
  participant I as Content index
  participant D as SQLite
  P->>I: Store bounded observations
  I->>D: Begin transaction
  I->>D: Write registered statements
  alt Successful batch
    I->>D: Commit
    I-->>P: Return success
  else Failed batch
    I->>D: Roll back on drop
    I-->>P: Return error
  end
~~~

This illustrates a transaction, not one transaction spanning all batches.
Earlier committed batches can survive a later error. See
[SQL persistence](../../architecture/sql-persistence.md) for durability settings,
[the generated schema](../../architecture/schema.md) and
[the query registry](../../reference/sql-queries.md).
