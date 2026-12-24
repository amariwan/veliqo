//! Run only through scripts/verify_apfs_space.sh on disposable APFS images.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires two disposable APFS images"]
fn external_clone_and_multiple_volumes_do_not_become_attributed_savings() {
    use std::{env, fs, path::PathBuf};
    use veliqo::{CancellationToken, OptimizeConfig, Optimizer};
    let roots: Vec<PathBuf> = ["VELIQO_SPACE_TEST_ONE", "VELIQO_SPACE_TEST_TWO"]
        .into_iter()
        .map(|name| PathBuf::from(env::var_os(name).expect("run the APFS verification script")))
        .collect();
    assert!(roots.iter().all(|root| root.is_dir()));
    let original = fs::read(roots[0].join("source")).unwrap();
    let external = fs::read(roots[0].parent().unwrap().join("external-clone")).unwrap();
    assert!(original.starts_with(&external));
    let config = OptimizeConfig {
        paths: roots,
        min_size: 1,
        dedupe: false,
        compress: false,
        use_cache: false,
        ..Default::default()
    };
    let report = Optimizer::new()
        .simulate(&config, &CancellationToken::new())
        .unwrap();
    assert_eq!(report.space.volumes.len(), 2);
    assert_ne!(
        report.space.volumes[0].volume_id,
        report.space.volumes[1].volume_id
    );
    assert!(
        report
            .space
            .volumes
            .iter()
            .all(|v| v.free_before_bytes.is_some())
    );
    assert_eq!(report.scan.shared_logical_bytes, None);
    assert_eq!(report.scan.backing_extent_bytes, None);
    assert_eq!(report.space.freed_estimated_bytes, 0);
    assert_eq!(report.space.physical_reclaimed_bytes, None);
    println!("External sharing and physical attribution remain unknown across two volumes.");
}
