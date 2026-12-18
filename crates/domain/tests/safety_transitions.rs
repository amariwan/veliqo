//! Executable acceptance matrix for the critical kernel transitions.
//! The independently maintained list is in tests/fixtures/safety-transitions.json.
use std::collections::{BTreeSet, VecDeque};

use veliqo_domain::certificate::{
    Certificate, CertificateAction, Durability, Observation, Preconditions, SafetyBinding,
};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::safety::{
    DescriptorObservation, ExecutingTransaction, KernelError, KernelState, MutationOutcome,
    PlatformFailure, Postcondition, RecoveryDecision, RecoveryRecord, SafetyKernel, SafetyPlatform,
};

fn id(file: u128) -> FileId {
    FileId { volume: 1, file }
}

fn binding() -> SafetyBinding {
    SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: Durability::Synchronized,
    }
}

fn observed() -> Observation {
    Observation {
        epoch: 10,
        revision: 7,
        policy_revision: 3,
        plan_id: 1,
        identity: id(42),
        generation: 4,
        length: 4096,
        modified: Some((100, 0)),
        change: Some((101, 0)),
        content_hash: [9; 32],
        binding: binding(),
    }
}

fn descriptor(epoch: u64, observation: Observation) -> DescriptorObservation {
    DescriptorObservation::new(
        epoch,
        observation.identity,
        observation.generation,
        observation.length,
        observation.modified,
        observation.change,
        observation.content_hash,
    )
    .with_binding(observation.binding)
}

struct Platform {
    observations: VecDeque<Result<DescriptorObservation, ()>>,
    supported: bool,
    post: Result<Postcondition, PlatformFailure<()>>,
    mutations: usize,
    reads: usize,
}

impl SafetyPlatform for Platform {
    type Error = ();

    fn filesystem_supports(&self, _: CertificateAction) -> bool {
        self.supported
    }

    fn observe(&mut self, _: FileId) -> Result<DescriptorObservation, ()> {
        self.reads += 1;
        self.observations.pop_front().unwrap_or(Err(()))
    }

    fn mutate(
        &mut self,
        _: FileId,
        transaction: &ExecutingTransaction,
    ) -> Result<Postcondition, PlatformFailure<()>> {
        self.mutations += 1;
        // The native adapter must revalidate the descriptor at its boundary.
        assert!(transaction.matches(&descriptor(13, observed())));
        self.post
    }
}

#[test]
fn all_defined_critical_transitions_are_exercised() {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/safety-transitions.json")).unwrap();
    let expected: Vec<String> = serde_json::from_value(manifest["public"].clone()).unwrap();
    let mut covered = BTreeSet::new();
    let certificate = Certificate::issue(
        observed(),
        Preconditions {
            action: CertificateAction::Compress,
            expected_content_hash: [9; 32],
            minimum_reclaim_bytes: 1,
        },
    )
    .unwrap();
    let verified = certificate
        .verify_at(
            &Observation {
                epoch: 11,
                ..observed()
            },
            7,
            3,
        )
        .unwrap();
    let cases = [
        "observe_failure",
        "unsupported",
        "mapped",
        "unknown_content",
        "stale_first",
        "first_mismatch",
        "revision_changed",
        "policy_changed",
        "observe_again_failure",
        "stale_second",
        "mapped_second",
        "second_mismatch",
        "commit",
        "abort_unchanged",
        "uncertain",
        "post_length",
        "post_content",
        "post_binding",
    ];
    for name in cases {
        let mut kernel = SafetyKernel::new(
            if name == "revision_changed" { 8 } else { 7 },
            if name == "policy_changed" { 4 } else { 3 },
        );
        let o = observed();
        let mut first = Ok(descriptor(12, o));
        let mut second = Ok(descriptor(13, o));
        let mut post = Ok(Postcondition::new(id(43), 4096, [9; 32], 100).with_binding(binding()));
        match name {
            "observe_failure" => first = Err(()),
            "mapped" => first = Ok(descriptor(12, Observation { generation: 0, ..o })),
            "unknown_content" => {
                first = Ok(descriptor(
                    12,
                    Observation {
                        content_hash: [0; 32],
                        ..o
                    },
                ))
            }
            "stale_first" => first = Ok(descriptor(10, o)),
            "first_mismatch" => {
                first = Ok(descriptor(
                    12,
                    Observation {
                        identity: id(44),
                        ..o
                    },
                ))
            }
            "observe_again_failure" => second = Err(()),
            "stale_second" => second = Ok(descriptor(12, o)),
            "mapped_second" => second = Ok(descriptor(13, Observation { generation: 0, ..o })),
            "second_mismatch" => second = Ok(descriptor(13, Observation { change: None, ..o })),
            "abort_unchanged" => post = Err(PlatformFailure::Unchanged(())),
            "uncertain" => post = Err(PlatformFailure::Uncertain(())),
            "post_length" => {
                post = Ok(Postcondition::new(id(43), 1, [9; 32], 0).with_binding(binding()))
            }
            "post_content" => {
                post = Ok(Postcondition::new(id(43), 4096, [8; 32], 0).with_binding(binding()))
            }
            "post_binding" => post = Ok(Postcondition::new(id(43), 4096, [9; 32], 0)),
            _ => {}
        }
        let mut platform = Platform {
            observations: [first, second].into(),
            supported: name != "unsupported",
            post,
            mutations: 0,
            reads: 0,
        };
        let expected = match name {
            "observe_failure" | "observe_again_failure" | "uncertain" => Err(KernelError::Platform),
            "unsupported" => Err(KernelError::CapabilityUnavailable),
            "mapped" | "mapped_second" => Err(KernelError::MappedForWriting),
            "unknown_content" | "first_mismatch" | "second_mismatch" => {
                Err(KernelError::ObservationMismatch)
            }
            "stale_first" | "stale_second" => Err(KernelError::StaleObservation),
            "revision_changed" => Err(KernelError::RevisionChanged),
            "policy_changed" => Err(KernelError::PolicyChanged),
            "post_length" | "post_content" | "post_binding" => {
                Err(KernelError::PostconditionFailed)
            }
            "abort_unchanged" => Ok(MutationOutcome::Aborted),
            "commit" => Ok(MutationOutcome::Committed {
                reclaimed_bytes: 100,
            }),
            _ => unreachable!(),
        };
        assert_eq!(
            kernel.execute(&verified, id(42), &mut platform),
            expected,
            "{name}"
        );
        let mutated = matches!(
            name,
            "commit"
                | "abort_unchanged"
                | "uncertain"
                | "post_length"
                | "post_content"
                | "post_binding"
        );
        assert_eq!(platform.mutations, usize::from(mutated), "{name}");
        let blocked = matches!(
            name,
            "uncertain" | "post_length" | "post_content" | "post_binding"
        );
        assert_eq!(
            kernel.state(),
            if blocked {
                KernelState::RecoveryRequired
            } else {
                KernelState::Active
            },
            "{name}"
        );
        if blocked {
            let reads = platform.reads;
            assert_eq!(
                kernel.execute(&verified, id(42), &mut platform),
                Err(KernelError::RecoveryRequired)
            );
            assert_eq!(platform.reads, reads);
            covered.insert("blocked".to_string());
        }
        covered.insert(name.to_string());
    }

    let o = observed();
    let record = RecoveryRecord::new(id(42), 4, 4096, o.modified, o.change, [9; 32], [8; 32]);
    let committed = descriptor(
        20,
        Observation {
            identity: id(43),
            generation: 5,
            content_hash: [8; 32],
            ..o
        },
    );
    let bound = record.with_committed_evidence(id(43), 5, binding());
    let mut kernel = SafetyKernel::new(7, 3);
    for (name, record, live, decision, state) in [
        (
            "recover_unbound",
            record,
            committed,
            RecoveryDecision::Manual,
            KernelState::RecoveryRequired,
        ),
        (
            "recover_unknown",
            bound,
            descriptor(
                20,
                Observation {
                    identity: id(99),
                    ..o
                },
            ),
            RecoveryDecision::Manual,
            KernelState::RecoveryRequired,
        ),
        (
            "recover_committed",
            bound,
            committed,
            RecoveryDecision::Committed,
            KernelState::Active,
        ),
        (
            "recover_original",
            record,
            descriptor(20, o),
            RecoveryDecision::Aborted,
            KernelState::Active,
        ),
    ] {
        assert_eq!(kernel.recover(record, live), decision, "{name}");
        assert_eq!(kernel.state(), state, "{name}");
        covered.insert(name.to_string());
    }
    let expected_set: BTreeSet<_> = expected.iter().cloned().collect();
    assert_eq!(expected.len(), expected_set.len(), "duplicate transition");
    assert_eq!(covered, expected_set);
    eprintln!(
        "critical transition coverage: {}/{}",
        covered.len(),
        expected.len()
    );
}
