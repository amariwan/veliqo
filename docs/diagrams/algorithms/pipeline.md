# Fingerprints and range selection

## Whole files and content defined chunks

```mermaid
flowchart LR
F["File stream"] --> W["Whole-file BLAKE3"]
  F --> G["Gear rolling boundary"]
  G -->|"chunk bytes"| H["Chunk BLAKE3"]
  W --> X["Equal-length groups"]
  H --> I["Chunk candidates"]
  X --> V{"Live identity and content checks"}
  I --> V
  class F data
  class W,G,H,X,I component
  class V decision
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

Whole-file hashes identify candidates. The streaming chunker cuts after the
minimum size using a stricter mask before the average, a looser mask after it,
and a forced cut at the maximum. Default sizes are 2, 8 and 64 KiB. Chunk hashes
are hints, not permission to share.

## Boundary example

```mermaid
flowchart TB
  A["Original: A | B | C | D"] --> B["Insert bytes near B"]
  B --> C["New: A | B′ | C | D"]
  C --> D["Matching chunks become candidates"]
  classDef data fill:#dcfce7,stroke:#166534,color:#14532d
  class A,C data
```

This is a conceptual illustration, not a measured chunk layout. Content defined
boundaries can resynchronize after an insertion; they need not do so at the
illustrated position.

## Range selection

```mermaid
flowchart LR
H["Matching chunk hashes"] --> C["Coalesce adjacent matches"]
  C --> A["Align interior ranges"]
  A --> M["Intersect with unshared extents"]
  M --> S{"Benefit and limits pass?"}
  S -->|yes| V["Validate plan and identities"]
  S -->|no| K["Skip"]
  V --> N["Kernel compare and share"]
  class H,M data
  class S,V decision
  class K danger
  class C,A,N component
classDef component fill:#dbeafe,stroke:#1d4ed8,color:#172554
classDef data fill:#dcfce7,stroke:#166534,color:#14532d
classDef decision fill:#fef3c7,stroke:#92400e,color:#78350f
classDef danger fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
```

The Linux planner drops holes, uncertain mappings and overlapping targets.
Kernel rejection or changes can yield partial results. See the
[range constraints](../../native-partial-deduplication.md).

## Storage accounting

```mermaid
flowchart TB
  A["Before: source blocks"] --> B["Source remains"]
  C["Before: target blocks"] --> D["After: shared blocks"]
  B --> D
  D --> E["Writes allocate private blocks"]
  classDef data fill:#dcfce7,stroke:#166534,color:#14532d
  class A,B,C,D data
```

Sharing can reduce allocation while keeping both paths readable. Snapshots and
other references may retain blocks; shared logical bytes are not device savings.
