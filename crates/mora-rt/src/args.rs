//! The process arguments (§13.8, D-160): collected as the process starts and
//! kept as text for its life. A `string` holds valid UTF-8 (§13.4), so an
//! argument that is not valid text is converted, never kept as it is.

use std::ffi::{CStr, c_char, c_int};
use std::sync::OnceLock;

/// The arguments, stored once, by the first [`crate::run_entry`] of the
/// process.
static KEPT: OnceLock<Box<[Box<str>]>> = OnceLock::new();

/// Keeps `args` for the life of the process. A process starts once, so
/// only the first call counts; a process that runs programs through the JIT
/// passes no arguments to each.
pub(crate) fn keep(args: Box<[Box<str>]>) {
    let _ = KEPT.set(args);
}

/// The arguments the runtime keeps, the program's name first: none before
/// the process starts the program, and none in a process that runs programs
/// through the JIT. `args` reaches the entry point with M2.3.
pub fn kept() -> &'static [Box<str>] {
    KEPT.get().map_or(&[], |args| args)
}

/// An argument given as bytes (Linux and macOS) as text: each maximal
/// ill-formed part of the bytes becomes one U+FFFD.
pub fn text_of_bytes(bytes: &[u8]) -> Box<str> {
    String::from_utf8_lossy(bytes).into()
}

/// An argument given as UTF-16 (Windows) as text: each unpaired surrogate
/// becomes one U+FFFD.
pub fn text_of_utf16(units: &[u16]) -> Box<str> {
    String::from_utf16_lossy(units).into_boxed_str()
}

/// The arguments the C runtime passes to `main` on Linux and macOS, as
/// text: `argc` strings at `argv`, or none when `argc` is not positive.
///
/// # Safety
///
/// When `argc` is positive, `argv` points to `argc` pointers, each to a
/// string that ends with a 0 byte, as the C runtime passes them.
pub unsafe fn collect_c(argc: c_int, argv: *const *const c_char) -> Box<[Box<str>]> {
    let count = usize::try_from(argc).unwrap_or(0);
    (0..count)
        .map(|index| {
            // SAFETY: the caller guarantees `argc` pointers to strings that
            // end with a 0 byte.
            let arg = unsafe { CStr::from_ptr(*argv.add(index)) };
            text_of_bytes(arg.to_bytes())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::process;

    use super::*;
    use crate::entry::run_entry;
    use crate::test_util::{child, only_in_child};

    /// `texts` as the arguments a caller passes.
    fn boxed(texts: &[&str]) -> Box<[Box<str>]> {
        texts.iter().map(|&text| text.into()).collect()
    }

    #[test]
    fn bytes_that_are_text_arrive_unchanged() {
        for text in ["", "prog", "h\u{e9}llo \u{20ac} \u{1F600}", "\u{FFFD}"] {
            assert_eq!(&*text_of_bytes(text.as_bytes()), text);
        }
    }

    #[test]
    fn each_maximal_ill_formed_part_of_the_bytes_is_one_replacement_character() {
        // Bytes that start no sequence are one part each.
        assert_eq!(&*text_of_bytes(b"a\xFFb\xFE"), "a\u{FFFD}b\u{FFFD}");
        // A sequence cut short is one part.
        assert_eq!(&*text_of_bytes(b"a\xF0\x9F\x92b"), "a\u{FFFD}b");
        assert_eq!(&*text_of_bytes(b"\xE2\x82"), "\u{FFFD}");
        // An overlong encoding is ill-formed from its first byte.
        assert_eq!(&*text_of_bytes(b"\xC0\xAF"), "\u{FFFD}\u{FFFD}");
        assert_eq!(&*text_of_bytes(b"\xE0\x80\xAF"), "\u{FFFD}\u{FFFD}\u{FFFD}");
        // A surrogate encoded in UTF-8 is too.
        assert_eq!(&*text_of_bytes(b"\xED\xA0\x80"), "\u{FFFD}\u{FFFD}\u{FFFD}");
        // A byte past the end of Unicode.
        assert_eq!(
            &*text_of_bytes(b"\xF4\x90\x80\x80"),
            "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"
        );
    }

    #[test]
    fn utf16_that_is_text_arrives_unchanged() {
        for text in ["", "prog", "h\u{e9}llo \u{20ac} \u{1F600}", "\u{FFFD}"] {
            let units: Vec<u16> = text.encode_utf16().collect();
            assert_eq!(&*text_of_utf16(&units), text);
        }
    }

    #[test]
    fn each_unpaired_surrogate_is_one_replacement_character() {
        // A high surrogate at the end, and before a unit that is not a low
        // one.
        assert_eq!(&*text_of_utf16(&[0x61, 0xD800]), "a\u{FFFD}");
        assert_eq!(&*text_of_utf16(&[0xD800, 0x62]), "\u{FFFD}b");
        // A low surrogate with no high one before it.
        assert_eq!(&*text_of_utf16(&[0xDC00, 0x62]), "\u{FFFD}b");
        // Two high surrogates: the first is unpaired, the second pairs.
        assert_eq!(
            &*text_of_utf16(&[0xD800, 0xD83D, 0xDE00]),
            "\u{FFFD}\u{1F600}"
        );
        assert_eq!(&*text_of_utf16(&[0xDC00, 0xD800]), "\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn the_arguments_of_main_are_collected_in_order() {
        let args = [b"prog".as_slice(), b"", b"a\xFFb"].map(|arg| CString::new(arg).unwrap());
        let mut argv: Vec<*const c_char> = args.iter().map(|arg| arg.as_ptr()).collect();
        // The C runtime ends the list with a null pointer, which `argc` leaves out.
        argv.push(std::ptr::null());
        // SAFETY: `argv` holds `argc` pointers to strings that end with a 0
        // byte, alive for the call.
        let collected = unsafe { collect_c(3, argv.as_ptr()) };
        assert_eq!(collected, boxed(&["prog", "", "a\u{FFFD}b"]));
    }

    #[test]
    fn no_count_collects_no_arguments() {
        // SAFETY: no pointer is read when `argc` is not positive.
        unsafe {
            assert!(collect_c(0, std::ptr::null()).is_empty());
            assert!(collect_c(-1, std::ptr::null()).is_empty());
        }
    }

    #[test]
    fn the_entry_keeps_the_first_arguments_it_is_given() {
        let out = child("args::tests::child_keeps_arguments");
        assert_eq!(out.status.code(), Some(0), "{out:?}");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_keeps_arguments() {
        only_in_child(|| {
            assert!(kept().is_empty());
            let code = run_entry(boxed(&["prog", "a\u{FFFD}"]), || {
                i32::from(kept() != &*boxed(&["prog", "a\u{FFFD}"]))
            });
            assert_eq!(code, 0);
            // A second start keeps the first one's arguments.
            assert_eq!(run_entry(boxed(&["other"]), || 0), 0);
            assert_eq!(kept(), &*boxed(&["prog", "a\u{FFFD}"]));
            process::exit(0)
        });
    }
}
