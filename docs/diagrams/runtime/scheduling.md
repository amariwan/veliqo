# Runtime and resources

## Scheduler timeline

```mermaid
sequenceDiagram
  participant W as Watcher
  participant Q as SQLite queue
  participant C as Controller
  participant E as Optimizer
  W->>Q: Reconcile changed paths
  C->>C: Sample pressure and budget
  alt Healthy and enabled
    C->>Q: Claim eligible job
    Q-->>C: Job and policy snapshot
    C->>E: Run with cancellation budget
    E-->>C: Report or error
    C->>Q: Settle job
  else Pressure or paused
    C->>Q: Leave work pending
  end
```

Notifications are hints; periodic reconciliation covers missed events. The
scheduler uses bounded work and cooperative cancellation. Recovery requeues
interrupted jobs for a fresh scan rather than replaying mutations.

## Resource controller

```mermaid
flowchart LR
S["Sample resources"] --> P{"Pressure or low free space?"}
  P -->|yes| D["Pause; reset healthy count"]
  P -->|no| H{"Two healthy samples after pause?"}
  H -->|no| D
  H -->|yes| B{"Interactive or busy?"}
  B -->|yes| L["One worker"]
  B -->|no| W["Bounded worker budget"]
  class S data
  class P,H,B decision
  class D danger
  class L,W component
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

The controller combines available signals; missing counters stay unknown.
Pressure requires two healthy samples before resuming. See
[the runtime guide](../../architecture/runtime.md) for commands and limits.
