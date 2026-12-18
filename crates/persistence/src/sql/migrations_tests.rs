use super::*;

#[test]
fn histories_are_contiguous_and_match_supported_versions() {
    for (history, version) in [
        (INDEX_MIGRATIONS, INDEX_VERSION),
        (QUEUE_MIGRATIONS, QUEUE_VERSION),
    ] {
        assert_eq!(history.len() as i64, version);
        for (index, migration) in history.iter().enumerate() {
            assert_eq!(migration.version, index as i64 + 1);
        }
    }
    assert!(history(42).is_none());
}
