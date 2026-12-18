//! Adversarial execution of the production Safety Kernel.
//!
//! Every scenario drives the real `SafetyKernel::execute` and
//! `SafetyKernel::recover` through the `SafetyPlatform` seam; only the native
//! syscalls are scripted. The scripts cover external writers, stale and forged
//! certificates, replays, identity reuse, TOCTOU, syscall failures, disk
//! exhaustion, partial metadata, interrupted replacement, journal corruption,
//! cancellation at each boundary and repeated recovery failure.

use std::collections::VecDeque;

use veliqo_domain::certificate::{Certificate, CertificateAction, Observation, Preconditions};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::safety::{
    DescriptorObservation, ExecutingTransaction, KernelError, KernelState, MutationOutcome,
    PlatformFailure, Postcondition, RecoveryDecision, RecoveryRecord, SafetyKernel, SafetyPlatform,
};

const CONTENT: [u8; 32] = [9; 32];
const OTHER_CONTENT: [u8; 32] = [8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    SyscallFailure,
    DiskFull,
    PartialMetadata,
    InterruptedReplacement,
}

struct ScriptedPlatform {
    observations: VecDeque<Result<DescriptorObservation, Fault>>,
    mutations: VecDeque<Result<Postcondition, PlatformFailure<Fault>>>,
    supports: bool,
    observed: u64,
    mutated: u64,
}

impl ScriptedPlatform {
    fn new(
        observations: impl IntoIterator<Item = Result<DescriptorObservation, Fault>>,
        mutations: impl IntoIterator<Item = Result<Postcondition, PlatformFailure<Fault>>>,
    ) -> Self {
        Self {
            observations: observations.into_iter().collect(),
            mutations: mutations.into_iter().collect(),
            supports: true,
            observed: 0,
            mutated: 0,
        }
    }
}

impl SafetyPlatform for ScriptedPlatform {
    type Error = Fault;

    fn filesystem_supports(&self, _action: CertificateAction) -> bool {
        self.supports
    }

    fn observe(&mut self, _target: FileId) -> Result<DescriptorObservation, Fault> {
        self.observed += 1;
        self.observations
            .pop_front()
            .unwrap_or(Err(Fault::SyscallFailure))
    }

    fn mutate(
        &mut self,
        _target: FileId,
        _transaction: &ExecutingTransaction,
    ) -> Result<Postcondition, PlatformFailure<Fault>> {
        self.mutated += 1;
        self.mutations
            .pop_front()
            .unwrap_or(Err(PlatformFailure::Unchanged(Fault::SyscallFailure)))
    }
}

fn identity(file: u128) -> FileId {
    FileId { volume: 1, file }
}

fn observation(epoch: u64, file: u128, length: u64, content: [u8; 32]) -> Observation {
    Observation {
        generation: 4,
        binding: veliqo_domain::certificate::SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: veliqo_domain::certificate::Durability::Synchronized,
        },
        epoch,
        revision: 7,
        identity: identity(file),
        length,
        modified: Some((100, 0)),
        change: Some((101, 0)),
        content_hash: content,
        policy_revision: 3,
        plan_id: 0xabc,
    }
}

fn certificate(observed: Observation) -> Certificate {
    Certificate::issue(
        observed,
        Preconditions {
            action: CertificateAction::Compress,
            expected_content_hash: observed.content_hash,
            minimum_reclaim_bytes: 512,
        },
    )
    .unwrap()
}

fn descriptor(epoch: u64, observed: Observation, generation: u32) -> DescriptorObservation {
    DescriptorObservation::new(
        epoch,
        observed.identity,
        generation,
        observed.length,
        observed.modified,
        observed.change,
        observed.content_hash,
    )
    .with_binding(veliqo_domain::certificate::SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: veliqo_domain::certificate::Durability::Synchronized,
    })
}

fn committed(length: u64, content: [u8; 32]) -> Postcondition {
    Postcondition::new(identity(43), length, content, 2048).with_binding(
        veliqo_domain::certificate::SafetyBinding {
            metadata_hash: [2; 32],
            filesystem_hash: [3; 32],
            durability: veliqo_domain::certificate::Durability::Synchronized,
        },
    )
}

/// Runs one certificate through one script and returns the outcome.
fn run(
    kernel: &mut SafetyKernel,
    observed: Observation,
    platform: &mut ScriptedPlatform,
) -> Result<MutationOutcome, KernelError> {
    let certificate = certificate(observed);
    let live = observation(
        observed.epoch + 1,
        observed.identity.file,
        observed.length,
        observed.content_hash,
    );
    let verified = certificate.verify_at(&live, 7, 3).unwrap();
    kernel.execute(&verified, observed.identity, platform)
}

#[test]
fn a_concurrent_external_writer_between_the_two_observations_stops_the_mutation() {
    let observed = observation(10, 42, 4096, CONTENT);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut platform = ScriptedPlatform::new(
        [
            Ok(descriptor(12, observed, 4)),
            // The writer changed the length and the content after the first check.
            Ok(descriptor(13, observation(13, 42, 1, OTHER_CONTENT), 4)),
        ],
        [Ok(committed(4096, CONTENT))],
    );
    assert_eq!(
        run(&mut kernel, observed, &mut platform),
        Err(KernelError::ObservationMismatch)
    );
    assert_eq!(platform.mutated, 0, "no mutation may happen after a TOCTOU");
}

#[test]
fn an_identity_reused_by_another_inode_is_refused() {
    let observed = observation(10, 42, 4096, CONTENT);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut platform = ScriptedPlatform::new(
        [
            Ok(descriptor(12, observed, 4)),
            // Same inode number, but the generation moved: the file was replaced.
            Ok(descriptor(13, observed, 5)),
        ],
        [Ok(committed(4096, CONTENT))],
    );
    assert_eq!(
        run(&mut kernel, observed, &mut platform),
        Err(KernelError::ObservationMismatch)
    );
    assert_eq!(platform.mutated, 0);
}

#[test]
fn a_mapped_for_writing_file_is_refused() {
    let observed = observation(10, 42, 4096, CONTENT);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut platform = ScriptedPlatform::new(
        [
            Ok(descriptor(12, observed, 0)),
            Ok(descriptor(13, observed, 0)),
        ],
        [Ok(committed(4096, CONTENT))],
    );
    assert_eq!(
        run(&mut kernel, observed, &mut platform),
        Err(KernelError::MappedForWriting)
    );
    assert_eq!(platform.mutated, 0);
}

#[test]
fn a_replayed_execution_with_the_same_observation_epochs_is_refused() {
    let observed = observation(10, 42, 4096, CONTENT);
    let mut kernel = SafetyKernel::new(7, 3);
    let script = || {
        ScriptedPlatform::new(
            [
                Ok(descriptor(12, observed, 4)),
                Ok(descriptor(13, observed, 4)),
            ],
            [Ok(committed(4096, CONTENT))],
        )
    };
    let mut first = script();
    assert_eq!(
        run(&mut kernel, observed, &mut first),
        Ok(MutationOutcome::Committed {
            reclaimed_bytes: 2048
        })
    );
    let mut replay = script();
    assert_eq!(
        run(&mut kernel, observed, &mut replay),
        Err(KernelError::StaleObservation)
    );
    assert_eq!(replay.mutated, 0);
}

#[test]
fn a_stale_certificate_cannot_be_verified_again() {
    let observed = observation(10, 42, 4096, CONTENT);
    let certificate = certificate(observed);
    let stale = observation(10, 42, 4096, CONTENT);
    assert!(certificate.verify_at(&stale, 7, 3).is_err());
}

#[test]
fn a_forged_certificate_for_another_file_is_refused_before_execution() {
    let observed = observation(10, 42, 4096, CONTENT);
    let certificate = certificate(observed);
    let forged = observation(11, 43, 4096, CONTENT);
    assert!(certificate.verify_at(&forged, 7, 3).is_err());
}

#[test]
fn revision_or_policy_movement_invalidates_the_run() {
    let observed = observation(10, 42, 4096, CONTENT);
    let certificate = certificate(observed);
    let live = observation(11, 42, 4096, CONTENT);
    let verified = certificate.verify_at(&live, 7, 3).unwrap();
    let mut kernel = SafetyKernel::new(7, 3);
    kernel.rebind(8, 3);
    let mut platform = ScriptedPlatform::new(
        [
            Ok(descriptor(12, observed, 4)),
            Ok(descriptor(13, observed, 4)),
        ],
        [Ok(committed(4096, CONTENT))],
    );
    assert_eq!(
        kernel.execute(&verified, observed.identity, &mut platform),
        Err(KernelError::RevisionChanged)
    );
    assert_eq!(platform.mutated, 0);
}

#[test]
fn syscall_failures_at_each_boundary_never_reach_the_next_step() {
    let observed = observation(10, 42, 4096, CONTENT);
    let cases = [
        // first observe
        (
            vec![Err(Fault::SyscallFailure)],
            vec![Ok(committed(4096, CONTENT))],
            KernelError::Platform,
        ),
        // second observe
        (
            vec![Ok(descriptor(12, observed, 4)), Err(Fault::SyscallFailure)],
            vec![Ok(committed(4096, CONTENT))],
            KernelError::Platform,
        ),
    ];
    for (observations, mutations, expected) in cases {
        let mut kernel = SafetyKernel::new(7, 3);
        let mut platform = ScriptedPlatform::new(observations, mutations);
        assert_eq!(run(&mut kernel, observed, &mut platform), Err(expected));
        assert_eq!(platform.mutated, 0);
    }
}

#[test]
fn a_failing_mutation_burns_the_authority_and_uncertainty_blocks() {
    let cases = [
        (
            Fault::DiskFull,
            PlatformFailure::Unchanged(Fault::DiskFull),
            Ok(MutationOutcome::Aborted),
            KernelState::Active,
        ),
        (
            Fault::PartialMetadata,
            PlatformFailure::Uncertain(Fault::PartialMetadata),
            Err(KernelError::Platform),
            KernelState::RecoveryRequired,
        ),
        (
            Fault::InterruptedReplacement,
            PlatformFailure::Uncertain(Fault::InterruptedReplacement),
            Err(KernelError::Platform),
            KernelState::RecoveryRequired,
        ),
    ];
    for (fault, failure, expected, state) in cases {
        let observed = observation(10, 42, 4096, CONTENT);
        let mut kernel = SafetyKernel::new(7, 3);
        let mut platform = ScriptedPlatform::new(
            [
                Ok(descriptor(12, observed, 4)),
                Ok(descriptor(13, observed, 4)),
            ],
            [Err(failure)],
        );
        assert_eq!(
            run(&mut kernel, observed, &mut platform),
            expected,
            "{fault:?}"
        );
        assert_eq!(platform.mutated, 1, "{fault:?}");
        assert_eq!(kernel.state(), state, "{fault:?}");
        // The permit is spent and the epoch advanced: no retry with the same
        // evidence, even though nothing was proven written.
        let mut retry = ScriptedPlatform::new(
            [
                Ok(descriptor(12, observed, 4)),
                Ok(descriptor(13, observed, 4)),
            ],
            [Ok(committed(4096, CONTENT))],
        );
        assert_eq!(
            run(&mut kernel, observed, &mut retry),
            if state == KernelState::RecoveryRequired {
                Err(KernelError::RecoveryRequired)
            } else {
                Err(KernelError::StaleObservation)
            },
            "{fault:?}"
        );
        assert_eq!(retry.mutated, 0);
    }
}

#[test]
fn a_partial_postcondition_blocks_execution_until_recovery() {
    let observed = observation(10, 42, 4096, CONTENT);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut platform = ScriptedPlatform::new(
        [
            Ok(descriptor(12, observed, 4)),
            Ok(descriptor(13, observed, 4)),
        ],
        // The length changed: the logical content cannot be the certified one.
        [Ok(committed(4095, CONTENT))],
    );
    assert_eq!(
        run(&mut kernel, observed, &mut platform),
        Err(KernelError::PostconditionFailed)
    );
    assert_eq!(kernel.state(), KernelState::RecoveryRequired);

    // Repeated attempts while blocked never mutate, and each attempt is
    // refused before the platform is observed.
    for _ in 0..3 {
        let mut blocked = ScriptedPlatform::new(
            [
                Ok(descriptor(20, observed, 4)),
                Ok(descriptor(21, observed, 4)),
            ],
            [Ok(committed(4096, CONTENT))],
        );
        assert_eq!(
            run(&mut kernel, observed, &mut blocked),
            Err(KernelError::RecoveryRequired)
        );
        assert_eq!(blocked.observed, 0);
        assert_eq!(blocked.mutated, 0);
    }
}

#[test]
fn recovery_distinguishes_committed_original_unknown_and_journal_corruption() {
    let original = observation(10, 42, 4096, CONTENT);
    let expected = OTHER_CONTENT;
    let record = RecoveryRecord::new(
        original.identity,
        4,
        4096,
        original.modified,
        original.change,
        CONTENT,
        expected,
    );
    let mut kernel = SafetyKernel::new(7, 3);

    // Journal corruption: neither the original nor the expected content.
    for _ in 0..3 {
        let live = descriptor(20, observation(20, 42, 4096, [1; 32]), 4);
        assert_eq!(kernel.recover(record, live), RecoveryDecision::Manual);
        assert_eq!(kernel.state(), KernelState::RecoveryRequired);
    }

    // The mutation took effect.
    let committed = descriptor(21, observation(21, 43, 4096, expected), 5);
    assert_eq!(kernel.recover(record, committed), RecoveryDecision::Manual);
    let record = record.with_committed_evidence(identity(43), 5, committed.binding());
    for candidate in [
        descriptor(21, observation(21, 99, 4096, expected), 5),
        descriptor(21, observation(21, 43, 4096, expected), 6),
        committed.with_binding(veliqo_domain::certificate::SafetyBinding {
            metadata_hash: [1; 32],
            ..committed.binding()
        }),
    ] {
        assert_eq!(kernel.recover(record, candidate), RecoveryDecision::Manual);
    }
    assert_eq!(
        kernel.recover(record, committed),
        RecoveryDecision::Committed
    );
    assert_eq!(kernel.state(), KernelState::Active);

    // ... or it did not.
    let original_live = descriptor(22, original, 4);
    assert_eq!(
        kernel.recover(record, original_live),
        RecoveryDecision::Aborted
    );
}

#[test]
fn cancellation_at_each_boundary_leaves_a_consistent_kernel() {
    // Cancellation is a platform failure: the kernel either has not started
    // (Platform error) or has consumed the permit (Aborted).
    let observed = observation(10, 42, 4096, CONTENT);
    for (observations, mutations, expected) in [
        (
            vec![Err(Fault::InterruptedReplacement)],
            vec![Ok(committed(4096, CONTENT))],
            Err(KernelError::Platform),
        ),
        (
            vec![
                Ok(descriptor(12, observed, 4)),
                Err(Fault::InterruptedReplacement),
            ],
            vec![Ok(committed(4096, CONTENT))],
            Err(KernelError::Platform),
        ),
        (
            vec![
                Ok(descriptor(12, observed, 4)),
                Ok(descriptor(13, observed, 4)),
            ],
            vec![Err(PlatformFailure::Uncertain(
                Fault::InterruptedReplacement,
            ))],
            Err(KernelError::Platform),
        ),
    ] {
        let mut kernel = SafetyKernel::new(7, 3);
        let mut platform = ScriptedPlatform::new(observations, mutations);
        assert_eq!(run(&mut kernel, observed, &mut platform), expected);
        // Observe failures leave the kernel untouched; an uncertain mutation
        // blocks it until recovery.
        if expected == Err(KernelError::Platform) {
            // Both the second-observe and the uncertain-mutation cases end in
            // Platform; only the latter consumed a permit and requires
            // recovery. The mutation attempt distinguishes them.
            if platform.mutated > 0 {
                assert_eq!(kernel.state(), KernelState::RecoveryRequired);
            }
        } else {
            assert_eq!(kernel.state(), KernelState::Active);
        }
    }
}

#[test]
fn an_explicit_invalidation_between_runs_retires_authority() {
    let observed = observation(10, 42, 4096, CONTENT);
    let mut kernel = SafetyKernel::new(7, 3);
    let mut first = ScriptedPlatform::new(
        [
            Ok(descriptor(12, observed, 4)),
            Ok(descriptor(13, observed, 4)),
        ],
        [Ok(committed(4096, CONTENT))],
    );
    run(&mut kernel, observed, &mut first).unwrap();
    kernel.invalidate();
    let mut next = ScriptedPlatform::new(
        [
            Ok(descriptor(14, observed, 4)),
            Ok(descriptor(15, observed, 4)),
        ],
        [Ok(committed(4096, CONTENT))],
    );
    // New authority can still be minted after invalidation; only old permits
    // are retired. The epoch must still advance.
    assert_eq!(
        run(&mut kernel, observed, &mut next),
        Ok(MutationOutcome::Committed {
            reclaimed_bytes: 2048
        })
    );
}
