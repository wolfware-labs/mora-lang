//! What a build instrumented for coverage needs from the paths that end the
//! process without exiting.

/// Writes the counts of a build instrumented for coverage, which it writes
/// only when the process exits, before the process ends another way: by an
/// abort, `_exit` or a signal. The tests of those paths run them in child
/// processes. The writer is not async-signal-safe; a signal handler calls
/// it all the same, which only instrumented builds do. A macro, which
/// cargo-mutants leaves alone, since no `cargo test` build compiles its body.
macro_rules! write_coverage_counts {
    () => {
        #[cfg(coverage)]
        {
            unsafe extern "C" {
                /// The profiler runtime's writer of the counts, linked into
                /// every instrumented build.
                fn __llvm_profile_write_file() -> i32;
            }
            // SAFETY: the writer has no preconditions; a failure loses
            // only counts.
            let _ = unsafe { __llvm_profile_write_file() };
        }
    };
}
pub(crate) use write_coverage_counts;
