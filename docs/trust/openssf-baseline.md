# OpenSSF evidence map

| Practice | Evidence | Status |
| --- | --- | --- |
| Vulnerability reporting | [Security policy](../../SECURITY.md) | Implemented; repository setting must be enabled |
| Dependency updates | [Dependabot](../../.github/dependabot.yml) | Configured; hosted updates require repository access |
| Vulnerability and license checks | [Policy](../../deny.toml), [trust workflow](../../.github/workflows/trust.yml) | Configured; inspect the matching CI run |
| Pinned automation | [CI](../../.github/workflows/ci.yml) | Reviewed in source; ongoing verification required |
| Provenance | [Release workflow](../../.github/workflows/release.yml) | Requires a tagged release and verification |
| Security scoring | [Scorecard workflow](../../.github/workflows/scorecard.yml) | Public repositories only; score not yet verified |
| Least privilege | [CI permissions](../../.github/workflows/trust.yml) | Read by default; release and scoring jobs request scoped writes |
| Dependency inventory | [SBOM generator](../../xtask/src/verification.rs) | CycloneDX generated in CI; release attestation requires a tag |
| Independent review | [Release evidence](release-evidence.md) | Unverified |

See the [OpenSSF Best Practices](https://www.bestpractices.dev/) and
[Scorecard](https://securityscorecards.dev/) for external criteria. This
mapping is not a certification or a Scorecard score.
