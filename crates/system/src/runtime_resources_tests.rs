use super::*;

#[test]
fn failed_metadata_probe_never_looks_healthy() {
    // An empty path cannot identify a file on supported platforms.
    let mut monitor = Monitor::default();
    assert_ne!(
        monitor.sample(Path::new(".")).metadata_latency,
        Duration::MAX
    );
    for _ in 0..3 {
        assert_eq!(
            monitor.sample(Path::new("")).metadata_latency,
            Duration::MAX
        );
    }
    assert_ne!(
        monitor.sample(Path::new(".")).metadata_latency,
        Duration::MAX
    );
}
