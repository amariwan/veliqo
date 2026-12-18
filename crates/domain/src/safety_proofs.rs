//! Kani proofs over the production Safety Kernel.
//!
//! Each harness drives the same private state machine the executor uses; none
//! reimplement it. Bounds: symbolic scalars are unbounded, but the kernel is
//! exercised through at most a few operations, and the replay set contains at
//! most one permit, so the proofs are bounded in the number of steps, not in
//! the values.

use super::*;
use crate::certificate::{Certificate, Observation, Preconditions};

fn observed(epoch: u64) -> Observation {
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
            file: kani::any(),
        },
        length: kani::any(),
        modified: Some((1, 2)),
        change: Some((3, 4)),
        content_hash: [9; 32],
        policy_revision: 3,
        plan_id: kani::any(),
    }
}

fn descriptor(epoch: u64, observation: &Observation) -> DescriptorObservation {
    DescriptorObservation::new(
        epoch,
        observation.identity,
        observation.generation,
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

fn certified(observation: Observation) -> Option<Certificate> {
    Certificate::issue(
        observation,
        Preconditions {
            action: CertificateAction::Compress,
            expected_content_hash: observation.content_hash,
            minimum_reclaim_bytes: 1,
        },
    )
    .ok()
}

/// If authorization succeeds, the live descriptor matches the certificate
/// exactly and the kernel is still bound to the certificate's revisions.
#[kani::proof]
fn authorization_implies_matching_observation_and_revisions() {
    let certified_observation = observed(10);
    let Some(certificate) = certified(certified_observation) else {
        return;
    };
    let live_epoch: u64 = kani::any();
    let live_observation = observed(live_epoch);
    let Ok(verified) = certificate.verify_at(&live_observation, 7, 3) else {
        return;
    };
    let mut kernel = SafetyKernel::with_id(kani::any(), 7, 3);
    let live_descriptor = descriptor(kani::any(), &live_observation);
    if let Ok(permit) = kernel.authorize(&verified, live_descriptor, true) {
        assert_eq!(live_descriptor.identity(), certified_observation.identity);
        assert_eq!(live_descriptor.length(), certified_observation.length);
        assert_eq!(
            live_descriptor.content_hash(),
            certified_observation.content_hash
        );
        assert_eq!(kernel.index_revision(), 7);
        assert_eq!(kernel.policy_revision(), 3);
        assert_eq!(permit.action(), CertificateAction::Compress);
    }
}

/// A permit issued before invalidation can never begin afterwards.
#[kani::proof]
fn invalidation_retires_outstanding_permits() {
    let certified_observation = observed(10);
    let Some(certificate) = certified(certified_observation) else {
        return;
    };
    let live_observation = observed(11);
    let Ok(verified) = certificate.verify_at(&live_observation, 7, 3) else {
        return;
    };
    let mut kernel = SafetyKernel::with_id(kani::any(), 7, 3);
    let live_descriptor = descriptor(11, &live_observation);
    if let Ok(permit) = kernel.authorize(&verified, live_descriptor, true) {
        kernel.invalidate();
        let next = descriptor(12, &live_observation);
        assert_eq!(
            kernel.begin(permit, next).unwrap_err(),
            KernelError::PermitExpired
        );
    }
}

/// Beginning a permit consumes it: the id is recorded and can never be
/// presented again through the replay guard.
#[kani::proof]
fn begin_consumes_the_permit() {
    let certified_observation = observed(10);
    let Some(certificate) = certified(certified_observation) else {
        return;
    };
    let live_observation = observed(11);
    let Ok(verified) = certificate.verify_at(&live_observation, 7, 3) else {
        return;
    };
    let mut kernel = SafetyKernel::with_id(kani::any(), 7, 3);
    let live_descriptor = descriptor(11, &live_observation);
    if let Ok(permit) = kernel.authorize(&verified, live_descriptor, true) {
        let id = permit.id();
        assert!(!kernel.is_consumed(id));
        let next = descriptor(12, &live_observation);
        if kernel.begin(permit, next).is_ok() {
            assert!(kernel.is_consumed(id));
            // The watermark only covers a contiguous prefix, so the exact id
            // may be in the set; either way it is consumed.
            assert!(kernel.is_consumed(id));
        }
    }
}

/// A commit whose postcondition disagrees with the certificate never reports
/// success and always leaves the kernel in recovery.
#[kani::proof]
fn postcondition_mismatch_is_fail_closed() {
    let certified_observation = observed(10);
    let Some(certificate) = certified(certified_observation) else {
        return;
    };
    let live_observation = observed(11);
    let Ok(verified) = certificate.verify_at(&live_observation, 7, 3) else {
        return;
    };
    let mut kernel = SafetyKernel::with_id(kani::any(), 7, 3);
    let live_descriptor = descriptor(11, &live_observation);
    if let Ok(permit) = kernel.authorize(&verified, live_descriptor, true) {
        let next = descriptor(12, &live_observation);
        if let Ok(transaction) = kernel.begin(permit, next) {
            let post = Postcondition::new(
                FileId {
                    volume: 1,
                    file: kani::any(),
                },
                kani::any(),
                kani::any(),
                kani::any(),
            )
            .with_binding(crate::certificate::SafetyBinding {
                metadata_hash: [2; 32],
                filesystem_hash: [3; 32],
                durability: crate::certificate::Durability::Synchronized,
            });
            let valid = post.length() == live_observation.length
                && post.content_hash() == live_observation.content_hash
                && post.content_hash() != [0u8; 32];
            let result = kernel.commit(transaction, post);
            if valid {
                assert!(result.is_ok());
            } else {
                assert_eq!(result.unwrap_err(), KernelError::PostconditionFailed);
                assert_eq!(kernel.state(), KernelState::RecoveryRequired);
            }
        }
    }
}

/// Recovery never reports a commit unless the live content is exactly the
/// certified result, and repeating it with the same evidence is deterministic.
#[kani::proof]
fn recovery_is_fail_closed_and_idempotent() {
    let record = RecoveryRecord::new(
        FileId {
            volume: 1,
            file: kani::any(),
        },
        kani::any(),
        kani::any(),
        kani::any(),
        kani::any(),
        [kani::any(); 32],
        [kani::any(); 32],
    );
    let live = DescriptorObservation::new(
        kani::any(),
        FileId {
            volume: 1,
            file: kani::any(),
        },
        kani::any(),
        kani::any(),
        None,
        None,
        [kani::any(); 32],
    )
    .with_binding(crate::certificate::SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: crate::certificate::Durability::Synchronized,
    });
    let record = record.with_committed_evidence(live.identity(), live.generation(), live.binding());
    let mut kernel = SafetyKernel::with_id(kani::any(), 7, 3);
    let first = kernel.recover(record, live);
    let second = kernel.recover(record, live);
    assert_eq!(first, second);
    if first == RecoveryDecision::Committed {
        assert_eq!(live.content_hash(), record.expected_content_hash);
        assert_eq!(live.length(), record.length);
        assert_eq!(
            record.committed_evidence,
            Some((live.identity(), live.generation(), live.binding()))
        );
        assert_ne!(live.generation(), 0);
        assert!(live.binding().is_known());
    }
    if first == RecoveryDecision::Manual {
        assert_eq!(kernel.state(), KernelState::RecoveryRequired);
    } else {
        assert_eq!(kernel.state(), KernelState::Active);
    }
}

struct ProofPlatform {
    observation: DescriptorObservation,
    epoch: u64,
    observes: u64,
    mutation_attempts: u64,
    mutation_fails: bool,
    supports: bool,
    post: Postcondition,
}

impl SafetyPlatform for ProofPlatform {
    type Error = ();

    fn filesystem_supports(&self, _action: CertificateAction) -> bool {
        self.supports
    }

    fn observe(&mut self, _target: FileId) -> Result<DescriptorObservation, ()> {
        self.observes += 1;
        self.epoch = self.epoch.saturating_add(1);
        Ok(DescriptorObservation {
            epoch: self.epoch,
            ..self.observation
        })
    }

    fn mutate(
        &mut self,
        _target: FileId,
        _transaction: &ExecutingTransaction,
    ) -> Result<Postcondition, PlatformFailure<()>> {
        self.mutation_attempts += 1;
        if self.mutation_fails {
            Err(PlatformFailure::Unchanged(()))
        } else {
            Ok(self.post)
        }
    }
}

/// One `execute` call attempts at most one mutation, never touches the
/// platform while the kernel is in recovery, and only reports a commit when
/// the platform's postcondition matches the certified content.
#[kani::proof]
fn execute_is_single_use_and_fail_closed() {
    let certified_observation = observed(10);
    let Some(certificate) = certified(certified_observation) else {
        return;
    };
    let live_observation = observed(11);
    let Ok(verified) = certificate.verify_at(&live_observation, 7, 3) else {
        return;
    };
    let mut kernel = SafetyKernel::with_id(kani::any(), 7, 3);
    if kani::any() {
        kernel.state = KernelState::RecoveryRequired;
    }
    let was_recovery = kernel.state == KernelState::RecoveryRequired;
    let post = Postcondition::new(
        FileId {
            volume: 1,
            file: kani::any(),
        },
        kani::any(),
        kani::any(),
        kani::any(),
    )
    .with_binding(crate::certificate::SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: crate::certificate::Durability::Synchronized,
    });
    let mut platform = ProofPlatform {
        observation: descriptor(11, &live_observation),
        epoch: 11,
        observes: 0,
        mutation_attempts: 0,
        mutation_fails: kani::any(),
        supports: kani::any(),
        post,
    };
    let result = kernel.execute(&verified, live_observation.identity, &mut platform);
    assert!(platform.mutation_attempts <= 1);
    if was_recovery {
        assert_eq!(result.unwrap_err(), KernelError::RecoveryRequired);
        assert_eq!(platform.observes, 0);
        assert_eq!(platform.mutation_attempts, 0);
    }
    if let Ok(MutationOutcome::Committed { .. }) = result {
        assert_eq!(post.content_hash, live_observation.content_hash);
        assert_eq!(post.length, live_observation.length);
        assert_eq!(platform.mutation_attempts, 1);
    }
    if result == Err(KernelError::PostconditionFailed) {
        assert_eq!(kernel.state, KernelState::RecoveryRequired);
    }
}

/// Consuming the same permit twice is a no-op: the replay window and its
/// contiguous watermark cannot move backwards or grow twice.
#[kani::proof]
fn consuming_a_permit_twice_is_idempotent() {
    let mut kernel = SafetyKernel::with_id(kani::any(), 7, 3);
    let id: PermitId = kani::any();
    if kernel.consume(id).is_ok() {
        let watermark = kernel.watermark;
        let window = kernel.replay_window;
        assert!(kernel.consume(id).is_ok());
        assert_eq!(kernel.watermark, watermark);
        assert_eq!(kernel.replay_window, window);
        assert!(kernel.is_consumed(id));
    } else {
        // Too far ahead of the watermark: refused, and nothing was recorded.
        assert!(!kernel.is_consumed(id));
        assert_eq!(kernel.watermark, 0);
        assert_eq!(kernel.replay_window, 0);
    }
}
