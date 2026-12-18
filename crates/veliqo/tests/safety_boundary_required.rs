//! The authorization API verifies fresh observations.

use veliqo_domain::certificate::{
    Certificate, CertificateAction, Durability, Observation, Preconditions, SafetyBinding,
};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::safety::SafetyKernel;

#[test]
fn authorization_requires_a_fresh_observation() {
    let observation = Observation {
        epoch: 1,
        revision: 7,
        identity: FileId {
            volume: 1,
            file: 42,
        },
        generation: 1,
        length: 4096,
        modified: Some((100, 0)),
        change: Some((101, 0)),
        content_hash: [9; 32],
        binding: SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: Durability::Synchronized,
        },
        policy_revision: 3,
        plan_id: 1,
    };
    let certificate = Certificate::issue(
        observation,
        Preconditions {
            action: CertificateAction::Share,
            expected_content_hash: observation.content_hash,
            minimum_reclaim_bytes: 512,
        },
    )
    .unwrap();
    assert!(certificate.verify_at(&observation, 7, 3).is_err());
    assert!(
        certificate
            .verify_at(
                &Observation {
                    epoch: 2,
                    ..observation
                },
                7,
                3
            )
            .is_ok()
    );
    let _kernel = SafetyKernel::new(7, 3);
}
