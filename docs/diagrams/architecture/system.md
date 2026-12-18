# System context and containers

## Context

```mermaid
flowchart LR
U["User or application"] -->|"CLI / SDK request"| V["Veliqo"]
  V -->|"inspect and optimize"| F[("Filesystem")]
  V -->|"persist local state"| D[("SQLite and journal")]
  class V component
  class F,D data
  class U decision
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

The user or host requests a preview or optimization. Veliqo talks directly to
the filesystem and keeps local state. Ordinary reads do not depend on Veliqo.

## Process view

```mermaid
flowchart LR
U["CLI process"] --> S["SDK facade"]
  H["Host application"] --> S
  R["Optional scheduler"] --> S
  S -->|"plan and execute"| B["Platform backend"]
  S -->|"index and journal"| D[("Local state")]
  B -->|"native operations"| F[("Volume")]
  class S,B component
  class D,F data
  class R decision
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

The CLI and a Rust host share the SDK. The scheduler is optional and may run in
a separate process; its workers use the same optimizer and safety checks. The
backend is selected for the running platform and actual volume.
