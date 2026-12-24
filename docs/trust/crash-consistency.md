# Crash consistency

A journaled operation records its start before mutation. The replacement is
prepared and verified before the atomic swap; settlement follows the swap.
Recovery compares recorded identity and content with the live file. An
ambiguous state is reported for review. A torn journal line is detected and
must not authorize a new mutation.

```mermaid
stateDiagram-v2
  [*] --> Started
  Started --> Prepared: verify copy
  Prepared --> Swapped: atomic swap
  Swapped --> Settled: record outcome
  Started --> Inspect: interruption
  Prepared --> Inspect: interruption
  Swapped --> Inspect: interruption
  Inspect --> Settled: verified result
  Inspect --> Manual: uncertain state
```

Fault tests inject I/O and disk-full errors before creation, writing, metadata,
readback, sync and swap. After swap and during cleanup, I/O errors must retain
the original. Subprocess tests exit at each boundary without running
destructors. Journal tests exercise torn writes,
concurrent writers and recovery idempotence. These tests establish process
crash behavior on the tested filesystem; they do not simulate loss of power,
controller caches or a kernel crash. Durable mode requests synchronization;
actual durability depends on the storage stack.

On macOS, `just apfs-recovery` creates a disposable APFS sparse image and runs
the recovery integration tests on that mounted volume. The script checks the
mount before running and detaches the image before removing its temporary
directory. It retains the directory if attachment or detachment fails.
The tests cover interruption after journal start, preparation and swap,
recovery idempotence, content, mode, owner, group, link count, flags, creation,
modification and added timestamps, and user extended attributes. Access time is
excluded because reading can change it. This is not a full ACL, resource fork
or hardware power loss matrix.
