# Pull request

## Summary

<!-- What changed, and why? Link the issue when one exists. -->

## Safety and data integrity

<!-- Describe any effect on file content, metadata, permissions, crash recovery
or native filesystem mutation. Write "none" when there is no effect. -->

## Verification

<!-- Describe the commands you ran and their results. Do not claim a check you did not run. -->

- [ ] Tests cover the new behavior and its failure paths.
- [ ] Documentation, examples and the changelog are updated in this change.
- [ ] Native-only behavior was tested on the real platform, or is explicitly marked unverified.
- [ ] If this changes concurrency, journal/crash recovery or safety invariants, the targeted Trust workflow was run via `workflow_dispatch` on this exact revision and the evidence is linked.
- [ ] No user data, secrets, personal paths or machine-local files are included.
- [ ] Publication classification was reviewed when files were added or moved.
