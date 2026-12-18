# Supply chain

The release pipeline uses a locked dependency graph, pinned actions and
scoped workflow permissions. The trust workflow runs RustSec advisory and
license/source policy checks, creates a CycloneDX SBOM and exercises
verification tools. OpenSSF Scorecard results are collected by the dedicated
workflow when the repository and platform permit publication.

GitHub artifact attestations bind release subjects to the workflow and
source revision. The release workflow also rejects any archive or installer
without a matching `.sha256` sidecar. Verify attestations with the GitHub CLI
as described in [release evidence](release-evidence.md). These attestations provide signed
provenance; macOS code signing and notarization are separate and are not
claimed unless a release provides evidence for them.

The [OpenSSF evidence map](openssf-baseline.md) links controls to implementation
and identifies open work. No badge or SLSA level is claimed without the
corresponding external evidence.
