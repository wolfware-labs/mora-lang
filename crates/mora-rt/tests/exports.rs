//! Every `mora_pal_*` function of the hosted layer, called through the core
//! from a binary that links `mora-rt` as a dependency, as a program does,
//! and the output entry points compiled code calls.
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

use std::process::{Command, Output};

use mora_rt_core::pal;
// Defines the `mora_pal_*` functions the core calls.
use mora_rt as _;

#[path = "../src/test_util/abort_status.rs"]
mod abort_status;

use abort_status::aborted;

/// Set in the child processes of [`a_diagnostic_then_an_abort_end_the_process`]
/// and [`a_panic_ends_the_process_with_101`].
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

/// Runs the ignored test `test` of this file in a child process, with
/// `MORA_BACKTRACE` cleared, and returns what it wrote and how it ended.
fn child(test: &str) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--ignored", "--nocapture"])
        .env(CHILD_ENV, "1")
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
    if std::env::var_os(CHILD_ENV).is_some() {
        pal::write_diagnostic(b"written\n");
        pal::abort();
    }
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
    if std::env::var_os(CHILD_ENV).is_some() {
        pal::panic(b"panic: written\n");
    }
}
