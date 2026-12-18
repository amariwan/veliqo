# Independent security review

## Candidate binding

| Field | Value |
| --- | --- |
| Project | Veliqo |
| Version | |
| Git revision (full SHA) | |
| Source digest (`source_sha256`) | |
| Toolchain | |
| Review date | |

The revision must exist in Git and the source digest must equal
`candidate.source_sha256` in `RELEASE_EVIDENCE.json`. A changed working tree
invalidates this report.

## Scope

Review the threat model, the native mutation and recovery paths, the journal
and cache parsers, privilege and path handling, and the release workflows.
List every file or behavior that was reviewed.

## Method

Describe the code review, dynamic testing, fuzzing, dependency and supply-chain
review, and any tools with their versions. State what was not reviewed.

## Findings

| ID | Severity | Location | Description | Status |
| --- | --- | --- | --- | --- |
| | critical / high / medium / low / informational | | | open / fixed / accepted |

## Conclusion

- Conclusion: `approved` only when no critical finding remains open.
- Open critical findings: `0`

```text
Reviewer:
Independent of the Veliqo maintainers: yes/no
Report URL:
Report SHA256:
```
