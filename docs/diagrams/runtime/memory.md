# Working set and ownership

~~~mermaid
flowchart LR
  F["Open file"] --> R["Bounded read buffer"]
  R --> C["Chunk boundary state"]
  C --> H["Chunk fingerprints"]
  H --> I[("Persistent index")]
  H --> P["Candidate plan"]
  I -->|validated hints| P
~~~

The chunker retains rolling boundary state and emits chunk descriptors.
Planning may retain descriptors and candidate lists; its total memory therefore
also depends on file count and configured index budgets. This is a conceptual
ownership diagram, not a Rust ABI layout or a measured peak-memory bound.
See [chunking](../algorithms/pipeline.md) and [index design](../../architecture/content-index.md).
