# Independent review package

This directory contains the report templates for the two independent reviews
required before a stable release. It is not a review result.

- [Security review template](security-review-template.md)
- [Reproduction review template](reproduction-review-template.md)

Read the [independent review guide](../independent-review.md) first. Every
report must bind itself to one candidate revision and one source digest. The
two reviewers must be different people.

Reports are published at an HTTPS URL by their authors. Only the URL and the
report's SHA256 digest go into the protected `VELIQO_STABLE_REVIEW` secret; the
reports themselves are never committed to this repository. Do not include user
data, secrets or personal paths in a report.
