# crates/apfs

macOS APFS scanning, hashing, clone replacement, compression and filesystem
integration. Highest data-loss risk in the workspace.

- Read the root `AGENTS.md`, `INVARIANTS.md` and load
  `.agents/skills/filesystem-safety` before changing mutation code.
- Revalidate descriptor-based identity and metadata immediately before every
  mutation (`INV-002`). Policy or cache state never authorizes a mutation
  (`INV-008`).
- Respect shared blocks; never overwrite a shared extent in place (`INV-006`).
- Keep recovery data until the new state is verified (`INV-005`).
- Tests use synthetic temporary data only. Native APFS tests need a scratch
  volume and must be reported as run or skipped.

```sh
cargo test -p veliqo-apfs --locked
cargo clippy -p veliqo-apfs --all-targets -- -D warnings
```
