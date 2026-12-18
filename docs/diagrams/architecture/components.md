# Components

## Planning and execution

```mermaid
flowchart LR
S["Discovery"] -->|"file stamps"| H["Whole-file hashing"]
  S -->|"stream files"| C["Chunk planning"]
  D[("Index")] -->|"validated hints"| H
  D -->|"validated hints"| C
  H --> P["Candidate plans"]
  C --> P
  P --> V{"Validate and apply policy"}
  V -->|eligible| E["Native executor"]
  V -->|rejected| K["Skip with reason"]
  E --> J[("Journal")]
  class S,H,C,P,E component
  class D,J data
  class V decision
  class K danger
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

Discovery supplies identity and metadata. Whole-file and range candidates flow
through validation; the backend rechecks live files before sharing. Journal
events bracket mutations. The portable and APFS paths have different native
operations; see [native filesystems](../../native-filesystems.md).

## Access and cost feedback

```mermaid
flowchart LR
A["Access observations"] --> P["Access prediction"]
  R["Resource sample"] --> C["Cost and priority"]
  P --> C
  C --> Q["Eligible job order"]
  Q --> E["Execution"]
  E -->|"observed cost and benefit"| C
  class A,R data
  class P,C,Q,E component
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

Access observations may be incomplete. The policy and controller use estimates
to order or defer work, while actual execution remains subject to safety gates.

## Profile persistence

```mermaid
flowchart LR
  B["Bounded observations"] --> A{"Reuse detected?"}
  A -->|no| D[("SQLite")]
  A -->|yes| C["Profile cache"]
  C -->|miss| D
  D --> T["Validate and commit"]
  T -->|publish after commit| C
  V["Database version"] -->|invalidate on change| C
  D --> S["Bounded immutable snapshot"]
  S --> L{"Live filesystem validation"}
  class B,C,T,S,V component
  class D data
  class A,L decision
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
```

The cache and snapshot are advisory. SQLite transactions protect profile
updates, and live validation remains required before filesystem mutation.
See [SQL persistence](../../architecture/sql-persistence.md) for admission
policies and limits.

## Content plan revisions

```mermaid
flowchart LR
  E["Streamed entries or delta"] --> T["SQLite transaction"]
  T --> M["Plan members"]
  T --> H["Merkle nodes and root"]
  M --> R["Revision and checkpoint"]
  H --> R
  R --> C["Commit"]
  C --> A["Advisory plan"]
  A --> L{"Live filesystem validation"}
```

The root covers stored observations. A staged build publishes its root only
after the tree is complete; failed writes roll back the revision and tree.
