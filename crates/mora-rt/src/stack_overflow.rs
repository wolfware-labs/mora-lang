//! Stack overflow (§13.10): a fault in the guard page of a thread's stack
//! is a panic. Its handler writes [`MESSAGE`] to stderr in one write and
//! ends the process at once with [`crate::panic::PANIC_EXIT_CODE`]: it
//! allocates nothing, does not flush stdout and prints no backtrace, since
//! the overflow can strike in the middle of any operation, a change to the
//! heap or to stdout's buffer included.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

/// Sets up the calling thread, and the process the first time, to report a
/// stack overflow. Every thread that runs the program calls it before the
/// program runs: it is cheap the second time on a thread.
#[cfg(unix)]
pub(crate) use unix::prepare_thread;
#[cfg(windows)]
pub(crate) use windows::prepare_thread;

/// Where the guard region of the calling thread's stack is, as
/// `prepare_thread` finds it the first time a thread calls it: its start and
/// end, empty when the system does not say where the stack is, or, for the
/// main thread on Linux, the stack's size limit, below the end of its
/// mapping, which the handler reads when a fault comes.
#[cfg(unix)]
pub use unix::guard_of_this_thread;

/// The end of the main thread's stack mapping, which the handler reads when
/// that thread faults on Linux.
#[cfg(target_os = "linux")]
pub use unix::read_stack_end;

/// Sets the calling thread's mask to the one a handler installed before the
/// runtime's asked for, as the handler does before it calls that handler.
#[cfg(unix)]
pub use unix::take_mask_of;

/// What the handler writes to stderr.
const MESSAGE: &[u8] = b"panic: stack overflow\n";

#[cfg(test)]
mod tests {
    use std::hint::black_box;

    use crate::entry::run_entry;
    use crate::panic::PANIC_EXIT_CODE;
    use crate::test_util::{child, forbid_allocation, only_in_child};

    /// Recurses until the stack runs out. The call goes through a pointer
    /// the compiler cannot see through, so it is neither a loop nor
    /// recursion it can prove endless.
    pub(super) fn recurse(depth: u32) -> i32 {
        let frame = black_box([depth; 32]);
        let deeper: fn(u32) -> i32 = black_box(recurse);
        deeper(frame[0] + 1).wrapping_add(frame[1].cast_signed())
    }

    #[test]
    fn an_overflow_is_a_panic_that_allocates_nothing_and_flushes_nothing() {
        let out = child("stack_overflow::tests::child_overflows");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE), "{}", out.status);
        // No backtrace in any runtime, and the output the program buffered
        // stays in its buffer.
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "panic: stack overflow\n"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(!stdout.contains("before"), "{stdout}");
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_overflows() {
        only_in_child(|| {
            run_entry(Box::new([]), || {
                // No newline: only a flush gets the text out of the buffer.
                print!("before");
                forbid_allocation();
                recurse(0)
            });
        });
    }
}
