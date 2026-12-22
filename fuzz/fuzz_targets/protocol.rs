#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|input: &[u8]| {
    if input.len() <= 4096 {
        pulsedb::verification::check_protocol(input);
    }
});
