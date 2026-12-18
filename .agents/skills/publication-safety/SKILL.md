---
name: publication-safety
description: Use when deciding what Veliqo may publish: source archives, allowlists, gitignore, private paths, research data, prompts, credentials or evaluation datasets.
---

# Publication safety

## Activate when

The task prepares a public archive, changes `.gitignore` or an allowlist,
reviews what will be published, or handles material that may be private:
research, benchmarks, prompts, datasets, credentials or machine paths.

## Inputs

- What is being published, to where, and with whose authorization.
- `xtask/src/publication.rs` and the classification rules.
- The candidate tree, ideally a clean copy.

## Workflow

1. Confirm authorization. Publication is a separate decision from having files
   in the repository (`INV-010`).
2. Classify every path with the policy tool. Never guess about a file the policy
   marks REVIEW REQUIRED, PRIVATE, RESEARCH or LOCAL.
3. Scan for secrets, tokens, personal absolute paths, private prompts, model
   transcripts and evaluation datasets. Redact rather than delete evidence when
   the evidence itself is required.
4. Keep private runtime state (`target`, `.publication`, local agent config,
   caches) out of the published tree.
5. Build the archive from a clean checkout and inspect its manifest against the
   allowlist.
6. Record the decision and the authorization in release evidence.

## Source map

- `xtask/src/publication.rs`, `xtask/src/publication_plan.rs`.
- `.gitignore`, `.gitattributes`.
- `.publication/` - local candidates, never published.
- `docs/research`, `docs/benchmarks` - classified research material.

## Verification

```sh
cargo xtask publication check
cargo xtask publication check-index
cargo xtask release source-archive target/veliqo-source.tar.gz
cargo xtask release artifacts target/distrib --checksums
```

Inspect the generated manifest before any upload.

## Acceptance criteria

- Every published path has an explicit classification.
- No secret, personal path, private prompt or private dataset is included.
- The archive matches the allowlist and the release evidence records it.
- Nothing was pushed or published without authorization.

## Output

The classification summary, redactions made, archive digest, unresolved review
items and the authorization state.

## Failure and escalation

Block on any unclassified private-looking file, live credential or missing
authorization. Escalate rather than deleting uncertain material.

## References

- `INVARIANTS.md`
- `xtask/src/publication.rs`
- [allowlist notes](references/allowlist.md)
