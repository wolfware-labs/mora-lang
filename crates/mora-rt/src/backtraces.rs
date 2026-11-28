//! Backtraces (§11.4): a panic prints one after its text in the debug
//! runtime, or when the process started with `MORA_BACKTRACE=1`, unless it
//! is for out of memory.

use std::ffi::OsStr;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use backtrace::Backtrace;
use mora_rt_core::DEBUG;
use mora_rt_core::panic::panicking_for_out_of_memory;

/// The environment variable that asks for backtraces (§11.4); tests that
/// expect a panic's exact text clear it in the processes they start.
pub const BACKTRACE_SETTING: &str = "MORA_BACKTRACE";

/// Whether the process started with backtraces asked for. Stored by
/// [`read_setting`] before the program runs, and every thread that panics
/// runs the program after that store (the thread's start orders them), so
/// `Relaxed` is enough.
static REQUESTED: AtomicBool = AtomicBool::new(false);

/// Reads `MORA_BACKTRACE` once, as the process starts (§13.1): a change
/// the program makes to its environment later does not count.
pub(crate) fn read_setting() {
    let value = std::env::var_os(BACKTRACE_SETTING);
    REQUESTED.store(requested(value.as_deref()), Ordering::Relaxed);
}

/// Whether `value`, the setting's value, asks for backtraces: only `1`
/// does (§11.4).
fn requested(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

/// Whether the panic being raised prints a backtrace: in the debug runtime
/// or when the process started asking for one, unless the panic is for out
/// of memory, since symbolizing a backtrace needs the heap.
pub(crate) fn wanted() -> bool {
    (DEBUG || REQUESTED.load(Ordering::Relaxed)) && !panicking_for_out_of_memory()
}

/// Writes a symbolized backtrace of the calling thread to stderr, after a
/// `backtrace:` line, in one write so that other output does not land
/// inside it.
pub(crate) fn print() {
    let text = format!("backtrace:\n{:?}", Backtrace::new());
    // Nothing is left to report a failed write to.
    let _ = std::io::stderr().write_all(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use mora_rt_core::alloc::mora_rt_alloc;
    use mora_rt_core::panic::panic_without_location;

    use super::*;
    use crate::entry::run_entry;
    use crate::panic::PANIC_EXIT_CODE;
    use crate::test_util::{child, child_with_backtraces, only_in_child, panic_text};

    #[test]
    fn the_setting_is_the_variable_the_spec_names() {
        // Every test that starts a process reads the name from the
        // constant, so this is the one check of the name itself (§11.4).
        assert_eq!(BACKTRACE_SETTING, "MORA_BACKTRACE");
    }

    #[test]
    fn only_the_value_1_asks_for_backtraces() {
        assert!(requested(Some(OsStr::new("1"))));
        for value in ["0", "", "true", " 1", "1 ", "01"] {
            assert!(!requested(Some(OsStr::new(value))), "{value:?}");
        }
        assert!(!requested(None));
    }

    #[test]
    fn a_panic_prints_a_backtrace_when_the_process_starts_asking_for_one() {
        let out = child_with_backtraces("backtraces::tests::child_panics_after_startup");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(panic_text(&stderr, true), "panic: boom\n");
        // The frames name the functions the panic came through.
        assert!(stderr.contains("child_panics_after_startup"), "{stderr}");
    }

    #[test]
    fn only_the_debug_runtime_prints_a_backtrace_unasked() {
        let out = child("backtraces::tests::child_panics_after_startup");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE));
        assert_eq!(
            panic_text(&String::from_utf8_lossy(&out.stderr), DEBUG),
            "panic: boom\n"
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_panics_after_startup() {
        only_in_child(|| {
            run_entry(Box::new([]), || {
                panic_without_location(format_args!("boom"))
            });
        });
    }

    #[test]
    fn an_out_of_memory_panic_prints_no_backtrace_even_when_asked() {
        let out = child_with_backtraces("backtraces::tests::child_runs_out_of_memory");
        assert_eq!(out.status.code(), Some(PANIC_EXIT_CODE));
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("panic: out of memory allocating {} bytes\n", usize::MAX - 4)
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_runs_out_of_memory() {
        only_in_child(|| {
            run_entry(Box::new([]), || {
                // SAFETY: the size is not zero and the alignment a power of
                // two; the platform refuses a request too large for a layout.
                let _ = unsafe { mora_rt_alloc(usize::MAX - 4, 8) };
                0
            });
        });
    }
}
