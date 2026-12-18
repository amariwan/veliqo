use super::*;

fn batch() -> Vec<u8> {
    let mut bytes = vec![0; 72];
    bytes[..8].copy_from_slice(&200i64.to_le_bytes());
    let record = &mut bytes[8..];
    record[..4].copy_from_slice(&64u32.to_le_bytes());
    record[4..6].copy_from_slice(&2u16.to_le_bytes());
    record[8..16].copy_from_slice(&42u64.to_le_bytes());
    record[24..32].copy_from_slice(&100i64.to_le_bytes());
    record[40..44].copy_from_slice(&7u32.to_le_bytes());
    record[52..56].copy_from_slice(&32u32.to_le_bytes());
    record[56..58].copy_from_slice(&2u16.to_le_bytes());
    record[58..60].copy_from_slice(&60u16.to_le_bytes());
    bytes
}

#[test]
fn decodes_v2_and_rejects_malformed_records() {
    let bytes = batch();
    assert_eq!(
        decode(&bytes),
        Some((
            200,
            vec![Record {
                file_id: 42,
                usn: 100,
                reason: 7,
                attributes: 32,
            }]
        ))
    );
    for (offset, value) in [(8, 0), (12, 3), (64, 255), (66, 255)] {
        let mut damaged = bytes.clone();
        damaged[offset] = value;
        assert!(decode(&damaged).is_none());
    }
    for length in 0..bytes.len() {
        if length != 8 {
            assert!(decode(&bytes[..length]).is_none());
        }
    }
}
