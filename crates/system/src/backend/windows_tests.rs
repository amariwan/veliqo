use super::*;
#[test]
fn feature_flags_are_per_volume() {
    let ntfs = features(
        "NTFS",
        FILE_FILE_COMPRESSION | FILE_PERSISTENT_ACLS | FILE_NAMED_STREAMS,
    );
    assert_eq!(ntfs.compression, Support::Conditional);
    assert_eq!(ntfs.block_clone, Support::Unsupported);
    assert_eq!(ntfs.named_streams, Some(true));
    assert_eq!(
        features("ReFS", FILE_SUPPORTS_BLOCK_REFCOUNTING).block_clone,
        Support::Conditional
    );
    assert_eq!(features("ReFS", 0).block_clone, Support::Unsupported);
    assert_eq!(features("exFAT", 0).compression, Support::Unsupported);
    assert_eq!(size_of::<DuplicateExtentsData>(), 32);
    assert_eq!(std::mem::offset_of!(DuplicateExtentsData, byte_count), 24);
}
