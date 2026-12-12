//! A cache entry the reader accepts decodes to a checked body table, and
//! every other input is refused without a panic (spec §14.15, §20.1).
//!
//! The reader is the one a build uses, run as a fixed producer with a fixed
//! public key, so that the first byte can ask for the rest to be framed and
//! authenticated and arbitrary bytes reach the table decoder.

#![no_main]

use std::cell::OnceCell;

use libfuzzer_sys::fuzz_target;
use mora_driver::test_support::StdCacheSample;

thread_local! {
    static SAMPLE: OnceCell<StdCacheSample> = const { OnceCell::new() };
}

fuzz_target!(|data: &[u8]| {
    SAMPLE.with(|sample| {
        let sample = sample.get_or_init(StdCacheSample::default);
        sample.accepts_entry_bytes(data);
    });
});
