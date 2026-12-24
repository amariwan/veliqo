use super::{OptimizeConfig, Profile, ResourceSnapshot};

#[test]
fn profiles_apply_cost_limits_and_adaptive_pressure() {
    assert_eq!(
        OptimizeConfig::default().max_read_overhead_percent,
        Some(5.0)
    );
    let adaptive = OptimizeConfig::default().with_profile(Profile::Adaptive);
    assert_eq!(adaptive.max_read_overhead_percent, Some(5.0));
    assert_eq!(
        adaptive.compression_pressure(&ResourceSnapshot::default()),
        None
    );
    let pressure = ResourceSnapshot {
        available_memory_bytes: Some(1),
        ..Default::default()
    };
    assert_eq!(
        adaptive.compression_pressure(&pressure),
        Some("low available memory")
    );
    let performance = OptimizeConfig::default().with_profile(Profile::MaximumPerformance);
    assert!(!performance.compress && performance.dedupe);
    assert_eq!(performance.compression_pressure(&pressure), None);
    let savings = OptimizeConfig::default().with_profile(Profile::MaximumSavings);
    assert!(savings.min_size < adaptive.min_size);
    assert!(savings.min_saving_percent < adaptive.min_saving_percent);
}

#[test]
fn read_budget_must_be_finite_and_nonnegative() {
    let mut config = OptimizeConfig {
        paths: vec![".".into()],
        ..OptimizeConfig::default()
    };
    for value in [-1.0, f64::NAN, f64::INFINITY] {
        config.max_read_overhead_percent = Some(value);
        assert!(config.validate().is_err());
    }
    config.max_read_overhead_percent = Some(0.0);
    assert!(config.validate().is_ok());
}

#[test]
fn hashing_budgets_require_one_buffer_and_one_read() {
    let mut config = OptimizeConfig {
        paths: vec![".".into()],
        ..OptimizeConfig::default()
    };
    config.efficiency.hash_memory_bytes = super::MIN_HASH_MEMORY_BYTES - 1;
    assert!(config.validate().is_err());
    config.efficiency.hash_memory_bytes = super::MIN_HASH_MEMORY_BYTES;
    config.efficiency.hash_read_concurrency = 0;
    assert!(config.validate().is_err());
    config.efficiency.hash_read_concurrency = 1;
    assert!(config.validate().is_ok());
}
