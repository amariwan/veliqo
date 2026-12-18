//! Synthetic controller throughput; no user files are accessed.
use std::{hint::black_box, time::Instant};
use veliqo::{
    domain::ResourceSnapshot,
    runtime::{Controller, RuntimeConfig},
    system::runtime_resources::Sample,
};
fn main() {
    let config = RuntimeConfig {
        version: 1,
        paths: vec!["/tmp".into()],
        policy: None,
        cooldown_seconds: 60,
        reconcile_seconds: 900,
        queue_depth: 256,
        budget_seconds: 300,
        min_free_bytes: 1,
        max_workers: 4,
    };
    let sample = ResourceSnapshot {
        available_disk_bytes: Some(1 << 30),
        parallelism: Some(8),
        ..Default::default()
    };
    let mut controller = Controller::default();
    let start = Instant::now();
    for _ in 0..1_000_000 {
        black_box(controller.evaluate(black_box(&sample), &config, None));
    }
    println!("1M controller decisions: {:?}", start.elapsed());

    let healthy = Sample {
        resources: sample.clone(),
        cpu_fraction: Some(0.1),
        foreground_cpu_fraction: Some(0.0),
        bytes_per_second: Some(0),
        metadata_latency: std::time::Duration::from_millis(1),
        on_battery: Some(false),
    };
    let mut pressure = healthy.clone();
    pressure.on_battery = Some(true);
    let mut interactive = healthy.clone();
    interactive.foreground_cpu_fraction = Some(0.8);
    let start = Instant::now();
    for _ in 0..1_000_000 {
        black_box(controller.evaluate_sample(black_box(&pressure), &config));
        black_box(controller.evaluate_sample(black_box(&healthy), &config));
        black_box(controller.evaluate_sample(black_box(&healthy), &config));
        black_box(controller.evaluate_sample(black_box(&interactive), &config));
    }
    println!(
        "1M pressure/resume/interactive cycles: {:?}",
        start.elapsed()
    );

    let path = std::env::temp_dir();
    let mut monitor = veliqo::system::runtime_resources::Monitor::default();
    let start = Instant::now();
    for _ in 0..100 {
        black_box(monitor.sample(&path));
    }
    println!("100 native telemetry samples: {:?}", start.elapsed());
}
