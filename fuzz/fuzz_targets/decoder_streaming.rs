#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| ferrite_kv_fuzz::decoder_streaming(data));
