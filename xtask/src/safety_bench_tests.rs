use super::{Pair, Random, mean, quantile, summary, variance};
use serde_json::json;

#[test]
fn quantiles_interpolate_between_ordered_samples() {
    let values = [4.0, 1.0, 3.0, 2.0];
    assert_eq!(quantile(&values, 0.0), 1.0);
    assert_eq!(quantile(&values, 0.5), 2.5);
    assert_eq!(quantile(&values, 1.0), 4.0);
}

#[test]
fn summary_reports_sample_statistics() {
    let values = [1.0, 2.0, 3.0];
    assert_eq!(mean(&values), 2.0);
    assert_eq!(variance(&values), 1.0);
    assert_eq!(summary(&values)["median"], json!(2.0));
}

#[test]
fn random_sequence_is_deterministic_and_bounded() {
    let mut first = Random(0x7d91_3a45);
    let mut second = Random(0x7d91_3a45);
    for _ in 0..100 {
        let value = first.unit();
        assert_eq!(value, second.unit());
        assert!((0.0..1.0).contains(&value));
    }
}

#[test]
fn overhead_is_relative_to_the_baseline() {
    let pair = Pair {
        block: 1,
        authorized_first: true,
        baseline_ns: 100.0,
        authorized_ns: 105.0,
    };
    assert!((pair.overhead_percent() - 5.0).abs() < 1e-12);
    assert_eq!(pair.json()["authorized_first"], json!(true));
}
