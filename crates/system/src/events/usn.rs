//! Bounds-checked decoder for NTFS USN_RECORD_V2 buffers.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Record {
    pub file_id: u64,
    pub usn: i64,
    pub reason: u32,
    pub attributes: u32,
}

fn number<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    bytes.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

/// The first eight bytes contain the next USN. Unknown record versions and
/// malformed offsets invalidate the entire batch.
pub(super) fn decode(bytes: &[u8]) -> Option<(i64, Vec<Record>)> {
    let next = i64::from_le_bytes(number(bytes, 0)?);
    let mut records = Vec::new();
    let mut rest = bytes.get(8..)?;
    while !rest.is_empty() {
        let length = u32::from_le_bytes(number(rest, 0)?) as usize;
        if length < 60 || !length.is_multiple_of(8) {
            return None;
        }
        let record = rest.get(..length)?;
        if u16::from_le_bytes(number(record, 4)?) != 2 {
            return None;
        }
        let name_len = u16::from_le_bytes(number(record, 56)?) as usize;
        let name_offset = u16::from_le_bytes(number(record, 58)?) as usize;
        if name_offset < 60
            || !name_offset.is_multiple_of(2)
            || !name_len.is_multiple_of(2)
            || name_offset.checked_add(name_len)? > length
        {
            return None;
        }
        records.push(Record {
            file_id: u64::from_le_bytes(number(record, 8)?),
            usn: i64::from_le_bytes(number(record, 24)?),
            reason: u32::from_le_bytes(number(record, 40)?),
            attributes: u32::from_le_bytes(number(record, 52)?),
        });
        rest = rest.get(length..)?;
    }
    Some((next, records))
}

#[cfg(test)]
#[path = "usn_tests.rs"]
mod tests;
