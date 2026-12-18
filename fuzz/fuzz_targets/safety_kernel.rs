#![no_main]

use libfuzzer_sys::fuzz_target;
use veliqo_domain::certificate::{
    Certificate, CertificateAction, Durability, Observation, Preconditions, SafetyBinding,
};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::safety::{
    DescriptorObservation, ExecutingTransaction, KernelState, MutationOutcome, PlatformFailure,
    Postcondition, RecoveryDecision, RecoveryRecord, SafetyKernel, SafetyPlatform,
};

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
        identity: FileId {
            volume: 1,
            file: 42,
        },
        generation: 4,
        length: 4096,
        modified: Some((100, 0)),
        change: Some((101, 0)),
        content_hash: [9; 32],
        binding: binding(),
    }
}

fn descriptor(o: Observation) -> DescriptorObservation {
    DescriptorObservation::new(
        o.epoch,
        o.identity,
        o.generation,
        o.length,
        o.modified,
        o.change,
        o.content_hash,
    )
    .with_binding(o.binding)
}

fn perturb(mut o: Observation, mode: u8) -> Observation {
    match mode {
        1 => o.identity.file += 1,
        2 => o.generation = 0,
        3 => o.generation += 1,
        4 => o.length += 1,
        5 => o.modified = None,
        6 => o.change = None,
        7 => o.content_hash = [0; 32],
        8 => o.binding.metadata_hash = [0; 32],
        9 => o.epoch = 10,
        _ => {}
    }
    o
}

struct Platform {
    reads: [Result<DescriptorObservation, ()>; 2],
    second: DescriptorObservation,
    supported: bool,
    fault: u8,
    count: usize,
    mutations: usize,
}

impl SafetyPlatform for Platform {
    type Error = ();
    fn filesystem_supports(&self, _: CertificateAction) -> bool {
        self.supported
    }
    fn observe(&mut self, _: FileId) -> Result<DescriptorObservation, ()> {
        let value = self.reads.get(self.count).copied().unwrap_or(Err(()));
        self.count += 1;
        value
    }
    fn mutate(
        &mut self,
        _: FileId,
        tx: &ExecutingTransaction,
    ) -> Result<Postcondition, PlatformFailure<()>> {
        self.mutations += 1;
        assert!(tx.matches(&self.second));
        match self.fault {
            1 => Err(PlatformFailure::Unchanged(())),
            2 => Err(PlatformFailure::Uncertain(())),
            3 => {
                Ok(Postcondition::new(self.second.identity(), 1, [9; 32], 0)
                    .with_binding(binding()))
            }
            4 => Ok(Postcondition::new(self.second.identity(), 4096, [8; 32], 0)
                .with_binding(binding())),
            5 => Ok(Postcondition::new(self.second.identity(), 4096, [9; 32], 0)),
            _ => Ok(
                Postcondition::new(self.second.identity(), 4096, [9; 32], 512)
                    .with_binding(binding()),
            ),
        }
    }
}

fuzz_target!(|input: &[u8]| {
    let byte = |index: usize| input.get(index).copied().unwrap_or(0);
    let first_mode = byte(0) % 10;
    let second_mode = byte(1) % 10;
    let read_failure = byte(2) % 4;
    let supported = byte(3) % 2 == 0;
    let fault = byte(4) % 6;
    let first = descriptor(perturb(
        Observation {
            epoch: 12,
            ..observed()
        },
        first_mode,
    ));
    let second = descriptor(perturb(
        Observation {
            epoch: 13,
            ..observed()
        },
        second_mode,
    ));
    let mut platform = Platform {
        reads: [
            if read_failure == 1 {
                Err(())
            } else {
                Ok(first)
            },
            if read_failure == 2 {
                Err(())
            } else {
                Ok(second)
            },
        ],
        second,
        supported,
        fault,
        count: 0,
        mutations: 0,
    };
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
    let mut kernel = SafetyKernel::new(7, 3);
    let result = kernel.execute(&verified, observed().identity, &mut platform);
    let authorized =
        first_mode == 0 && second_mode == 0 && read_failure != 1 && read_failure != 2 && supported;
    assert_eq!(platform.mutations, usize::from(authorized));
    if authorized {
        match fault {
            0 => assert!(matches!(result, Ok(MutationOutcome::Committed { .. }))),
            1 => assert_eq!(result, Ok(MutationOutcome::Aborted)),
            _ => assert_eq!(kernel.state(), KernelState::RecoveryRequired),
        }
    } else {
        assert!(result.is_err());
        assert_eq!(kernel.state(), KernelState::Active);
    }

    let original = observed();
    let record = RecoveryRecord::new(
        original.identity,
        4,
        4096,
        original.modified,
        original.change,
        [9; 32],
        [8; 32],
    );
    let record = if byte(5) & 1 == 0 {
        record
    } else {
        record.with_committed_evidence(
            FileId {
                volume: 1,
                file: 43,
            },
            5,
            binding(),
        )
    };
    let mut live = Observation {
        epoch: 20,
        identity: FileId {
            volume: 1,
            file: 43,
        },
        generation: 5,
        content_hash: [8; 32],
        ..original
    };
    let recovery_mode = byte(6) % 8;
    match recovery_mode {
        0 => {
            live = Observation {
                epoch: 20,
                ..original
            }
        }
        2 => live.identity.file = 99,
        3 => live.generation = 6,
        4 => live.binding.metadata_hash = [1; 32],
        5 => live.content_hash = [1; 32],
        6 => live.length = 1,
        7 => live.generation = 0,
        _ => {}
    }
    let expected = if recovery_mode == 0 {
        RecoveryDecision::Aborted
    } else if recovery_mode == 1 && byte(5) & 1 != 0 {
        RecoveryDecision::Committed
    } else {
        RecoveryDecision::Manual
    };
    assert_eq!(kernel.recover(record, descriptor(live)), expected);
    assert_eq!(kernel.recover(record, descriptor(live)), expected);
});
