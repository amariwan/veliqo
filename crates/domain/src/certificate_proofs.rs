//! Kani proofs over the production certificate checker.

use super::*;

fn observation() -> Observation {
    Observation {
        generation: 4,
        binding: crate::certificate::SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: crate::certificate::Durability::Synchronized,
        },
        epoch: 0,
        revision: kani::any(),
        identity: FileId {
            volume: kani::any(),
            file: kani::any(),
        },
        length: kani::any(),
        modified: None,
        change: None,
        content_hash: [1; 32],
        policy_revision: kani::any(),
        plan_id: kani::any(),
    }
}

/// Successful verification implies the live revision is the certified
/// one and the index is still at that revision: a stale plan can never
/// produce a witness.
#[kani::proof]
fn verification_implies_current_matching_revision() {
    let observed = observation();
    let preconditions = Preconditions {
        action: CertificateAction::Share,
        expected_content_hash: observed.content_hash,
        minimum_reclaim_bytes: 1,
    };
    let Ok(certificate) = Certificate::issue(observed, preconditions) else {
        return;
    };
    let live = Observation {
        epoch: 1,
        revision: kani::any(),
        ..observed
    };
    let current: u64 = kani::any();
    if certificate
        .verify_at(&live, current, observed.policy_revision)
        .is_ok()
    {
        assert_eq!(live.revision, observed.revision);
        assert_eq!(current, observed.revision);
    }
}
