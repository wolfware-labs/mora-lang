//! Panics (§11.4): the text a panic prints, formatted as it is written,
//! with no heap, and handed to the platform, which ends the process.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::line::Stream;
use crate::pal;

/// Set by the first panic of the process. A second panic, raised while the
/// first is being printed or on another thread, ends the process at once.
/// Only the swap that sets it reads it, so `Relaxed` is enough: the swap is
/// one atomic step, and exactly one panic sees it unset.
static PANICKING: AtomicBool = AtomicBool::new(false);

/// Whether the panic being raised is for out of memory. Set before the
/// panic's text is written, and read by the platform on the same thread
/// ([`panicking_for_out_of_memory`]), so `Relaxed` is enough.
static OUT_OF_MEMORY: AtomicBool = AtomicBool::new(false);

/// Where in the source a panic was raised.
#[derive(Clone, Copy, Debug)]
pub struct Location<'a> {
    /// The file's path, in UTF-8; an invalid sequence prints as U+FFFD.
    pub file: &'a [u8],
    /// The line, from 1.
    pub line: u32,
    /// The column, from 1.
    pub column: u32,
}

/// Bytes shown as text: each maximal ill-formed part of them prints as
/// U+FFFD, and the rest as it is.
#[derive(Clone, Copy, Debug)]
pub struct Lossy<'a>(pub &'a [u8]);

impl fmt::Display for Lossy<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            f.write_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                f.write_char(char::REPLACEMENT_CHARACTER)?;
            }
        }
        Ok(())
    }
}

/// Panics with `message` at `location`: prints
/// `panic at <file>:<line>:<column>: <message>`.
pub fn panic_at(location: Location<'_>, message: fmt::Arguments<'_>) -> ! {
    let Location { file, line, column } = location;
    raise(
        format_args!("panic at {}:{line}:{column}: {message}\n", Lossy(file)),
        false,
    )
}

/// Panics with `message`, which has no source location: prints
/// `panic: <message>`.
pub fn panic_without_location(message: fmt::Arguments<'_>) -> ! {
    raise(format_args!("panic: {message}\n"), false)
}

/// Panics because the platform has no memory for a block of `size` bytes:
/// prints `panic: out of memory allocating <size> bytes`, with no backtrace.
pub fn out_of_memory(size: usize) -> ! {
    raise(
        format_args!("panic: out of memory allocating {size} bytes\n"),
        true,
    )
}

/// Whether the panic being raised is for out of memory, which the platform
/// asks before it prints a backtrace, since symbolizing one needs the heap.
pub fn panicking_for_out_of_memory() -> bool {
    OUT_OF_MEMORY.load(Ordering::Relaxed)
}

/// Whether a panic has been raised. A stack overflow while it is printed
/// ends the process without a second message (§11.4). One atomic load, so
/// a signal handler may call it.
pub fn panicking() -> bool {
    PANICKING.load(Ordering::Relaxed)
}

/// Writes `text` as it is formatted and ends the process through
/// `mora_pal_panic`; `out_of_memory` says whether the panic is for out of
/// memory. A second panic aborts at once, without writing anything, since
/// the first may be the one that cannot be printed.
fn raise(text: fmt::Arguments<'_>, out_of_memory: bool) -> ! {
    if PANICKING.swap(true, Ordering::Relaxed) {
        pal::abort();
    }
    OUT_OF_MEMORY.store(out_of_memory, Ordering::Relaxed);
    let mut stream = Stream::new(pal::write_diagnostic);
    // Writing to the stream never fails; a `Display` that fails only stops
    // the text short.
    let _ = stream.write_fmt(text);
    pal::panic(stream.rest())
}

/// Forgets the panic the fake platform ended a test thread for, so that the
/// next test can raise one.
#[cfg(test)]
pub(crate) fn reset() {
    PANICKING.store(false, Ordering::Relaxed);
    OUT_OF_MEMORY.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::string::String;
    use std::vec::Vec;
    use std::{format, vec};

    use super::*;
    use crate::pal::tests::{Ending, ending};

    /// The ending of a panic that wrote `text`.
    fn panicked(text: &str, out_of_memory: bool) -> Ending {
        Ending::Panic {
            text: text.as_bytes().to_vec(),
            out_of_memory,
        }
    }

    #[test]
    fn a_panic_without_a_location_prints_its_message() {
        assert_eq!(
            ending(|| panic_without_location(format_args!("boom {}", 3))),
            panicked("panic: boom 3\n", false)
        );
    }

    #[test]
    fn a_panic_at_a_location_names_it() {
        let location = Location {
            file: b"src/Program.mr",
            line: 3,
            column: 9,
        };
        assert_eq!(
            ending(move || panic_at(location, format_args!("boom"))),
            panicked("panic at src/Program.mr:3:9: boom\n", false)
        );
    }

    #[test]
    fn a_long_message_is_printed_whole() {
        let message: String = (0..1000)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let expected = format!("panic: {message}\n");
        assert_eq!(
            ending(move || panic_without_location(format_args!("{message}"))),
            panicked(&expected, false)
        );
    }

    /// What [`panicking`] said before the panic and while its text was
    /// formatted.
    static SEEN: [AtomicBool; 2] = [AtomicBool::new(true), AtomicBool::new(false)];

    /// Records what [`panicking`] says while it is printed.
    struct RecordsPanicking;

    impl fmt::Display for RecordsPanicking {
        fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
            SEEN[1].store(panicking(), Ordering::Relaxed);
            Ok(())
        }
    }

    #[test]
    fn a_panic_is_seen_from_when_it_is_raised() {
        let ending = ending(|| {
            SEEN[0].store(panicking(), Ordering::Relaxed);
            panic_without_location(format_args!("boom{RecordsPanicking}"))
        });
        assert_eq!(ending, panicked("panic: boom\n", false));
        assert!(!SEEN[0].load(Ordering::Relaxed), "a panic before the first");
        assert!(SEEN[1].load(Ordering::Relaxed), "no panic while printing");
    }

    #[test]
    fn an_out_of_memory_panic_names_the_size_and_says_what_it_is() {
        assert_eq!(
            ending(|| out_of_memory(52)),
            panicked("panic: out of memory allocating 52 bytes\n", true)
        );
        assert!(!panicking_for_out_of_memory());
    }

    /// Panics again when it is printed.
    struct PanicsAgain;

    impl fmt::Display for PanicsAgain {
        fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
            panic_without_location(format_args!("second"))
        }
    }

    #[test]
    fn a_second_panic_while_the_first_is_printed_aborts_without_a_message() {
        assert_eq!(
            ending(|| panic_without_location(format_args!("first {PanicsAgain}"))),
            Ending::Abort {
                written: Vec::new()
            }
        );
    }

    #[test]
    fn a_long_first_panic_keeps_what_it_wrote_before_the_second() {
        let long = "x".repeat(crate::line::LINE_BYTES);
        let ending = ending(move || panic_without_location(format_args!("{long}{PanicsAgain}")));
        let mut written = b"panic: ".to_vec();
        written.extend(vec![b'x'; crate::line::LINE_BYTES - written.len()]);
        assert_eq!(ending, Ending::Abort { written });
    }

    /// `bytes` as [`Lossy`] prints them.
    fn lossy(bytes: &[u8]) -> String {
        format!("{}", Lossy(bytes))
    }

    #[test]
    fn lossy_text_replaces_each_maximal_ill_formed_part() {
        assert_eq!(lossy(b"src/a.mr"), "src/a.mr");
        assert_eq!(lossy(b""), "");
        // A sequence cut short is one part.
        assert_eq!(lossy(b"a\xF0\x9F\x92b"), "a\u{FFFD}b");
        // Bytes that start no sequence are one part each.
        assert_eq!(lossy(b"\xFF\xFE"), "\u{FFFD}\u{FFFD}");
        // An overlong encoding is ill-formed from its first byte.
        assert_eq!(lossy(b"\xC0\xAF"), "\u{FFFD}\u{FFFD}");
        assert_eq!(lossy("é\u{20ac}".as_bytes()), "é\u{20ac}");
    }

    #[test]
    fn a_panic_at_a_file_that_is_not_text_prints_it_lossily() {
        let location = Location {
            file: b"src/\xFFa.mr",
            line: 1,
            column: 2,
        };
        assert_eq!(
            ending(move || panic_at(location, format_args!("boom"))),
            panicked("panic at src/\u{FFFD}a.mr:1:2: boom\n", false)
        );
    }
}
