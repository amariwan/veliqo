# Trust and recovery

## Trust boundaries

```mermaid
flowchart LR
  subgraph Input["Untrusted inputs"]
    P["Paths and policy"]
    I[("Cached fingerprints")]
  end
  subgraph Check["Validation boundary"]
    V["Validate plan and live identity"]
    S["Check backend constraints"]
  end
  subgraph Native["Native filesystem"]
    N["Compare or verified replacement"]
    F[("File contents")]
  end
  P --> V
  I -->|"hints only"| V
  V --> S
  S --> N
  N --> F
  classDef check fill:#fef3c7,stroke:#92400e,color:#78350f
  classDef data fill:#dcfce7,stroke:#166534,color:#14532d
  class V,S check
  class I,F data
```

Paths, policies and cache entries cannot grant mutation authority. Live
descriptors, metadata and the native operation enforce the relevant boundary.
The exact guarantees differ by backend.

## Journal state machine

```mermaid
stateDiagram-v2
  [*] --> NotStarted
  NotStarted --> Running: Begin
  Running --> Completed: Complete
  Running --> Failed: Fail
  Running --> Running: Begin
  Completed --> Completed: Complete
  Failed --> Failed: Fail
```

This models accepted transitions in `OpState::apply`; other transitions return
an error. A restart inspects live identity and content before classifying an
unfinished operation.

## Recovery decision

```mermaid
flowchart LR
J["Unsettled journal record"] --> I{"Identity still matches?"}
  I -->|yes| R["Retry candidate"]
  I -->|no| V{"End state and content verified?"}
  V -->|yes| C["Complete candidate"]
  V -->|no| B["Blocked; preserve artifacts"]
  class J data
  class I,V decision
  class B danger
  class R,C component
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

This classification describes the APFS recovery path; revalidation is required
before applying any action. Unknown identities and ambiguous artifacts are
preserved. See [the crash protocol](../../crash-consistency.md).
