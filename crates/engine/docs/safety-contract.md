<!-- Generated from docs/security/safety-contract.md by cargo xtask docs generate. -->

# Safety Contract

Data integrity is the highest priority.

- No silent data loss.
- Revalidate file identity and metadata before mutation.
- Treat TOCTOU/concurrent modification as unsafe: keep changed files, do not delete uncertain originals.
- Never use unsafe path-based replacement.
- Use descriptor-based operations (`openat`/`fclonefileat`/`renameatx_np`/`unlinkat`) and verify inode/device/ctime/mtime/size/generation.
- Preserve metadata/xattrs/flags/times as implemented.
- Respect APFS clone/shared-block constraints; do not claim freed space when blocks are shared outside scanned paths.
- Clean up only verified Veliqo-owned temporary files.
- User policy/config can only exclude/deny work; it cannot bypass safety checks.
