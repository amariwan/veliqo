use super::*;
use crate::certificate::{Certificate, Observation, Preconditions};
use proptest::prelude::*;

fn observation(epoch: u64) -> Observation {
    Observation {
        generation: 4,
        binding: crate::certificate::SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: crate::certificate::Durability::Synchronized,
        },
        epoch,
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

fn certificate() -> Certificate {
    let observation = observation(10);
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

fn live(epoch: u64) -> DescriptorObservation {
    let observation = observation(10);
    DescriptorObservation::new(
        epoch,
        observation.identity,
        4,
        observation.length,
        observation.modified,
        observation.change,
        observation.content_hash,
    )
    .with_binding(crate::certificate::SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: crate::certificate::Durability::Synchronized,
    })
}

fn verified<'a>(certificate: &'a Certificate) -> VerifiedCertificate<'a> {
    certificate.verify_at(&observation(11), 7, 3).unwrap()
}

fn committed_post() -> Postcondition {
    Postcondition::new(
        FileId {
            volume: 1,
            file: 43,
        },
        4096,
        [9; 32],
        2048,
    )
    .with_binding(crate::certificate::SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: crate::certificate::Durability::Synchronized,
    })
}

struct ModelPlatform {
    observe: Vec<Result<DescriptorObservation, ()>>,
    mutate: Result<Postcondition, PlatformFailure<()>>,
    supports: bool,
    mutations: u64,
    observations: u64,
}

impl ModelPlatform {
    fn new(observe: Vec<Result<DescriptorObservation, ()>>) -> Self {
        Self {
            observe,
            mutate: Ok(committed_post()),
            supports: true,
            mutations: 0,
            observations: 0,
        }
    }
}

impl SafetyPlatform for ModelPlatform {
    type Error = ();

    fn filesystem_supports(&self, _action: CertificateAction) -> bool {
        self.supports
    }

    fn observe(&mut self, _target: FileId) -> Result<DescriptorObservation, ()> {
        self.observations += 1;
        if self.observe.is_empty() {
            return Err(());
        }
        self.observe.remove(0)
    }

    fn mutate(
        &mut self,
        _target: FileId,
        _transaction: &ExecutingTransaction,
    ) -> Result<Postcondition, PlatformFailure<()>> {
        self.mutations += 1;
        self.mutate
    }
}

#[test]
fn native_revalidation_requires_every_bound_field() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let permit = kernel.authorize(&verified, live(12), true).unwrap();
    let transaction = kernel.begin(permit, live(13)).unwrap();
    let original = live(14);
    assert!(transaction.matches(&original));
    let mut changed = Vec::new();
    macro_rules! field {
        ($field:ident, $value:expr) => {{
            let mut candidate = original;
            candidate.$field = $value;
            changed.push(candidate);
        }};
    }
    field!(
        identity,
        FileId {
            volume: 2,
            file: 42
        }
    );
    field!(generation, 5);
    field!(generation, 0);
    field!(length, 4095);
    field!(modified, None);
    field!(change, None);
    field!(content_hash, [8; 32]);
    field!(
        binding,
        SafetyBinding {
            metadata_hash: [1; 32],
            ..original.binding
        }
    );
    field!(
        binding,
        SafetyBinding {
            filesystem_hash: [1; 32],
            ..original.binding
        }
    );
    field!(
        binding,
        SafetyBinding {
            durability: crate::certificate::Durability::Barrier,
            ..original.binding
        }
    );
    for candidate in changed {
        assert!(!transaction.matches(&candidate), "accepted {candidate:?}");
    }
}

#[test]
fn replay_window_boundaries_and_out_of_order_consumption() {
    let mut kernel = SafetyKernel::new(7, 3);
    let base = kernel.watermark;
    assert!(!kernel.is_consumed(base));
    assert!(!kernel.is_consumed(base + REPLAY_WINDOW));
    assert_eq!(
        kernel.consume(base + REPLAY_WINDOW),
        Err(KernelError::ReplayWindowExhausted)
    );
    kernel.consume(base + 2).unwrap();
    assert!(kernel.is_consumed(base + 2));
    assert!(!kernel.is_consumed(base + 1));
    kernel.consume(base).unwrap();
    assert!(kernel.is_consumed(base));
    assert!(!kernel.is_consumed(base + 1));
    kernel.consume(base + 1).unwrap();
    assert!(kernel.is_consumed(base + 2));
    assert_eq!(kernel.watermark, base + 3);
    kernel.consume(base + 5).unwrap();
    assert!(kernel.is_consumed(base + 5));
    assert!(!kernel.is_consumed(base + 4));
}

#[test]
fn all_defined_permit_transitions_are_exercised() {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../tests/fixtures/safety-transitions.json")).unwrap();
    let expected: std::collections::BTreeSet<String> =
        serde_json::from_value(manifest["permits"].clone()).unwrap();
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut covered = std::collections::BTreeSet::new();
    for name in [
        "begin_blocked",
        "permit_foreign",
        "permit_invalidated",
        "permit_consumed",
        "permit_stale",
        "permit_mapped",
        "permit_mismatch",
        "replay_exhausted",
        "permit_counter_exhausted",
        "commit_foreign",
    ] {
        let mut kernel = SafetyKernel::with_id(1, 7, 3);
        if name == "permit_counter_exhausted" {
            kernel.next_permit = u64::MAX;
            assert_eq!(
                kernel.authorize(&verified, live(12), true).unwrap_err(),
                KernelError::Invalidated
            );
        } else {
            let mut permit = kernel.authorize(&verified, live(12), true).unwrap();
            if name == "commit_foreign" {
                let transaction = kernel.begin(permit, live(13)).unwrap();
                let mut other = SafetyKernel::with_id(2, 7, 3);
                assert_eq!(
                    other.commit(transaction, committed_post()),
                    Err(KernelError::TransactionInvalid)
                );
            } else {
                let mut descriptor = live(13);
                let expected_error = match name {
                    "begin_blocked" => {
                        kernel.require_recovery();
                        KernelError::RecoveryRequired
                    }
                    "permit_foreign" => {
                        permit.kernel = 2;
                        KernelError::PermitExpired
                    }
                    "permit_invalidated" => {
                        kernel.invalidate();
                        KernelError::PermitExpired
                    }
                    "permit_consumed" => {
                        kernel.consume(permit.id).unwrap();
                        KernelError::PermitConsumed
                    }
                    "permit_stale" => {
                        descriptor = live(12);
                        KernelError::StaleObservation
                    }
                    "permit_mapped" => {
                        descriptor.generation = 0;
                        KernelError::MappedForWriting
                    }
                    "permit_mismatch" => {
                        descriptor.length += 1;
                        KernelError::ObservationMismatch
                    }
                    "replay_exhausted" => {
                        permit.id = kernel.watermark + REPLAY_WINDOW;
                        KernelError::ReplayWindowExhausted
                    }
                    _ => unreachable!(),
                };
                assert_eq!(
                    kernel.begin(permit, descriptor).unwrap_err(),
                    expected_error,
                    "{name}"
                );
            }
        }
        covered.insert(name.to_owned());
    }
    assert_eq!(covered, expected);
    eprintln!("critical permit transitions: {}", covered.len());
}

#[test]
fn kernel_identity_mixes_overlapping_counter_and_pid() {
    #[cfg(not(kani))]
    {
        assert_eq!(kernel_id(1, 3, 1), (1u128 << 64) | 2);
        assert_ne!(kernel_id(1, 3, 1), kernel_id(1, 2, 1));
        assert_ne!(kernel_id(1, 3, 1), kernel_id(2, 3, 1));
    }
}

#[test]
fn a_verified_certificate_executes_once() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut platform = ModelPlatform::new(vec![Ok(live(12)), Ok(live(13))]);
    assert_eq!(
        kernel.execute(&verified, observation(10).identity, &mut platform),
        Ok(MutationOutcome::Committed {
            reclaimed_bytes: 2048
        })
    );
    assert_eq!(platform.mutations, 1);
    assert_eq!(platform.observations, 2);
}

#[test]
fn a_replayed_observation_is_refused() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut first = ModelPlatform::new(vec![Ok(live(12)), Ok(live(13))]);
    kernel
        .execute(&verified, observation(10).identity, &mut first)
        .unwrap();
    let mut replay = ModelPlatform::new(vec![Ok(live(12)), Ok(live(13))]);
    assert_eq!(
        kernel.execute(&verified, observation(10).identity, &mut replay),
        Err(KernelError::StaleObservation)
    );
    assert_eq!(replay.mutations, 0);
}

#[test]
fn a_changed_descriptor_between_authorization_and_mutation_stops_execution() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut platform = ModelPlatform::new(vec![Ok(live(12)), Ok(live(14))]);
    platform.observe[1] = Ok(DescriptorObservation {
        length: 1,
        ..live(14)
    });
    assert_eq!(
        kernel.execute(&verified, observation(10).identity, &mut platform),
        Err(KernelError::ObservationMismatch)
    );
    assert_eq!(platform.mutations, 0);
}

#[test]
fn invalidation_retires_outstanding_authority() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let permit = kernel
        .authorize(&verified, live(12), true)
        .expect("authorized");
    kernel.invalidate();
    assert_eq!(
        kernel.begin(permit, live(13)).unwrap_err(),
        KernelError::PermitExpired
    );
}

#[test]
fn rebinding_to_new_revisions_invalidates_old_permits() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let permit = kernel
        .authorize(&verified, live(12), true)
        .expect("authorized");
    kernel.rebind(8, 3);
    assert_eq!(
        kernel.begin(permit, live(13)).unwrap_err(),
        KernelError::PermitExpired
    );
    assert_eq!(kernel.index_revision(), 8);
}

#[test]
fn a_moved_revision_or_policy_refuses_authorization() {
    let certificate = certificate();
    let verified = verified(&certificate);
    for (index, policy, error) in [
        (8, 3, KernelError::RevisionChanged),
        (7, 4, KernelError::PolicyChanged),
    ] {
        let mut kernel = SafetyKernel::new(index, policy);
        assert_eq!(
            kernel.authorize(&verified, live(12), true).unwrap_err(),
            error
        );
    }
}

#[test]
fn unsupported_or_mapped_or_unknown_content_is_refused() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    assert_eq!(
        kernel.authorize(&verified, live(12), false).unwrap_err(),
        KernelError::CapabilityUnavailable
    );
    assert_eq!(
        kernel
            .authorize(
                &verified,
                DescriptorObservation {
                    generation: 0,
                    ..live(12)
                },
                true
            )
            .unwrap_err(),
        KernelError::MappedForWriting
    );
    assert_eq!(
        kernel
            .authorize(
                &verified,
                DescriptorObservation {
                    content_hash: [0; 32],
                    ..live(12)
                },
                true
            )
            .unwrap_err(),
        KernelError::ObservationMismatch
    );
}

#[test]
fn a_failed_postcondition_blocks_until_recovery_resolves() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut platform = ModelPlatform::new(vec![Ok(live(12)), Ok(live(13))]);
    platform.mutate = Ok(Postcondition::new(
        FileId {
            volume: 1,
            file: 43,
        },
        4095,
        [9; 32],
        2048,
    )
    .with_binding(crate::certificate::SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: crate::certificate::Durability::Synchronized,
    }));
    assert_eq!(
        kernel.execute(&verified, observation(10).identity, &mut platform),
        Err(KernelError::PostconditionFailed)
    );
    assert_eq!(kernel.state(), KernelState::RecoveryRequired);
    let mut blocked = ModelPlatform::new(vec![Ok(live(14)), Ok(live(15))]);
    assert_eq!(
        kernel.execute(&verified, observation(10).identity, &mut blocked),
        Err(KernelError::RecoveryRequired)
    );
    let record = RecoveryRecord::new(
        observation(10).identity,
        4,
        4096,
        Some((100, 0)),
        Some((101, 0)),
        [9; 32],
        [9; 32],
    )
    .with_committed_evidence(
        FileId {
            volume: 1,
            file: 43,
        },
        4,
        live(16).binding,
    );
    assert_eq!(
        kernel.recover(
            record,
            DescriptorObservation {
                identity: FileId {
                    volume: 1,
                    file: 43
                },
                ..live(16)
            }
        ),
        RecoveryDecision::Committed
    );
    assert_eq!(kernel.state(), KernelState::Active);
}

#[test]
fn a_platform_failure_aborts_and_burns_the_permit() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut platform = ModelPlatform::new(vec![Ok(live(12)), Ok(live(13))]);
    platform.mutate = Err(PlatformFailure::Unchanged(()));
    assert_eq!(
        kernel.execute(&verified, observation(10).identity, &mut platform),
        Ok(MutationOutcome::Aborted)
    );
    // The observation watermark advanced, so the same evidence cannot be
    // replayed even though the mutation did not happen.
    let mut retry = ModelPlatform::new(vec![Ok(live(12)), Ok(live(13))]);
    assert_eq!(
        kernel.execute(&verified, observation(10).identity, &mut retry),
        Err(KernelError::StaleObservation)
    );
}

#[test]
fn recovery_is_idempotent_and_fail_closed() {
    let original = observation(10);
    let record = RecoveryRecord::new(
        original.identity,
        4,
        4096,
        Some((100, 0)),
        Some((101, 0)),
        [9; 32],
        [8; 32],
    );
    let mut kernel = SafetyKernel::new(7, 3);
    for _ in 0..3 {
        assert_eq!(kernel.recover(record, live(20)), RecoveryDecision::Aborted);
    }
    let unknown = DescriptorObservation {
        identity: FileId {
            volume: 1,
            file: 99,
        },
        length: 1,
        content_hash: [1; 32],
        ..live(21)
    };
    for _ in 0..3 {
        assert_eq!(kernel.recover(record, unknown), RecoveryDecision::Manual);
        assert_eq!(kernel.state(), KernelState::RecoveryRequired);
    }
}

#[test]
fn a_restarted_kernel_cannot_reuse_old_permits() {
    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    let permit = kernel.authorize(&verified, live(12), true).unwrap();
    let mut resumed = SafetyKernel::resume(7, 3, 12, 1);
    assert_ne!(resumed.id(), kernel.id());
    assert_eq!(
        resumed.begin(permit, live(13)).unwrap_err(),
        KernelError::PermitExpired
    );
    kernel.invalidate();
}

#[test]
fn every_error_has_a_distinct_explanation() {
    let errors = [
        KernelError::RecoveryRequired,
        KernelError::Invalidated,
        KernelError::StaleObservation,
        KernelError::ObservationMismatch,
        KernelError::MappedForWriting,
        KernelError::RevisionChanged,
        KernelError::PolicyChanged,
        KernelError::CapabilityUnavailable,
        KernelError::PermitConsumed,
        KernelError::ReplayWindowExhausted,
        KernelError::PermitExpired,
        KernelError::TransactionInvalid,
        KernelError::PostconditionFailed,
        KernelError::Platform,
    ];
    let messages: Vec<_> = errors.iter().map(ToString::to_string).collect();
    for message in &messages {
        assert!(!message.is_empty());
    }
    let unique: std::collections::HashSet<_> = messages.iter().collect();
    assert_eq!(unique.len(), messages.len());
}

proptest! {
    /// Replaying any sequence of operations can never produce two commits
    /// from one authorization, and a failed postcondition never commits.
    #[test]
    fn execution_sequences_respect_single_use_and_postconditions(
        deltas in prop::collection::vec(1u64..4, 2..6),
        post_length_delta in -1i64..2,
        fail_mutation in any::<bool>(),
    ) {
        let certificate = certificate();
        let verified = verified(&certificate);
        let mut kernel = SafetyKernel::new(7, 3);
        let mut epoch = 12;
        let mut observes: Vec<_> = deltas
            .into_iter()
            .map(|delta| {
                epoch += delta;
                Ok(live(epoch))
            })
            .collect();
        let mut platform = ModelPlatform::new(observes.clone());
        platform.mutate = if fail_mutation {
            Err(PlatformFailure::Unchanged(()))
        } else {
            Ok(Postcondition::new(
                FileId { volume: 1, file: 43 },
                (4096i64 + post_length_delta).max(0) as u64,
                [9; 32],
                1,
            ).with_binding(crate::certificate::SafetyBinding { metadata_hash: [2; 32], filesystem_hash: [3; 32], durability: crate::certificate::Durability::Synchronized }))
        };
        let result = kernel.execute(&verified, observation(10).identity, &mut platform);
        observes.clear();
        match result {
            Ok(MutationOutcome::Committed { .. }) => {
                prop_assert!(!fail_mutation);
                prop_assert_eq!(post_length_delta, 0);
                prop_assert_eq!(platform.mutations, 1);
                prop_assert_eq!(kernel.state(), KernelState::Active);
            }
            Ok(MutationOutcome::Aborted) => {
                prop_assert!(fail_mutation);
                prop_assert_eq!(platform.mutations, 1);
            }
            Err(error) => {
                prop_assert!(
                    matches!(
                        error,
                        KernelError::StaleObservation
                            | KernelError::PostconditionFailed
                            | KernelError::Platform
                    ),
                    "{error:?}"
                );
                prop_assert!(post_length_delta != 0 || fail_mutation);
            }
        }
    }
}

#[test]
fn a_journal_operation_maps_to_recovery_evidence() {
    use crate::{JournalAction, JournalIdentity, JournalOperation, JournalOutcome};
    let identity = JournalIdentity {
        dev: 1,
        ino: 42,
        size: 4096,
        ctime_sec: 101,
        ctime_nsec: 0,
        mtime_sec: 100,
        mtime_nsec: 0,
        generation: 4,
    };
    let operation = JournalOperation {
        action: JournalAction::Compress,
        target: "/tmp/file".into(),
        source: None,
        bytes: 4096,
        outcome: JournalOutcome::Started,
        identity: Some(identity),
        content_hash: Some("09".repeat(32)),
    };
    let record = RecoveryRecord::from_journal(&operation, [9; 32]).unwrap();
    assert!(record.is_original(&live(20)));
    assert!(!record.is_original(&DescriptorObservation {
        identity: FileId {
            volume: 1,
            file: 43
        },
        ..live(20)
    }));

    // Older or failed records lack the evidence and can never prove
    // completion.
    let mut missing_identity = operation.clone();
    missing_identity.identity = None;
    assert_eq!(
        RecoveryRecord::from_journal(&missing_identity, [9; 32]),
        None
    );
    let mut missing_hash = operation;
    missing_hash.content_hash = None;
    assert_eq!(RecoveryRecord::from_journal(&missing_hash, [9; 32]), None);

    assert_eq!(decode_digest("09"), None);
    assert_eq!(decode_digest(&"zz".repeat(32)), None);
    assert_eq!(decode_digest(&"09".repeat(32)), Some([9; 32]));

    // Only evidence-backed decisions settle the journal operation.
    assert_eq!(
        RecoveryDecision::Committed.op_state(),
        crate::OpState::Completed
    );
    assert_eq!(RecoveryDecision::Aborted.op_state(), crate::OpState::Failed);
    assert_eq!(RecoveryDecision::Manual.op_state(), crate::OpState::Running);
    assert_eq!(
        RecoveryDecision::Committed.journal_outcome(),
        Some(crate::JournalOutcome::Completed)
    );
    assert_eq!(
        RecoveryDecision::Aborted.journal_outcome(),
        Some(crate::JournalOutcome::Failed)
    );
    assert_eq!(RecoveryDecision::Manual.journal_outcome(), None);
}

/// Deterministic, seeded exploration of the kernel state machine.
///
/// Every action drives the production methods; the check after each one
/// is an invariant, not a replay of the action. The seed makes failures
/// reproducible.
#[test]
fn a_million_deterministic_actions_preserve_the_kernel_invariants() {
    struct LivePlatform {
        base: Observation,
        epoch: u64,
        post: Postcondition,
        fail: bool,
        mutations: u64,
    }
    impl SafetyPlatform for LivePlatform {
        type Error = ();
        fn filesystem_supports(&self, _action: CertificateAction) -> bool {
            true
        }
        fn observe(&mut self, _target: FileId) -> Result<DescriptorObservation, ()> {
            self.epoch += 1;
            Ok(DescriptorObservation::new(
                self.epoch,
                self.base.identity,
                4,
                self.base.length,
                self.base.modified,
                self.base.change,
                self.base.content_hash,
            )
            .with_binding(crate::certificate::SafetyBinding {
                metadata_hash: [2; 32],
                filesystem_hash: [3; 32],
                durability: crate::certificate::Durability::Synchronized,
            }))
        }
        fn mutate(
            &mut self,
            _target: FileId,
            _transaction: &ExecutingTransaction,
        ) -> Result<Postcondition, PlatformFailure<()>> {
            self.mutations += 1;
            if self.fail {
                Err(PlatformFailure::Uncertain(()))
            } else {
                Ok(self.post)
            }
        }
    }

    let certificate = certificate();
    let verified = verified(&certificate);
    let base = observation(10);
    let record = RecoveryRecord::new(
        base.identity,
        4,
        4096,
        base.modified,
        base.change,
        base.content_hash,
        base.content_hash,
    )
    .with_committed_evidence(
        FileId {
            volume: 1,
            file: 43,
        },
        5,
        live(16).binding,
    );
    let live_at = |epoch: u64, file: u128, length: u64, content: [u8; 32], generation: u32| {
        DescriptorObservation::new(
            epoch,
            FileId { volume: 1, file },
            generation,
            length,
            Some((100, 0)),
            Some((101, 0)),
            content,
        )
        .with_binding(crate::certificate::SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: crate::certificate::Durability::Synchronized,
        })
    };

    let mut kernel = SafetyKernel::new(7, 3);
    let mut held: Option<ExecutionPermit> = None;
    let mut platform = LivePlatform {
        base,
        epoch: kernel.highest_epoch,
        post: Postcondition::new(
            FileId {
                volume: 1,
                file: 43,
            },
            4096,
            [9; 32],
            2048,
        )
        .with_binding(crate::certificate::SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: crate::certificate::Durability::Synchronized,
        }),
        fail: false,
        mutations: 0,
    };
    let mut random = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        random
    };
    let mut watermark = kernel.watermark;
    let mut permits = kernel.next_permit;
    let mut invalidation = kernel.invalidation_epoch;

    let steps = std::env::var("VELIQO_SAFETY_TRANSITIONS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1_000_000);
    for step in 0..steps {
        match next() % 9 {
            0 => {
                // A fresh observation sometimes, a stale one sometimes.
                let epoch = kernel
                    .highest_epoch
                    .saturating_add(next() % 2)
                    .saturating_add(1);
                if held.is_none()
                    && let Ok(permit) =
                        kernel.authorize(&verified, live_at(epoch, 42, 4096, [9; 32], 4), true)
                {
                    held = Some(permit);
                }
            }
            1 => {
                if let Some(permit) = held.take() {
                    let id = permit.id();
                    let result = kernel.begin(
                        permit,
                        live_at(kernel.highest_epoch + 1, 42, 4096, [9; 32], 4),
                    );
                    match result {
                        Ok(_transaction) => {
                            assert!(kernel.is_consumed(id));
                        }
                        Err(
                            KernelError::PermitExpired
                            | KernelError::StaleObservation
                            | KernelError::RecoveryRequired
                            | KernelError::ReplayWindowExhausted,
                        ) => {
                            assert!(!kernel.is_consumed(id));
                        }
                        Err(error) => panic!("step {step}: unexpected begin error {error:?}"),
                    }
                }
            }
            2 => kernel.invalidate(),
            3 => {
                let (index, policy) = if kernel.index_revision() == 7 {
                    (8, 3)
                } else {
                    (7, 3)
                };
                let before = kernel.invalidation_epoch;
                kernel.rebind(index, policy);
                assert!(kernel.invalidation_epoch > before);
            }
            4 => {
                platform.epoch = kernel.highest_epoch;
                platform.fail = next() % 2 == 0;
                let was_recovery = kernel.state() == KernelState::RecoveryRequired;
                let mutations = platform.mutations;
                let result = kernel.execute(&verified, base.identity, &mut platform);
                if was_recovery {
                    assert_eq!(result, Err(KernelError::RecoveryRequired));
                    assert_eq!(platform.mutations, mutations);
                }
                match result {
                    Ok(MutationOutcome::Committed { .. }) => {
                        assert!(!platform.fail);
                        assert_eq!(platform.mutations, mutations + 1);
                    }
                    Ok(MutationOutcome::Aborted) => {
                        assert!(platform.fail || platform.mutations == mutations);
                    }
                    Err(KernelError::Platform) => {
                        assert!(platform.fail);
                        assert_eq!(kernel.state(), KernelState::RecoveryRequired);
                    }
                    Err(_) => {}
                }
            }
            5 => {
                let decision = kernel.recover(
                    record,
                    live_at(kernel.highest_epoch + 1, 42, 4096, [9; 32], 4),
                );
                assert_eq!(decision, RecoveryDecision::Aborted);
                assert_eq!(kernel.state(), KernelState::Active);
            }
            6 => {
                let decision = kernel.recover(
                    record,
                    live_at(kernel.highest_epoch + 1, 43, 4096, [9; 32], 5),
                );
                assert_eq!(decision, RecoveryDecision::Committed);
                assert_eq!(kernel.state(), KernelState::Active);
            }
            7 => {
                let decision =
                    kernel.recover(record, live_at(kernel.highest_epoch + 1, 99, 1, [1; 32], 6));
                assert_eq!(decision, RecoveryDecision::Manual);
                assert_eq!(kernel.state(), KernelState::RecoveryRequired);
            }
            _ => held = None,
        }

        assert!(kernel.watermark >= watermark, "step {step}");
        assert!(kernel.next_permit >= permits, "step {step}");
        assert!(kernel.invalidation_epoch >= invalidation, "step {step}");
        watermark = kernel.watermark;
        permits = kernel.next_permit;
        invalidation = kernel.invalidation_epoch;
        if let Some(permit) = &held {
            assert!(!kernel.is_consumed(permit.id()), "step {step}");
        }
    }
}

#[test]
fn authorization_and_begin_reject_each_changed_descriptor_field() {
    type DescriptorChange<'a> = (&'a str, &'a mut dyn FnMut(&mut DescriptorObservation));
    let certificate = certificate();
    let verified = verified(&certificate);
    let changes: [DescriptorChange<'_>; 9] = [
        ("identity", &mut |o| o.identity.file += 1),
        ("generation", &mut |o| o.generation += 1),
        ("metadata", &mut |o| o.binding.metadata_hash = [7; 32]),
        ("filesystem", &mut |o| o.binding.filesystem_hash = [7; 32]),
        ("durability", &mut |o| {
            o.binding.durability = crate::certificate::Durability::Barrier
        }),
        ("length", &mut |o| o.length += 1),
        ("modified", &mut |o| o.modified = Some((0, 0))),
        ("change", &mut |o| o.change = None),
        ("content", &mut |o| o.content_hash = [8; 32]),
    ];
    for (name, change) in changes {
        let mut kernel = SafetyKernel::new(7, 3);
        let mut observed = live(12);
        change(&mut observed);
        assert_eq!(
            kernel.authorize(&verified, observed, true).unwrap_err(),
            KernelError::ObservationMismatch,
            "authorize accepted a changed {name}"
        );
    }
    let begin_changes: [DescriptorChange<'_>; 9] = [
        ("identity", &mut |o| o.identity.file += 1),
        ("generation", &mut |o| o.generation += 1),
        ("metadata", &mut |o| o.binding.metadata_hash = [7; 32]),
        ("filesystem", &mut |o| o.binding.filesystem_hash = [7; 32]),
        ("durability", &mut |o| {
            o.binding.durability = crate::certificate::Durability::Barrier
        }),
        ("length", &mut |o| o.length += 1),
        ("modified", &mut |o| o.modified = Some((0, 0))),
        ("change", &mut |o| o.change = None),
        ("content", &mut |o| o.content_hash = [8; 32]),
    ];
    for (name, change) in begin_changes {
        let mut kernel = SafetyKernel::new(7, 3);
        let permit = kernel.authorize(&verified, live(12), true).unwrap();
        let mut observed = live(13);
        change(&mut observed);
        assert_eq!(
            kernel.begin(permit, observed).unwrap_err(),
            KernelError::ObservationMismatch,
            "begin accepted a changed {name}"
        );
    }
}

#[test]
fn rebinding_only_invalidates_when_a_revision_actually_moves() {
    let mut kernel = SafetyKernel::new(7, 3);
    kernel.rebind(7, 3);
    assert_eq!(kernel.invalidation_epoch, 0);
    kernel.rebind(7, 4);
    assert_eq!(kernel.invalidation_epoch, 1);
    kernel.rebind(8, 4);
    assert_eq!(kernel.invalidation_epoch, 2);
}

#[test]
fn out_of_order_consumption_advances_only_the_contiguous_prefix() {
    let mut kernel = SafetyKernel::new(7, 3);
    kernel.consume(2).unwrap();
    assert_eq!(kernel.watermark, 0);
    assert!(kernel.is_consumed(2));
    assert!(!kernel.is_consumed(1));
    kernel.consume(1).unwrap();
    assert_eq!(kernel.watermark, 0);
    kernel.consume(0).unwrap();
    assert_eq!(kernel.watermark, 3);
    assert!(kernel.is_consumed(0) && kernel.is_consumed(1) && kernel.is_consumed(2));
    assert!(!kernel.is_consumed(3));
}

#[test]
fn accessors_report_exactly_what_was_recorded() {
    let descriptor = DescriptorObservation::new(
        5,
        FileId { volume: 2, file: 7 },
        3,
        99,
        Some((1, 2)),
        Some((3, 4)),
        [5; 32],
    )
    .with_binding(crate::certificate::SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: crate::certificate::Durability::Synchronized,
    });
    assert_eq!(descriptor.epoch(), 5);
    assert_eq!(descriptor.identity(), FileId { volume: 2, file: 7 });
    assert_eq!(descriptor.generation(), 3);
    assert_eq!(descriptor.length(), 99);
    assert_eq!(descriptor.modified(), Some((1, 2)));
    assert_eq!(descriptor.change(), Some((3, 4)));
    assert_eq!(descriptor.content_hash(), [5; 32]);

    let post = Postcondition::new(FileId { volume: 1, file: 9 }, 77, [6; 32], 1234).with_binding(
        crate::certificate::SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: crate::certificate::Durability::Synchronized,
        },
    );
    assert_eq!(post.identity(), FileId { volume: 1, file: 9 });
    assert_eq!(post.length(), 77);
    assert_eq!(post.content_hash(), [6; 32]);
    assert_eq!(post.reclaimed_bytes(), 1234);

    let certificate = certificate();
    let verified = verified(&certificate);
    let mut kernel = SafetyKernel::new(7, 3);
    assert_eq!(kernel.index_revision(), 7);
    assert_eq!(kernel.policy_revision(), 3);
    let permit = kernel.authorize(&verified, live(12), true).unwrap();
    assert_eq!(permit.action(), CertificateAction::Compress);
    assert_eq!(permit.plan_id(), 0xabc);
    assert_eq!(permit.id(), 0);
    let transaction = kernel.begin(permit, live(13)).unwrap();
    assert_eq!(transaction.action(), CertificateAction::Compress);
    assert_eq!(transaction.plan_id(), 0xabc);
    assert_eq!(transaction.permit(), 0);
    assert_eq!(transaction.identity(), live(12).identity);
    assert_eq!(transaction.minimum_reclaim_bytes(), 512);

    // Pin a non-zero permit id: a `Default::default()` mutant of the
    // accessor would otherwise survive because the first id is zero.
    let mut platform = ModelPlatform::new(vec![Ok(live(14)), Ok(live(15))]);
    kernel
        .execute(&verified, observation(10).identity, &mut platform)
        .unwrap();
    let permit = kernel.authorize(&verified, live(16), true).unwrap();
    assert_eq!(permit.id(), 2);
    let transaction = kernel.begin(permit, live(17)).unwrap();
    assert_eq!(transaction.permit(), 2);
}

#[test]
fn digest_decoding_uses_the_full_byte_value() {
    assert_eq!(decode_digest(&"ff".repeat(32)), Some([255; 32]));
    assert_eq!(decode_digest(&"80".repeat(32)), Some([128; 32]));
}
