use super::*;
use std::time::Duration;

#[test]
fn timestamps_round_trip_including_before_the_epoch() {
    let cases = [
        UNIX_EPOCH,
        UNIX_EPOCH + Duration::new(1, 2),
        UNIX_EPOCH - Duration::new(1, 2),
        UNIX_EPOCH - Duration::new(0, 1),
        UNIX_EPOCH - Duration::new(3, 0),
    ];
    for time in cases {
        let (seconds, nanos) = unix_parts(time);
        assert!((0..1_000_000_000).contains(&nanos), "{time:?} -> {nanos}");
        let rebuilt = if seconds >= 0 {
            UNIX_EPOCH + Duration::new(seconds as u64, nanos as u32)
        } else {
            UNIX_EPOCH - Duration::new((-seconds - 1) as u64, (1_000_000_000 - nanos) as u32)
        };
        assert_eq!(rebuilt, time);
    }
}

#[test]
fn identity_is_required_for_caching() {
    let stamp = FileStamp {
        id: None,
        length: 1,
        modified: None,
        change: None,
    };
    assert_eq!(FileFingerprint::from_stamp(&stamp), None);
}
