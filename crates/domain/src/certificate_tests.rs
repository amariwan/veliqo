use super::*;

#[test]
fn binding_requires_both_fingerprints() {
    for metadata_known in [false, true] {
        for filesystem_known in [false, true] {
            let binding = SafetyBinding {
                metadata_hash: if metadata_known { [1; 32] } else { [0; 32] },
                filesystem_hash: if filesystem_known { [1; 32] } else { [0; 32] },
                durability: Durability::Synchronized,
            };
            assert_eq!(binding.is_known(), metadata_known && filesystem_known);
        }
    }
}

fn observation() -> Observation {
    Observation {
        generation: 4,
        binding: crate::certificate::SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: crate::certificate::Durability::Synchronized,
        },
        epoch: 10,
        revision: 7,
        identity: FileId {
            volume: 1,
            file: 42,
        },
        length: 4096,
        modified: Some((100, 0)),
        change: Some((101, 0)),
        content_hash: [9; 32],
        policy_revision: 3,
        plan_id: 0xabc,
    }
}

fn live() -> Observation {
    Observation {
        generation: 4,
        epoch: observation().epoch + 1,
        ..observation()
    }
}

fn certificate() -> Certificate {
    let observation = observation();
    Certificate::issue(
        observation,
        Preconditions {
            action: CertificateAction::Compress,
            expected_content_hash: observation.content_hash,
            minimum_reclaim_bytes: 512,
        },
    )
    .unwrap()
}

#[test]
fn a_matching_live_observation_verifies() {
    let certificate = certificate();
    let verified = certificate.verify_at(&live(), 7, 3).unwrap();
    assert_eq!(verified.action(), CertificateAction::Compress);
    assert_eq!(verified.observation().plan_id, 0xabc);
}

#[test]
fn every_changed_field_rejects_the_certificate() {
    let certificate = certificate();
    let mut live = live();
    let fields: [&mut dyn FnMut(&mut Observation); 8] = [
        &mut |o| o.revision += 1,
        &mut |o| o.identity.file += 1,
        &mut |o| o.length += 1,
        &mut |o| o.modified = Some((0, 0)),
        &mut |o| o.change = None,
        &mut |o| o.content_hash = [8; 32],
        &mut |o| o.policy_revision += 1,
        &mut |o| o.plan_id += 1,
    ];
    for change in fields {
        let before = live;
        change(&mut live);
        assert_ne!(live, before, "the mutator must change a field");
        assert_eq!(
            certificate.verify_at(&live, 7, 3).unwrap_err(),
            CertificateError::ObservationChanged
        );
        live = before;
    }
}

#[test]
fn a_moved_revision_or_policy_rejects_replay() {
    let certificate = certificate();
    assert_eq!(
        certificate.verify_at(&live(), 8, 3).unwrap_err(),
        CertificateError::RevisionStale
    );
    assert_eq!(
        certificate.verify_at(&live(), 7, 4).unwrap_err(),
        CertificateError::PolicyStale
    );
    assert!(check(&certificate, &live(), 7, 3).is_ok());
}

#[test]
fn inconsistent_preconditions_are_malformed() {
    let observation = observation();
    for preconditions in [
        Preconditions {
            action: CertificateAction::Share,
            expected_content_hash: [8; 32],
            minimum_reclaim_bytes: 1,
        },
        Preconditions {
            action: CertificateAction::Share,
            expected_content_hash: observation.content_hash,
            minimum_reclaim_bytes: 0,
        },
    ] {
        assert_eq!(
            Certificate::issue(observation, preconditions).unwrap_err(),
            CertificateError::Malformed
        );
    }
    let mut unknown = observation;
    unknown.content_hash = [0; 32];
    assert_eq!(
        Certificate::issue(
            unknown,
            Preconditions {
                action: CertificateAction::Share,
                expected_content_hash: [0; 32],
                minimum_reclaim_bytes: 1,
            }
        )
        .unwrap_err(),
        CertificateError::Malformed
    );
}

#[test]
fn every_evidence_guard_is_required_on_issue_and_deserialization() {
    // Independently vary every guard, including each half of the binding.
    for mask in 0u8..64 {
        let mut observed = observation();
        let mut conditions = *certificate().preconditions();
        if mask & 1 != 0 {
            conditions.expected_content_hash = [8; 32];
        }
        if mask & 2 != 0 {
            observed.content_hash = [0; 32];
            conditions.expected_content_hash = [0; 32];
        }
        if mask & 4 != 0 {
            observed.generation = 0;
        }
        if mask & 8 != 0 {
            observed.binding.metadata_hash = [0; 32];
        }
        if mask & 16 != 0 {
            observed.binding.filesystem_hash = [0; 32];
        }
        if mask & 32 != 0 {
            conditions.minimum_reclaim_bytes = 0;
        }
        // A mismatch must remain a mismatch even when content is zero.
        if mask & 1 != 0 {
            conditions.expected_content_hash = [8; 32];
        }
        let issued = Certificate::issue(observed, conditions);
        let forged = Certificate {
            observation: observed,
            preconditions: conditions,
        };
        let fresh = Observation {
            epoch: observed.epoch + 1,
            ..observed
        };
        assert_eq!(issued.is_ok(), mask == 0, "issue mask {mask}");
        assert_eq!(
            forged.verify_at(&fresh, 7, 3).is_ok(),
            mask == 0,
            "verify mask {mask}"
        );
    }
}

#[test]
fn a_replayed_or_older_observation_epoch_is_refused() {
    let certificate = certificate();
    for epoch in [observation().epoch, observation().epoch.saturating_sub(1)] {
        let replayed = Observation {
            epoch,
            ..observation()
        };
        assert_eq!(
            certificate.verify_at(&replayed, 7, 3).unwrap_err(),
            CertificateError::ObservationNotFresh
        );
    }
}

#[test]
fn a_deserialized_certificate_with_inconsistent_preconditions_is_refused() {
    // `Deserialize` bypasses `issue`, so verification must revalidate each
    // precondition independently: zero reclaim, a mismatched digest, and
    // an unknown (zero) digest.
    for tamper in 0..3 {
        let mut value: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&certificate()).unwrap()).unwrap();
        match tamper {
            0 => value["preconditions"]["minimum_reclaim_bytes"] = serde_json::json!(0),
            1 => {
                value["preconditions"]["expected_content_hash"] =
                    serde_json::to_value([8u8; 32]).unwrap()
            }
            _ => {
                value["observation"]["content_hash"] = serde_json::to_value([0u8; 32]).unwrap();
                value["preconditions"]["expected_content_hash"] =
                    serde_json::to_value([0u8; 32]).unwrap();
            }
        }
        let decoded: Certificate = serde_json::from_value(value).unwrap();
        assert_eq!(
            decoded.verify_at(&live(), 7, 3).unwrap_err(),
            CertificateError::Malformed,
            "tamper {tamper}"
        );
    }
}

#[test]
fn certificates_round_trip_through_their_serialized_form() {
    let certificate = certificate();
    let json = serde_json::to_string(&certificate).unwrap();
    let decoded: Certificate = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, certificate);
    assert!(decoded.verify_at(&live(), 7, 3).is_ok());
}

#[test]
fn every_error_has_a_distinct_explanation() {
    let messages = [
        CertificateError::Malformed,
        CertificateError::ObservationChanged,
        CertificateError::ObservationNotFresh,
        CertificateError::RevisionStale,
        CertificateError::PolicyStale,
        CertificateError::CapabilityUnavailable,
        CertificateError::CapabilityMismatch,
    ]
    .map(|error| error.to_string());
    for message in &messages {
        assert!(!message.is_empty());
    }
    let unique: std::collections::HashSet<_> = messages.iter().collect();
    assert_eq!(unique.len(), messages.len());
}

#[test]
fn the_independent_checker_rejects_stale_or_changed_evidence() {
    let certificate = certificate();
    assert!(check(&certificate, &live(), 7, 3).is_ok());
    assert!(check(&certificate, &observation(), 8, 3).is_err());
    assert!(check(&certificate, &observation(), 7, 4).is_err());
    let mut changed = observation();
    changed.length += 1;
    assert!(check(&certificate, &changed, 7, 3).is_err());
    let mut changed_generation = observation();
    changed_generation.generation ^= 1;
    assert!(check(&certificate, &changed_generation, 7, 3).is_err());
    assert!(certificate.verify_at(&changed_generation, 7, 3).is_err());
}

/// Reproducible, targeted mutation fuzzing of the production verifier.
#[test]
#[ignore = "100 million cases; run in release mode"]
fn targeted_certificate_fuzz() {
    let cert = certificate();
    let base = live();
    let mut random = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..100_000_000u64 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        let mut observed = base;
        match random % 8 {
            0 => observed.identity.file ^= 1,
            1 => observed.generation ^= 1,
            2 => observed.length ^= 1,
            3 => observed.content_hash[(random as usize >> 8) % 32] ^= 1,
            4 => observed.binding.metadata_hash[(random as usize >> 8) % 32] ^= 1,
            5 => observed.binding.filesystem_hash[(random as usize >> 8) % 32] ^= 1,
            6 => observed.binding.durability = Durability::Barrier,
            _ => observed.epoch = 0,
        }
        assert!(
            cert.verify_at(std::hint::black_box(&observed), 7, 3)
                .is_err()
        );
    }
}
