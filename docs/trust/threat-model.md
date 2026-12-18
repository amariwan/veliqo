# Threat model

## Assets and boundaries

The primary asset is the user's file content and relevant metadata. The
optimizer also maintains a journal and a disposable index. Paths, filesystem
metadata, journal records and index contents may be malformed or change
between observations. Other processes can write, rename or delete files.

```mermaid
flowchart TD
  U[User selected paths] --> S[Scanner]
  X[Concurrent processes] --> F[Filesystem]
  S --> F
  F --> V[Descriptor validation]
  J[Journal and index] --> R[Recovery and planning]
  R --> V
  V --> M[Native mutation]
```

The operating system and APFS implementation are trusted. A privileged
attacker, a malicious kernel, failing hardware and deliberate manipulation
by a process with equivalent filesystem privileges are outside the guarantees.
Untrusted indexes never authorize mutation. Recovery checks current identity
and content and reports ambiguous artifacts for inspection. Paths and logs can
contain sensitive information; protect the state directory and avoid sharing
raw journals publicly.

## Failure behavior

Fail closed on identity mismatch, comparison errors, insufficient space,
unsupported operations and journal failures. An interruption can leave an
orphaned temporary file or an operation needing settlement. Cleanup only
removes artifacts whose ownership can be established. See
[crash consistency](crash-consistency.md).
