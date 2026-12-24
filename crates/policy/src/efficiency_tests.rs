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

#[test]
fn upper_bounds_round_fractional_costs_up() {
    assert_eq!(Observation::projected(1, 1).upper(), 2);
    assert_eq!(Observation::projected(100, 1).upper(), 101);
    assert_eq!(Observation::projected(u64::MAX, 100).upper(), u64::MAX);
    assert_eq!(Observation::measured(1).upper(), 1);
    assert_eq!(scaled(1, 1, 100), 1);
    assert_eq!(scaled(0, 1, 100), 0);
    assert_eq!(scaled(u64::MAX, u64::MAX, 1), u64::MAX);
}

#[test]
fn a_sub_unit_worker_cost_reduces_the_net_score() {
    let costs = Costs {
        reclaimable_bytes: Some(Observation::measured(100)),
        worker_ns: Some(Observation::projected(1, 1)),
        ..Default::default()
    };
    let with_worker = score(&costs, Rates::default());
    let without_worker = score(
        &Costs {
            worker_ns: Some(Observation::measured(0)),
            ..costs
        },
        Rates::default(),
    );
    assert_eq!(
        with_worker.cost_upper_bound,
        without_worker.cost_upper_bound + 1
    );
    assert_eq!(with_worker.net_bytes, without_worker.net_bytes - 1);
}
