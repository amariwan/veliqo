use super::*;

fn facts() -> CandidateFacts {
    CandidateFacts {
        reclaimable_bytes: 8 * 1024 * 1024,
        range_count: 16,
        target_bytes: 16 * 1024 * 1024,
        backend: Support::Conditional,
        ..CandidateFacts::default()
    }
}

#[test]
fn identical_facts_decide_identically() {
    let facts = facts();
    assert_eq!(assess(&facts), assess(&facts));
}

#[test]
fn more_reclaimable_never_scores_lower() {
    let mut small = facts();
    let mut large = facts();
    small.reclaimable_bytes = 1024 * 1024;
    large.reclaimable_bytes = 32 * 1024 * 1024;
    assert!(assess(&large).score >= assess(&small).score);
}

#[test]
fn unsupported_backends_and_pressure_are_rejected() {
    let mut unsupported = facts();
    unsupported.backend = Support::Unsupported;
    assert!(!assess(&unsupported).accepted);
    let mut busy = facts();
    busy.io_headroom_percent = 0;
    assert_eq!(assess(&busy).reason, "foreground resource protection");
    let mut tiny = facts();
    tiny.reclaimable_bytes = 1024;
    assert!(!assess(&tiny).accepted);
}

#[test]
fn hot_files_need_a_larger_win() {
    let mut hot = facts();
    hot.workload = WorkloadClass::Hot;
    hot.latency = LatencyClass::Interactive;
    hot.reclaimable_bytes = 512 * 1024;
    assert_eq!(assess(&hot).reason, "hot workload needs a larger win");
    hot.reclaimable_bytes = 64 * 1024 * 1024;
    assert!(assess(&hot).accepted);
}

#[test]
fn fragmentation_erodes_a_marginal_win() {
    let mut candidate = facts();
    candidate.reclaimable_bytes = 512 * 1024;
    candidate.range_count = 1;
    assert!(assess(&candidate).accepted);
    candidate.range_count = 64;
    candidate.fragmentation_percent = 80;
    assert!(!assess(&candidate).accepted);
}

#[test]
fn shared_and_compressed_bytes_do_not_count_as_full_savings() {
    let mut candidate = facts();
    let original = assess(&candidate).score;
    candidate.already_shared_bytes = candidate.reclaimable_bytes;
    assert!(!assess(&candidate).accepted);
    candidate.already_shared_bytes = 0;
    candidate.compressed_percent = Some(20);
    assert!(assess(&candidate).score < original / 3);
    candidate.compressed_percent = Some(0);
    assert!(!assess(&candidate).accepted);
}

#[test]
fn extreme_costs_saturate() {
    let mut candidate = facts();
    candidate.reclaimable_bytes = u64::MAX;
    candidate.read_amplification_percent = u32::MAX;
    assert_eq!(assess(&candidate).score, i64::MAX);
    assert_eq!(percent(u64::MAX, u64::MAX), u64::MAX);
}
