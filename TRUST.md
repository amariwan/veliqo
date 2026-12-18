# Trust Center

Veliqo optimizes files in place. Trust depends on the behavior of the exact
version you run, the filesystem and the evidence available for that version.

```mermaid
flowchart LR
  A[Untrusted paths and files] --> B[Scan and policy]
  B --> C[Descriptor and identity checks]
  C --> D[Prepare and compare copy]
  D --> E[Atomic replacement]
  E --> F[Verify and settle journal]
  C -->|Uncertain| G[Stop]
  D -->|Mismatch or failure| G
  E -->|Interrupted| H[Recovery inspection]
  classDef safe fill:#d1fae5,stroke:#047857,color:#064e3b
  classDef stop fill:#fee2e2,stroke:#b91c1c,color:#7f1d1d
  class C,D,E,F safe
  class G stop
```

## Current release status

Veliqo 0.0.1 is **not yet approved for stable release**. The local assessment
records the checks performed on macOS and their limits. An immutable candidate
revision, independent review, release artifacts and native Linux and Windows
validation are still required.
Readiness and evidence manifests are generated for each candidate and attached
to the release run rather than checked in. They are working evidence, not an
external attestation.

## Evidence by topic

| Area | Evidence and scope |
| --- | --- |
| Data integrity | [Content and metadata](docs/trust/data-integrity.md) |
| Threats | [Trust boundaries](docs/trust/threat-model.md) |
| Interruptions | [Crash consistency](docs/trust/crash-consistency.md) |
| Verification | [Methods and limitations](docs/trust/verification.md) |
| Releases | [Supply chain](docs/trust/supply-chain.md) and [release evidence](docs/trust/release-evidence.md) |
| Reproduction | [Builds and benchmarks](docs/trust/reproducibility.md) |
| Platforms | [Native validation](docs/trust/platform-validation.md) |
| Gaps | [Known limitations](docs/trust/known-limitations.md) |
| Security reports | [Responsible disclosure](SECURITY.md) |

## Reading results

**Verified** means the named check passed on the recorded source and platform.
**Partially verified** means evidence covers only a stated subset.
**Unverified** means no matching evidence is available. **Unsupported** means
the operation is disabled or unavailable on that platform. A passing test is
not proof of correctness. The documentation site displays results captured
from its own CI run in Verification results.
