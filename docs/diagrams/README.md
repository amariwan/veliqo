# Visual guide

Read from the outside in. Each view has a text explanation and links to the
implementation or detailed reference. C4 levels describe abstractions; arrows
are labeled where their direction is not obvious.

1. [System context and containers](architecture/system.md): product and process boundaries.
2. [Components](architecture/components.md): planning, execution and state.
3. [Workspace dependencies](architecture/dependencies.md): generated from Cargo metadata.
4. [Algorithms](algorithms/pipeline.md): fingerprints, range selection and storage.
5. [Runtime](runtime/scheduling.md): scheduling, resources and concurrency.
6. [Security and recovery](security/boundaries.md): trust boundaries and interrupted operations.
7. [Database schemas](../architecture/schema.md): generated entity relationships and tables.
8. [Performance evidence](performance/README.md): measured results and limits.

## Visual conventions

Use short labels, labeled arrows for distinct operations, and a caption describing
the path. Blue denotes components, green data, amber decisions and red failures.
Labels carry meaning without color. Mermaid sources render in GitHub; keep
individual diagrams small and supply a nearby text explanation. Generated SVGs
include titles and descriptions. Never interpret a planning estimate as measured
physical recovery.
