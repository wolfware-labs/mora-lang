//! Output (§13.1): the writes to the standard streams. `Std` prints
//! through `mora_rt_format_print` (`format.rs`), which writes here; the
//! entry points of this module write bytes to stdout and stderr and flush
//! stdout, for `Console`'s error output and flushing (M5.8). Stdout is line
//! buffered and stderr has no buffer, as the standard library's streams
//! are.

use std::io::Write;

use crate::panic::bytes;

/// Writes `bytes` to stdout. Nothing is left to report a failed write to.
pub(crate) fn write_stdout(bytes: &[u8]) {
    let _ = std::io::stdout().write_all(bytes);
}

/// Writes `bytes` and a newline to stdout under one lock, so that no other
/// thread's output lands between them. Nothing is left to report a failed
/// write to.
pub(crate) fn write_stdout_line(bytes: &[u8]) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(bytes);
    let _ = out.write_all(b"\n");
}

/// Writes the `len` UTF-8 bytes at `ptr` to stdout.
///
/// # Safety
///
/// `ptr` points to `len` readable bytes, or `len` is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_write_stdout(ptr: *const u8, len: usize) {
    // SAFETY: the caller guarantees `len` readable bytes at `ptr`.
    write_stdout(unsafe { bytes(ptr, len) });
}

/// Writes the `len` UTF-8 bytes at `ptr` to stderr.
///
/// # Safety
///
/// `ptr` points to `len` readable bytes, or `len` is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mora_rt_write_stderr(ptr: *const u8, len: usize) {
    // SAFETY: the caller guarantees `len` readable bytes at `ptr`.
    write_stderr(unsafe { bytes(ptr, len) });
}

/// The body of [`mora_rt_write_stderr`], apart from it for the reason
/// `mora_pal_alloc`'s body is (`pal.rs`): `tests/exports.rs` calls each
/// export.
#[inline]
fn write_stderr(bytes: &[u8]) {
    // Nothing is left to report a failed write to.
    let _ = std::io::stderr().write_all(bytes);
}

/// Writes out what stdout holds.
#[unsafe(no_mangle)]
pub extern "C" fn mora_rt_flush() {
    flush_stdout();
}

/// The body of [`mora_rt_flush`]; see [`write_stderr`] for why it is apart.
#[inline]
fn flush_stdout() {
    // Nothing is left to report a failed write to.
    let _ = std::io::stdout().flush();
}

#[cfg(test)]
mod tests {
    use std::process;

    use super::*;
    use crate::DEBUG;
    use crate::panic::mora_rt_panic;
    use crate::test_util::{child, child_with_one_stream, only_in_child, panic_text};

    /// Writes `text` to stdout through its entry point.
    fn out(text: &str) {
        // SAFETY: the pointer and length come from a live string slice.
        unsafe { mora_rt_write_stdout(text.as_ptr(), text.len()) }
    }

    /// Writes `text` to stderr through its entry point.
    fn err(text: &str) {
        // SAFETY: the pointer and length come from a live string slice.
        unsafe { mora_rt_write_stderr(text.as_ptr(), text.len()) }
    }

    #[test]
    fn each_stream_gets_what_is_written_to_it() {
        let out = child("output::tests::child_writes_to_both_streams");
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        // The test harness writes its own lines first.
        assert!(stdout.ends_with("to stdout\u{20ac}\n"), "{stdout}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "to stderr\n");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_writes_to_both_streams() {
        only_in_child(|| {
            out("to stdout\u{20ac}");
            // Nothing to write: the pointer is not read.
            // SAFETY: a length of 0.
            unsafe {
                mora_rt_write_stdout(std::ptr::null(), 0);
                mora_rt_write_stderr(std::ptr::null(), 0);
            }
            out("\n");
            err("to stderr\n");
            process::exit(0)
        });
    }

    #[test]
    fn a_newline_sends_stdout_to_the_stream_and_stderr_goes_at_once() {
        let (status, written) = child_with_one_stream("output::tests::child_writes_a_line");
        assert_eq!(status.code(), Some(0));
        // The text after the newline waits in the buffer until the exit.
        assert!(written.ends_with("line\nerror tail"), "{written}");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_writes_a_line() {
        only_in_child(|| {
            out("line\ntail");
            err("error ");
            process::exit(0)
        });
    }

    #[test]
    fn a_flush_writes_out_what_stdout_holds() {
        let (status, written) = child_with_one_stream("output::tests::child_flushes");
        assert_eq!(status.code(), Some(0));
        // Without the flush, the exit would write `before` last.
        assert!(written.ends_with("before after"), "{written}");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_flushes() {
        only_in_child(|| {
            // No newline: only a flush gets the text out of the buffer.
            out("before ");
            mora_rt_flush();
            err("after");
            process::exit(0)
        });
    }

    #[test]
    fn output_written_before_a_panic_comes_before_its_message() {
        let (status, written) = child_with_one_stream("output::tests::child_writes_then_panics");
        assert_eq!(status.code(), Some(101));
        assert!(
            panic_text(&written, DEBUG).ends_with("note panic at a.mr:1:2: boom\n"),
            "{written}"
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_writes_then_panics() {
        only_in_child(|| {
            // No newline: only a flush gets the text out of the buffer.
            out("note ");
            let (file, message) = ("a.mr", "boom");
            // SAFETY: both pointers and lengths come from live string slices.
            unsafe {
                mora_rt_panic(
                    file.as_ptr(),
                    file.len(),
                    1,
                    2,
                    message.as_ptr(),
                    message.len(),
                )
            }
        });
    }
}
