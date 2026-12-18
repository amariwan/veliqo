//! Proof-carrying optimization evidence. Certificates can be serialized and
//! checked independently. Only the safety kernel can authorize a mutation.
//! Native adapters must establish observations from live descriptors.

use std::fmt;

use crate::filesystem::FileId;

/// What a certified plan intends to do to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CertificateAction {
    /// Share equal extents between files.
    Share,
    /// Apply native compression.
    Compress,
    /// Restore the uncompressed representation.
    Materialize,
}

/// Required ordering of native writes. Neither value proves power-loss durability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Durability {
    /// Stage data and synchronize it before replacing the target.
    Synchronized,
    /// Use the platform's stronger storage barrier where supported.
    Barrier,
}

/// Fingerprints of the metadata and native filesystem capabilities checked for a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SafetyBinding {
    /// Digest of the metadata whose preservation is required.
    pub metadata_hash: [u8; 32],
    /// Digest of the filesystem identity and supported operation capabilities.
    pub filesystem_hash: [u8; 32],
    /// Required native synchronization before and after the operation.
    pub durability: Durability,
}

impl SafetyBinding {
    /// Whether all required evidence is present.
    pub fn is_known(self) -> bool {
        self.metadata_hash != [0; 32] && self.filesystem_hash != [0; 32]
    }
}

// Kept as a small pure function so the Verus refinement harness checks the
// same decision used by issuance and by verification of deserialized input.
// BEGIN VERUS EVIDENCE PREDICATE
const fn valid_evidence(
    hash_matches: bool,
    content_known: bool,
    generation: u32,
    metadata_known: bool,
    filesystem_known: bool,
    minimum_reclaim: u64,
) -> bool {
    hash_matches
        && content_known
        && generation != 0
        && metadata_known
        && filesystem_known
        && minimum_reclaim != 0
}
// END VERUS EVIDENCE PREDICATE

fn evidence_is_valid(observation: &Observation, preconditions: &Preconditions) -> bool {
    valid_evidence(
        preconditions.expected_content_hash == observation.content_hash,
        observation.content_hash != [0; 32],
        observation.generation,
        observation.binding.metadata_hash != [0; 32],
        observation.binding.filesystem_hash != [0; 32],
        preconditions.minimum_reclaim_bytes,
    )
}

/// The observation a certificate is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Observation {
    /// Monotonic epoch of the live observation source. A certificate is only
    /// valid for an observation with a strictly greater epoch, so replaying
    /// the certified observation cannot produce a witness.
    pub epoch: u64,
    /// Revision of the content index the plan was derived from.
    pub revision: u64,
    /// Identity of the observed file.
    pub identity: FileId,
    /// Native generation observed when the certificate was issued.
    pub generation: u32,
    /// Length in bytes.
    pub length: u64,
    /// Modification time as Unix parts, when available.
    pub modified: Option<(i64, i64)>,
    /// Change time as Unix parts, when available.
    pub change: Option<(i64, i64)>,
    /// BLAKE3 digest of the file's logical content.
    pub content_hash: [u8; 32],
    /// Native metadata, capability and durability evidence.
    pub binding: SafetyBinding,
    /// Revision of the policy that produced the plan.
    pub policy_revision: u64,
    /// Identifier of the plan this observation belongs to.
    pub plan_id: u128,
}

/// What the plan claims about the mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Preconditions {
    /// The mutation the plan intends.
    pub action: CertificateAction,
    /// Digest the logical content must have after the mutation. Sharing and
    /// compression preserve logical content, so it equals the observed one.
    pub expected_content_hash: [u8; 32],
    /// Bytes the plan expects to reclaim; zero makes the plan pointless.
    pub minimum_reclaim_bytes: u64,
}

/// A plan plus the observation and preconditions it was derived from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Certificate {
    observation: Observation,
    preconditions: Preconditions,
}

/// Why a certificate cannot justify a mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateError {
    /// The certificate was issued with inconsistent preconditions.
    Malformed,
    /// The live observation differs from the certified one.
    ObservationChanged,
    /// The live observation is not newer than the certified one.
    ObservationNotFresh,
    /// The index revision moved since the plan was made.
    RevisionStale,
    /// The policy revision moved since the plan was made.
    PolicyStale,
    /// The native backend did not report the required capability.
    CapabilityUnavailable,
    /// The capability was issued for a different action or revision.
    CapabilityMismatch,
}

impl fmt::Display for CertificateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Malformed => "certificate preconditions are inconsistent",
            Self::ObservationChanged => "the file changed since the plan was made",
            Self::ObservationNotFresh => "the observation is not newer than the certified one",
            Self::RevisionStale => "the content index revision moved",
            Self::PolicyStale => "the policy revision moved",
            Self::CapabilityUnavailable => "the filesystem does not support the mutation",
            Self::CapabilityMismatch => "the capability does not match the certificate",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for CertificateError {}

impl Certificate {
    /// Binds a plan to the observation it was derived from.
    ///
    /// The preconditions must agree with the observation: the plan may only
    /// promise content the observer actually saw, and a zero digest (an
    /// unknown-content sentinel) never certifies anything.
    pub fn issue(
        observation: Observation,
        preconditions: Preconditions,
    ) -> Result<Self, CertificateError> {
        if !evidence_is_valid(&observation, &preconditions) {
            return Err(CertificateError::Malformed);
        }
        Ok(Self {
            observation,
            preconditions,
        })
    }

    /// The observation this certificate is bound to.
    pub fn observation(&self) -> &Observation {
        &self.observation
    }

    /// The preconditions the plan claims.
    pub fn preconditions(&self) -> &Preconditions {
        &self.preconditions
    }

    /// Checks this certificate against a live observation and the current
    /// revisions. Success produces the safety witness needed to proceed.
    pub fn verify_at(
        &self,
        live: &Observation,
        current_revision: u64,
        current_policy_revision: u64,
    ) -> Result<VerifiedCertificate<'_>, CertificateError> {
        // A deserialized certificate bypasses `issue`, so its own
        // preconditions are revalidated here rather than trusted.
        if !evidence_is_valid(&self.observation, &self.preconditions) {
            return Err(CertificateError::Malformed);
        }
        if live.epoch <= self.observation.epoch {
            return Err(CertificateError::ObservationNotFresh);
        }
        if live
            != &(Observation {
                epoch: live.epoch,
                ..self.observation
            })
        {
            return Err(CertificateError::ObservationChanged);
        }
        if current_revision != self.observation.revision {
            return Err(CertificateError::RevisionStale);
        }
        if current_policy_revision != self.observation.policy_revision {
            return Err(CertificateError::PolicyStale);
        }
        Ok(VerifiedCertificate {
            certificate: self,
            _private: (),
        })
    }
}

/// Independent checker for a certificate: any third party with the same live
/// observation and revisions reaches the same verdict without trusting the
/// producer's process state.
pub fn check(
    certificate: &Certificate,
    live: &Observation,
    current_revision: u64,
    current_policy_revision: u64,
) -> Result<(), CertificateError> {
    certificate
        .verify_at(live, current_revision, current_policy_revision)
        .map(|_| ())
}

/// Evidence that a certificate matched a live observation and current
/// revisions. Constructible only by [`Certificate::verify_at`].
#[derive(Debug)]
pub struct VerifiedCertificate<'a> {
    certificate: &'a Certificate,
    _private: (),
}

impl VerifiedCertificate<'_> {
    /// The verified action.
    pub fn action(&self) -> CertificateAction {
        self.certificate.preconditions.action
    }

    /// The observation this witness was verified against.
    pub fn observation(&self) -> &Observation {
        &self.certificate.observation
    }

    /// The preconditions the verified certificate claims.
    pub fn preconditions(&self) -> &Preconditions {
        &self.certificate.preconditions
    }
}

#[cfg(test)]
#[path = "certificate_tests.rs"]
mod tests;

#[cfg(kani)]
#[path = "certificate_proofs.rs"]
mod proofs;
