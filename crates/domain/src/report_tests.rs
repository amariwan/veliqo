use super::*;

fn sample() -> RunReport {
    RunReport {
        schema_version: SCHEMA_VERSION,
        tool: "veliqo",
        version: "0.0.0",
        dry_run: true,
        interrupted: false,
        paths: vec!["/tmp/a\"b".into()],
        scan: ScanReport {
            files: 2,
            ..Default::default()
        },
        plan: PlanReport::default(),
        actions: ActionReport::default(),
        warnings: WarningReport::default(),
        skipped: vec![SkipCount {
            reason_code: ReasonCode::SharedOutsidePaths,
            message: crate::SHARED_OUTSIDE.into(),
            count: 1,
        }],
        space: SpaceReport::default(),
        duration: DurationReport::default(),
        efficiency: Default::default(),
    }
}

#[test]
fn json_keeps_the_v1_schema() {
    let json = sample().to_json();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["tool"], "veliqo");
    assert_eq!(value["paths"][0], "/tmp/a\"b");
    assert_eq!(value["skipped"][0]["reason_code"], "shared_outside_paths");
    assert_eq!(value["skipped"][0]["count"], 1);
    for key in [
        "scan", "plan", "actions", "warnings", "space", "duration", "skipped",
    ] {
        assert!(value.get(key).is_some(), "missing {key}");
    }
}

#[test]
fn allocation_estimates_and_volume_observations_remain_distinct() {
    let mut report = sample();
    report.scan.logical_bytes = 12_288;
    report.scan.allocated_bytes = 8_192;
    report.scan.shared_logical_bytes = Some(4_096);
    report.scan.backing_extent_bytes = None;
    report.actions.dedupe_freed_bytes = 2_048;
    report.space.free_before_bytes = 100_000;
    report.space.free_after_bytes = 99_000;
    report.space.freed_estimated_bytes = 2_048;
    let value: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
    assert_eq!(value["scan"]["logical_bytes"], 12_288);
    assert_eq!(value["scan"]["allocated_bytes"], 8_192);
    assert_eq!(value["scan"]["shared_logical_bytes"], 4_096);
    assert!(value["scan"]["backing_extent_bytes"].is_null());
    assert_eq!(value["space"]["freed_estimated_bytes"], 2_048);
    assert_eq!(value["space"]["free_after_bytes"], 99_000);
    assert!(value["efficiency"]["physical_media_written_bytes"].is_null());
}

#[test]
fn reason_codes_serialize_through_as_str() {
    for code in [
        ReasonCode::SharedOutsidePaths,
        ReasonCode::ChangedDuringRun,
        ReasonCode::OpenOrMappedForWriting,
        ReasonCode::UnreadableDirectory,
        ReasonCode::ProtectedFile,
        ReasonCode::Unsupported,
        ReasonCode::IoError,
        ReasonCode::PolicyExcluded,
        ReasonCode::PolicyDenied,
        ReasonCode::AccessBudget,
        ReasonCode::Unknown,
    ] {
        assert_eq!(
            serde_json::to_string(&code).unwrap(),
            format!("\"{}\"", code.as_str())
        );
    }
}
