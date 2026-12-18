# Known limitations

- Process termination tests leave the kernel page cache intact. Power loss,
  firmware failures and APFS snapshots require separate hardware testing.
- Metadata and identity checks cannot prevent every race with external writers.
- Shared extents, snapshots and unrelated volume activity complicate physical
  savings measurements. Logical bytes are not device space reclaimed.
- Native compression depends on macOS and filesystem support. Other platforms
  have different capabilities and may remain read only.
- Formal models cover selected pure logic and concurrency, not the kernel,
  FFI or every possible filesystem interleaving. The TLA+ journal model treats
  appends as atomic under the writer lock and a crash as process death; it does
  not model power loss, page-cache behaviour or the APFS mutation itself.
- Kani harnesses are bounded to pure functions. Standard-library time
  arithmetic, FFI and SQL are outside the currently tractable harnesses.
- Independent reproduction and external security review remain prerequisites
  for a production readiness declaration. See [release evidence](release-evidence.md).
