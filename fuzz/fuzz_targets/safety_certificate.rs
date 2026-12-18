#![no_main]
use libfuzzer_sys::fuzz_target;
use veliqo_domain::certificate::{
    Certificate, CertificateAction, Durability, Observation, Preconditions, SafetyBinding,
};
use veliqo_domain::filesystem::FileId;

fuzz_target!(|input: &[u8]| {
    // Exercise the real certificate deserializer and verifier on arbitrary bytes.
    if let Ok(cert) = serde_json::from_slice::<Certificate>(input) {
        let observed = *cert.observation();
        let mut live = observed;
        live.epoch = observed.epoch.saturating_add(1);
        let _ = cert.verify_at(&live, observed.revision, observed.policy_revision);
    }
    // Exercise both valid and corrupted live observations on every input.
    let mut hash = [1u8; 32];
    for (index, byte) in input.iter().take(32).enumerate() {
        hash[index] = *byte;
    }
    let observation = Observation {
        epoch: 1,
        revision: 1,
        identity: FileId { volume: 1, file: 1 },
        generation: 1,
        length: 1,
        modified: Some((1, 0)),
        change: Some((1, 0)),
        content_hash: [9; 32],
        binding: SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: Durability::Synchronized,
        },
        policy_revision: 1,
        plan_id: 1,
    };
    let cert = Certificate::issue(
        observation,
        Preconditions {
            action: CertificateAction::Compress,
            expected_content_hash: observation.content_hash,
            minimum_reclaim_bytes: 1,
        },
    )
    .unwrap();
    let mut live = observation;
    live.epoch = 2;
    assert!(cert.verify_at(&live, 1, 1).is_ok());
    match input.first().copied().unwrap_or(0) % 8 {
        0 => live.identity.file = 2,
        1 => live.generation = 2,
        2 => live.content_hash = hash,
        3 => live.binding.metadata_hash = hash,
        4 => live.binding.filesystem_hash = hash,
        5 => live.binding.durability = Durability::Barrier,
        6 => live.length = 2,
        _ => live.epoch = 1,
    }
    // Some generated hashes can equal the original fingerprint.
    if live
        != (Observation {
            epoch: 2,
            ..observation
        })
    {
        assert!(cert.verify_at(&live, 1, 1).is_err());
    }
});
