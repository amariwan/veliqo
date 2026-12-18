#![no_main]
use libfuzzer_sys::fuzz_target;
use veliqo_policy::PolicySnapshot;

fuzz_target!(|input: &[u8]| {
    if input.len() <= 65_536 && let Ok(text) = std::str::from_utf8(input) {
        let _ = PolicySnapshot::from_text(text);
    }
});
