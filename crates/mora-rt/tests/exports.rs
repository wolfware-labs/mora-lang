//! Every `mora_pal_*` function of the hosted layer, called through the core
//! from a binary that links `mora-rt` as a dependency, as a program does,
//! and the output, formatting, string and panic entry points compiled code
//! and `Std` call.
//!
//! The unit tests of `mora-rt` call the same functions from a build of the
//! crate of their own. A coverage report keeps, for each exported function,
//! the record of the first binary whose build the profile holds, and every
//! binary that links `mora-rt` as a dependency holds the functions of that
//! build. Calling each one here counts its line whichever build's record is
//! kept.

// Test code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// Calls into `mora-rt`, a crate allowed `unsafe` code (CONTRIBUTING.md).
#![allow(unsafe_code)]

use std::process::Output;

use mora_rt_core::pal;
use mora_rt_core::string::MoraString;
use mora_test_support::{child_test, only_in_child};
// Defines the `mora_pal_*` functions the core calls.
use mora_rt as _;

#[path = "../src/test_util/abort_status.rs"]
mod abort_status;

use abort_status::aborted;

/// Set in the child processes of the tests of this file.
const CHILD_ENV: &str = "MORA_RT_EXPORTS_CHILD";

#[test]
fn memory_round_trips() {
    let size = pal::good_size(24, 8);
    assert!(size >= 24);
    // SAFETY: non-zero sizes and a power-of-two alignment; the block is used
    // only within its size and freed with the size of its last resize.
    unsafe {
        let block = pal::alloc(size, 8).unwrap();
        block.as_ptr().write_bytes(7, size);
        let block = pal::realloc(block, size, 8, 2 * size).unwrap();
        assert_eq!(*block.as_ptr().add(size - 1), 7);
        pal::free(block, 2 * size, 8);
    }
}

#[test]
fn the_clock_reads_across_a_wait() {
    let first = pal::now().unwrap();
    pal::wait(Some(0));
    assert!(pal::now().unwrap() >= first);
}

#[test]
fn the_output_entry_points_take_an_empty_write_and_a_flush() {
    // Nothing to write: the pointer is not read, and the streams of the test
    // get nothing. What reaches each stream is tested in `mora-rt`.
    // SAFETY: a length of 0.
    unsafe {
        mora_rt::output::mora_rt_write_stdout(std::ptr::null(), 0);
        mora_rt::output::mora_rt_write_stderr(std::ptr::null(), 0);
    }
    mora_rt::output::mora_rt_flush();
}

#[test]
fn the_format_entry_points_build_a_string_and_print_nothing_empty() {
    use mora_rt::format::{
        mora_rt_format_begin, mora_rt_format_char, mora_rt_format_end, mora_rt_format_f32,
        mora_rt_format_f64, mora_rt_format_i64, mora_rt_format_print, mora_rt_format_string,
        mora_rt_format_u64,
    };
    let name = mora_rt::string::new_string(b"x");
    let handle = mora_rt_format_begin(8);
    mora_rt_format_i64(handle, -1);
    mora_rt_format_u64(handle, 2);
    mora_rt_format_f32(handle, 0.5);
    mora_rt_format_f64(handle, 1.5);
    mora_rt_format_char(handle, 'c' as i32);
    let mut out = MoraString::EMPTY;
    // SAFETY: `name` is a live string and `out` a string to write.
    unsafe {
        mora_rt_format_string(handle, &name);
        mora_rt_format_end(handle, &mut out);
    }
    // SAFETY: an inline string needs no object.
    assert_eq!(unsafe { out.as_bytes() }, b"-120.51.5cx");
    // An empty text with no newline: the test's stdout gets nothing. What
    // a print writes is tested in `mora-rt`.
    mora_rt_format_print(mora_rt_format_begin(0), 0);
}

#[test]
fn the_string_length_entry_point_reads_the_length() {
    let name = mora_rt::string::new_string(b"Ada");
    // SAFETY: `name` is a live string.
    assert_eq!(unsafe { mora_rt::string::mora_rt_string_length(&name) }, 3);
}

#[test]
fn the_panic_entry_points_of_std_end_the_process_with_101() {
    for (test, message) in [
        ("child_panics_with_a_message", "boom"),
        ("child_reaches_unreachable_code", "entered unreachable code"),
        ("child_reaches_a_todo", "not yet implemented"),
    ] {
        let out = child(test);
        assert_eq!(out.status.code(), Some(101), "{test}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.starts_with(&format!("panic at f.mr:1:2: {message}\n")),
            "{stderr}"
        );
    }
}

#[test]
#[ignore = "runs in a child process"]
fn child_panics_with_a_message() {
    only_in_child(CHILD_ENV, || {
        let message = mora_rt::string::new_string(b"boom");
        // SAFETY: the file comes from a live slice and the message is live.
        unsafe { mora_rt::panic::mora_rt_panic_message(c"f.mr".as_ptr().cast(), 4, 1, 2, &message) }
    });
}

#[test]
#[ignore = "runs in a child process"]
fn child_reaches_unreachable_code() {
    only_in_child(CHILD_ENV, || {
        // SAFETY: the file comes from a live slice.
        unsafe { mora_rt::panic::mora_rt_panic_unreachable(c"f.mr".as_ptr().cast(), 4, 1, 2) }
    });
}

#[test]
#[ignore = "runs in a child process"]
fn child_reaches_a_todo() {
    only_in_child(CHILD_ENV, || {
        // SAFETY: the file comes from a live slice.
        unsafe { mora_rt::panic::mora_rt_panic_todo(c"f.mr".as_ptr().cast(), 4, 1, 2) }
    });
}

/// Runs the ignored test `test` of this file in a child process, with
/// `MORA_BACKTRACE` cleared, and returns what it wrote and how it ended.
fn child(test: &str) -> Output {
    child_test(test, CHILD_ENV)
        .env_remove(mora_rt::BACKTRACE_SETTING)
        .output()
        .unwrap()
}

#[test]
fn a_diagnostic_then_an_abort_end_the_process() {
    let out = child("child_writes_and_aborts");
    assert!(aborted(out.status), "{}", out.status);
    assert_eq!(String::from_utf8_lossy(&out.stderr), "written\n");
}

#[test]
#[ignore = "runs in a child process"]
fn child_writes_and_aborts() {
    only_in_child(CHILD_ENV, || {
        pal::write_diagnostic(b"written\n");
        pal::abort();
    });
}

#[test]
fn a_panic_ends_the_process_with_101() {
    let out = child("child_panics");
    assert_eq!(out.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&out.stderr);
    // The debug runtime prints a backtrace after the text.
    if mora_rt::DEBUG {
        assert!(
            stderr.starts_with("panic: written\nbacktrace:\n"),
            "{stderr}"
        );
    } else {
        assert_eq!(stderr, "panic: written\n");
    }
}

#[test]
#[ignore = "runs in a child process"]
fn child_panics() {
    only_in_child(CHILD_ENV, || pal::panic(b"panic: written\n"));
}
