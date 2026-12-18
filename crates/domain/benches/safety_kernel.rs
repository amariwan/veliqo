//! Compare the kernel with the same platform observations and mutation.
//! The memory case isolates CPU cost; the hashing case includes real BLAKE3
//! work on the same bytes in both paths. Neither measures native I/O.

use criterion::{Criterion, criterion_group, criterion_main};
use std::{cell::Cell, hint::black_box, time::Instant};
use veliqo_domain::certificate::{
    Certificate, CertificateAction, Durability, Observation, Preconditions, SafetyBinding,
};
use veliqo_domain::filesystem::FileId;
use veliqo_domain::safety::{
    DescriptorObservation, ExecutingTransaction, PlatformFailure, Postcondition, RecoveryDecision,
    RecoveryRecord, SafetyKernel, SafetyPlatform,
};

fn identity() -> FileId {
    FileId {
        volume: 1,
        file: 42,
    }
}

fn binding() -> SafetyBinding {
    SafetyBinding {
        metadata_hash: [2; 32],
        filesystem_hash: [3; 32],
        durability: Durability::Synchronized,
    }
}

fn observation(epoch: u64, content_hash: [u8; 32], length: u64) -> Observation {
    Observation {
        generation: 4,
        binding: binding(),
        epoch,
        revision: 7,
        identity: identity(),
        length,
        modified: Some((100, 0)),
        change: Some((101, 0)),
        content_hash,
        policy_revision: 3,
        plan_id: 0xabc,
    }
}

struct MemoryPlatform {
    epoch: Cell<u64>,
    data: Option<Vec<u8>>,
    length: u64,
}

impl MemoryPlatform {
    fn new(data: Option<Vec<u8>>) -> Self {
        let length = data.as_ref().map_or(4096, |data| data.len() as u64);
        Self {
            epoch: Cell::new(11),
            data,
            length,
        }
    }

    fn digest(&self) -> [u8; 32] {
        self.data
            .as_ref()
            .map_or([9; 32], |data| *blake3::hash(black_box(data)).as_bytes())
    }

    fn post(&self) -> Postcondition {
        Postcondition::new(identity(), self.length, self.digest(), 2048).with_binding(binding())
    }
}

impl SafetyPlatform for MemoryPlatform {
    type Error = ();

    fn filesystem_supports(&self, _action: CertificateAction) -> bool {
        true
    }

    fn observe(&mut self, _target: FileId) -> Result<DescriptorObservation, ()> {
        let epoch = self.epoch.get() + 1;
        self.epoch.set(epoch);
        Ok(DescriptorObservation::new(
            epoch,
            identity(),
            4,
            self.length,
            Some((100, 0)),
            Some((101, 0)),
            self.digest(),
        )
        .with_binding(binding()))
    }

    fn mutate(
        &mut self,
        _target: FileId,
        _transaction: &ExecutingTransaction,
    ) -> Result<Postcondition, PlatformFailure<()>> {
        Ok(self.post())
    }
}

fn compare(criterion: &mut Criterion, name: &str, data: Option<Vec<u8>>) {
    let setup = MemoryPlatform::new(data.clone());
    let live = observation(11, setup.digest(), setup.length);
    let certificate = Certificate::issue(
        observation(10, setup.digest(), setup.length),
        Preconditions {
            action: CertificateAction::Compress,
            expected_content_hash: setup.digest(),
            minimum_reclaim_bytes: 512,
        },
    )
    .unwrap();
    let verified = certificate.verify_at(&live, 7, 3).unwrap();
    criterion.bench_function(&format!("safety/{name}/platform"), |b| {
        let mut platform = MemoryPlatform::new(data.clone());
        b.iter(|| {
            black_box(platform.observe(black_box(identity())).unwrap());
            black_box(platform.filesystem_supports(black_box(CertificateAction::Compress)));
            black_box(platform.observe(black_box(identity())).unwrap());
            black_box(platform.post());
        });
    });
    criterion.bench_function(&format!("safety/{name}/execute"), |b| {
        let mut kernel = SafetyKernel::new(7, 3);
        let mut platform = MemoryPlatform::new(data.clone());
        b.iter(|| {
            black_box(
                kernel
                    .execute(
                        black_box(&verified),
                        black_box(identity()),
                        black_box(&mut platform),
                    )
                    .unwrap(),
            );
        });
    });
    criterion.bench_function(&format!("safety/{name}/verify_execute"), |b| {
        let mut kernel = SafetyKernel::new(7, 3);
        let mut platform = MemoryPlatform::new(data.clone());
        b.iter(|| {
            let verified = black_box(&certificate)
                .verify_at(black_box(&live), 7, 3)
                .unwrap();
            black_box(
                kernel
                    .execute(&verified, black_box(identity()), black_box(&mut platform))
                    .unwrap(),
            );
        });
    });
    criterion.bench_function(&format!("safety/{name}/certificate"), |b| {
        b.iter(|| {
            black_box(&certificate)
                .verify_at(black_box(&live), 7, 3)
                .unwrap()
        });
    });
}

// Alternate the order of identical platform work to reduce drift between the
// baseline and the authorized path. Setup and certificate issuance are excluded.
fn paired(name: &str, data: Option<Vec<u8>>, iterations: usize) {
    let setup = MemoryPlatform::new(data.clone());
    let live = observation(11, setup.digest(), setup.length);
    let certificate = Certificate::issue(
        observation(10, setup.digest(), setup.length),
        Preconditions {
            action: CertificateAction::Compress,
            expected_content_hash: setup.digest(),
            minimum_reclaim_bytes: 512,
        },
    )
    .unwrap();
    let verified = certificate.verify_at(&live, 7, 3).unwrap();
    let measure = |mode: u8| {
        let mut platform = MemoryPlatform::new(data.clone());
        let mut kernel = SafetyKernel::new(7, 3);
        let start = Instant::now();
        for _ in 0..iterations {
            if mode == 2 {
                let verified = black_box(&certificate)
                    .verify_at(black_box(&live), 7, 3)
                    .unwrap();
                black_box(
                    kernel
                        .execute(&verified, black_box(identity()), black_box(&mut platform))
                        .unwrap(),
                );
            } else if mode == 1 {
                black_box(
                    kernel
                        .execute(
                            black_box(&verified),
                            black_box(identity()),
                            black_box(&mut platform),
                        )
                        .unwrap(),
                );
            } else {
                black_box(platform.observe(black_box(identity())).unwrap());
                black_box(platform.filesystem_supports(black_box(CertificateAction::Compress)));
                black_box(platform.observe(black_box(identity())).unwrap());
                black_box(platform.post());
            }
        }
        start.elapsed().as_nanos() as f64 / iterations as f64
    };
    let summarize = |values: &mut Vec<f64>| {
        values.sort_by(f64::total_cmp);
        (values[4], (values[19] + values[20]) / 2.0, values[35])
    };
    for (mode, label) in [(1, "execute"), (2, "verify_execute")] {
        let mut baseline = Vec::new();
        let mut authorization = Vec::new();
        let mut overhead = Vec::new();
        for sample in 0..40 {
            let (base, authorized) = if sample % 2 == 0 {
                (measure(0), measure(mode))
            } else {
                let authorized = measure(mode);
                (measure(0), authorized)
            };
            baseline.push(base);
            authorization.push(authorized);
            overhead.push(100.0 * (authorized / base - 1.0));
        }
        let (b10, b50, b90) = summarize(&mut baseline);
        let (a10, a50, a90) = summarize(&mut authorization);
        let (o10, o50, o90) = summarize(&mut overhead);
        println!(
            "paired {name}/{label}: baseline ns [{b10:.2}, {b50:.2}, {b90:.2}], authorized ns [{a10:.2}, {a50:.2}, {a90:.2}], overhead % [{o10:.3}, {o50:.3}, {o90:.3}] (p10, median, p90)"
        );
    }
}

fn benchmarks(criterion: &mut Criterion) {
    if let Ok(seed) = std::env::var("VELIQO_SAFETY_SAMPLE") {
        sample(seed.parse().expect("nonzero sample seed"));
        return;
    }
    if std::env::var_os("VELIQO_PAIRED_BENCH").is_some() {
        paired("cpu", None, 500_000);
        paired("hash_1mib", Some(vec![0x5a; 1024 * 1024]), 50);
        return;
    }
    compare(criterion, "cpu", None);
    compare(criterion, "hash_1mib", Some(vec![0x5a; 1024 * 1024]));
    let record = RecoveryRecord::new(
        identity(),
        4,
        4096,
        Some((100, 0)),
        Some((101, 0)),
        [9; 32],
        [8; 32],
    );
    let live = DescriptorObservation::new(
        20,
        identity(),
        4,
        4096,
        Some((100, 0)),
        Some((101, 0)),
        [9; 32],
    )
    .with_binding(binding());
    let mut kernel = SafetyKernel::new(7, 3);
    criterion.bench_function("safety/recover", |b| {
        b.iter(|| {
            assert_eq!(
                kernel.recover(black_box(record), black_box(live)),
                RecoveryDecision::Aborted
            )
        });
    });
}

// Each pair uses independent, identically initialized platforms. The baseline
// performs the same three hashes and observations as execute. Certificate
// verification is included in the authorized path. Alternate order within
// randomly ordered two-pair blocks to balance drift.
fn sample(mut seed: u64) {
    assert_ne!(seed, 0);
    let data = vec![0x5a; 1024 * 1024];
    let mut baseline = MemoryPlatform::new(Some(data.clone()));
    let mut authorized = MemoryPlatform::new(Some(data));
    let live = observation(11, authorized.digest(), authorized.length);
    let certificate = Certificate::issue(
        observation(10, authorized.digest(), authorized.length),
        Preconditions {
            action: CertificateAction::Compress,
            expected_content_hash: authorized.digest(),
            minimum_reclaim_bytes: 512,
        },
    )
    .unwrap();
    let mut kernel = SafetyKernel::new(7, 3);
    let mut measure = |enabled: bool, iterations: usize| {
        let start = Instant::now();
        for _ in 0..iterations {
            if enabled {
                let verified = black_box(&certificate)
                    .verify_at(black_box(&live), 7, 3)
                    .unwrap();
                black_box(
                    kernel
                        .execute(&verified, black_box(identity()), black_box(&mut authorized))
                        .unwrap(),
                );
            } else {
                black_box(baseline.observe(black_box(identity())).unwrap());
                black_box(baseline.filesystem_supports(black_box(CertificateAction::Compress)));
                black_box(baseline.observe(black_box(identity())).unwrap());
                black_box(baseline.post());
            }
        }
        start.elapsed().as_nanos() as f64 / iterations as f64
    };
    for _ in 0..8 {
        measure(false, 8);
        measure(true, 8);
    }
    for block in 0..12 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let first = seed & 1 != 0;
        for order in [first, !first] {
            let a = measure(order, 64);
            let b = measure(!order, 64);
            let (base, auth) = if order { (b, a) } else { (a, b) };
            println!(
                "SAFETY_SAMPLE {block} {} {base:.3} {auth:.3}",
                u8::from(order)
            );
        }
    }
}

criterion_group!(benches, benchmarks);
criterion_main!(benches);
