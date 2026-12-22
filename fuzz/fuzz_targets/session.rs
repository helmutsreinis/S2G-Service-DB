#![no_main]
use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let mut data = Unstructured::new(input);
    let mut steps = Vec::new();
    while data.len() >= 3 && steps.len() < 32 {
        steps.push(data.arbitrary::<(u8, i16)>().unwrap());
    }
    if !steps.is_empty() {
        pulsedb::verification::check_session(&steps);
    }
});
