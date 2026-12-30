//! A cache entry the reader accepts decodes to a checked body table, and
//! every other input is refused without a panic (spec §14.15, §20.1).
//!
//! The reader is the one a build uses, run as a fixed producer.
//! Bit 0 of the first byte selects a whole entry. When clear, the reader
//! frames and hashes the payload. Bit 1 selects the sample with constants
//! instead of the shipped standard library. The other bits are ignored.

#![no_main]

use libfuzzer_sys::fuzz_target;
use mora_driver::test_support::StdCacheSample;

fuzz_target!(|data: &[u8]| {
    StdCacheSample::accepts_fuzz_input(data);
});
