#![no_main]
use libfuzzer_sys::fuzz_target;
use veliqo_domain::JournalRecord;

fuzz_target!(|input: &[u8]| {
    if input.len() <= 65_536 && let Ok(record) = serde_json::from_slice::<JournalRecord>(input) {
        // A successfully parsed record must round trip without losing data.
        let encoded = serde_json::to_vec(&record).expect("serializable record");
        let decoded: JournalRecord = serde_json::from_slice(&encoded).expect("serialized record");
        assert_eq!(record, decoded);
    }
});
