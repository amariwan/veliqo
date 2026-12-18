use super::*;
#[test]
fn uncertainty_sharing_and_pressure_reduce_value() {
    let base = Costs {
        reclaimable_bytes: Some(Observation::measured(1_000_000)),
        worker_ns: Some(Observation::measured(10_000_000)),
        ..Default::default()
    };
    let normal = score(&base, Rates::default());
    let uncertain = score(
        &Costs {
            reclaimable_bytes: Some(Observation::projected(1_000_000, 30)),
            already_shared_bytes: 100_000,
            ..base
        },
        Rates::default(),
    );
    let pressure = score(
        &base,
        Rates::for_resources(&ResourceSnapshot {
            low_power_mode: Some(true),
            ..Default::default()
        }),
    );
    assert!(uncertain.net_bytes < normal.net_bytes);
    assert!(pressure.net_bytes < normal.net_bytes);
    assert_eq!(normal.unknown_categories, 7);
}

#[test]
fn cooldown_handles_clock_changes_and_boundaries() {
    assert!(cooling_down(Some(2000), 1000, 1));
    assert!(cooling_down(Some(1000), 1999, 1));
    assert!(!cooling_down(Some(1000), 2000, 1));
    assert!(!cooling_down(Some(1000), 1000, 0));
    assert!(!cooling_down(None, 1000, 1));
}

#[test]
fn saturated_costs_do_not_wrap() {
    let result = score(
        &Costs {
            reclaimable_bytes: Some(Observation::measured(1)),
            new_extents: Some(Observation::projected(u64::MAX, 100)),
            ..Default::default()
        },
        Rates::default(),
    );
    assert!(result.net_bytes < 0);
}
