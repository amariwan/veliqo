# Allowlist notes

`xtask/src/publication.rs` is the authority. It classifies conservatively
and treats unknown files as requiring review.

## Classes

- PUBLIC - repository configuration, crate source and docs, public documentation.
- LOCAL - agent and machine configuration (`.agents`, `.codex`, `AGENTS.md`),
  editor state.
- PRIVATE - credentials, local databases, private agent material.
- RESEARCH - unpublished research, raw benchmarks.
- GENERATED - build output, caches, archives, model-checker state.
- REVIEW REQUIRED - unknown, symlink, special file or nested repository.

## Rules of thumb

- A file being useful does not make it public.
- Evidence can be summarized publicly while raw captures stay private.
- Redact secrets and personal paths; do not delete the only copy of evidence.
- Never follow symlinks while assembling an archive.
- The published archive is built from a clean tree, not the working directory.
- Authorization for publication is separate from authorization to commit.

## Review checklist

- [ ] Every path classified.
- [ ] No PRIVATE or REVIEW REQUIRED entries.
- [ ] LOCAL and RESEARCH entries intentionally excluded.
- [ ] Archive manifest inspected.
- [ ] Digest recorded in release evidence.
