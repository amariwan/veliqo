use super::percentile;

#[test]
fn nearest_rank_includes_the_tail() {
    let samples: Vec<u128> = (1..=40).map(|n| n * 1_000_000).collect();
    assert_eq!(percentile(&samples, 50), 20.0);
    assert_eq!(percentile(&samples, 95), 38.0);
    assert_eq!(percentile(&samples, 99), 40.0);
}
