//! Running the program (§13.8): the process entry point and the JIT both go
//! through [`run_entry`].

use std::io::Write;

/// Runs `main`, which calls the program's `__mora_main`, and returns its
/// exit code. The process arguments `args`, collected by the caller, are
/// kept (§13.8), stdout and stderr are set up and `MORA_BACKTRACE` is read
/// before the program runs, and stdout is flushed after. The process entry
/// point passes the arguments it was started with; the JIT passes none.
///
/// The panic path flushes stdout and writes to stderr, and must work when
/// memory has run out, so whatever those first allocate is allocated here,
/// before the program runs: getting stdout the first time allocates its
/// buffer, and on targets whose locks are not futexes, such as macOS, the
/// first lock of each stream allocates the lock itself.
pub fn run_entry(args: Box<[Box<str>]>, main: impl FnOnce() -> i32) -> i32 {
    crate::stack_overflow::prepare_thread();
    crate::args::keep(args);
    let mut stdout = std::io::stdout();
    drop(stdout.lock());
    drop(std::io::stderr().lock());
    crate::backtraces::read_setting();
    let code = main();
    // Output the program buffered must not be lost, and nothing is left to
    // report it to if stdout is gone.
    let _ = stdout.flush();
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_code_is_the_one_main_returns() {
        for code in [0, 3, 101] {
            assert_eq!(run_entry(Box::new([]), || code), code);
        }
    }

    /// Unix keeps the low 8 bits of an exit code, so the `int` result 300
    /// ends the process with 44 (§4.6).
    #[cfg(unix)]
    #[test]
    fn an_exit_code_out_of_the_os_range_is_truncated() {
        let out = crate::test_util::child("entry::tests::child_returns_300");
        assert_eq!(out.status.code(), Some(44), "{out:?}");
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "runs in a child process"]
    fn child_returns_300() {
        crate::test_util::only_in_child(|| std::process::exit(run_entry(Box::new([]), || 300)));
    }
}
