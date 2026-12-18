# Data integrity

## Mutation contract

The native APFS path opens files by descriptor, checks identity and relevant
metadata, prepares a replacement on the same filesystem, compares the full
logical bytes, restores and verifies metadata, and revalidates the original
before the atomic swap. Deduplication also compares source and target content;
a matching hash is a candidate filter. Compression and materialization verify
the logical bytes through native file access.

Metadata verification covers ownership, mode, flags, ACLs, visible extended
attributes and timestamps. Files with uncertain identity, unsupported metadata,
outside sharing or unsafe filesystem state are skipped or rejected. The
filesystem can still change after a check; descriptor checks reduce races
without providing a transaction spanning arbitrary external writers.

## Evidence

Native tests use synthetic temporary files and cover content comparison,
metadata, replacement, failure injection and recovery. The native reader test
uses the operating system's cat after the optimizer process has exited. It
also checks permissions and an extended attribute. See [verification](verification.md)
for how to reproduce. No test operates on user files.
