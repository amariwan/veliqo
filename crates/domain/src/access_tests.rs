use super::*;
use crate::{filesystem::FileId, fingerprint::FileFingerprint};
use proptest::prelude::*;

fn file() -> FileFingerprint {
    FileFingerprint {
        id: FileId { volume: 1, file: 2 },
        length: 42,
        modified: Some((1, 2)),
        change: Some((3, 4)),
    }
}

proptest! {
    #[test]
    fn ordered_samples_stay_consistent(samples in prop::collection::vec((0_u32..100_000, 1_u64..=u64::MAX, 0_u8..4), 1..200)) {
        let mut profile = None;
        let mut time = 0_i64;
        for (delta, bytes, kind) in samples {
            time += i64::from(delta);
            let kind = match kind {
                0 => AccessKind::Read,
                1 => AccessKind::SequentialRead,
                2 => AccessKind::RandomRead,
                _ => AccessKind::Write,
            };
            profile = AccessProfile::observe(profile, AccessObservation {
                file: file(), at_unix_seconds: time, kind, bytes,
            });
            prop_assert!(profile.is_some_and(|p| p.is_consistent()));
        }
    }
}

#[test]
fn changed_expired_and_invalid_observations() {
    let event = AccessObservation {
        file: file(),
        at_unix_seconds: 10,
        kind: AccessKind::RandomRead,
        bytes: 42,
    };
    let first = AccessProfile::observe(None, event).unwrap();
    assert!(
        AccessProfile::observe(
            Some(first),
            AccessObservation {
                at_unix_seconds: 9,
                ..event
            }
        )
        .is_none()
    );
    let expired = AccessProfile::observe(
        Some(first),
        AccessObservation {
            at_unix_seconds: 10 + PROFILE_WINDOW_SECONDS,
            ..event
        },
    )
    .unwrap();
    assert_eq!(expired.reads, 1);
    let changed = AccessProfile::observe(
        Some(first),
        AccessObservation {
            file: FileFingerprint {
                length: 43,
                ..file()
            },
            ..event
        },
    )
    .unwrap();
    assert_eq!(changed.file.length, 43);
    assert!(
        AccessProfile::observe(
            None,
            AccessObservation {
                file: FileFingerprint {
                    change: Some((1, -1)),
                    ..file()
                },
                ..event
            }
        )
        .is_none()
    );
}

#[test]
fn successive_writes_keep_only_recent_write_evidence() {
    let mut event = AccessObservation {
        file: file(),
        at_unix_seconds: 10,
        kind: AccessKind::RandomRead,
        bytes: 42,
    };
    let mut profile = AccessProfile::observe(None, event).unwrap();
    for _ in 1..=3 {
        event.file.length += 1;
        event.at_unix_seconds += 1;
        event.kind = AccessKind::Write;
        profile = AccessProfile::observe(Some(profile), event).unwrap();
    }
    assert_eq!(profile.reads, 0);
    assert_eq!(profile.writes, 3);
    assert!(profile.is_consistent());
}
