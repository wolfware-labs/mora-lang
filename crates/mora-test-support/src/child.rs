//! A test of the running test binary, run again in a child process: for a
//! test that ends its process, or that needs an environment of its own.

use std::process::Command;

/// The command that runs the ignored test `test` of the running test
/// binary, alone and by its exact name, in a child process with the
/// environment variable `marker` set, which tells the test, through
/// [`only_in_child`], that it runs there.
pub fn child_test(test: &str, marker: &str) -> Command {
    let exe =
        std::env::current_exe().unwrap_or_else(|error| panic!("the running test binary: {error}"));
    let mut command = Command::new(exe);
    command
        .args([
            test,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(marker, "1");
    command
}

/// Runs `command`, a [`child_test`], and passes when the child ran one
/// test and it passed. A name that matches no test runs none, and the test
/// binary still exits with success, so the count is checked too.
///
/// # Panics
///
/// When the child cannot be started, fails, or ran no test or more than
/// one: the message is what it wrote to stdout and stderr.
pub fn assert_child_passes(command: &mut Command) {
    let child = command
        .output()
        .unwrap_or_else(|error| panic!("the child test: {error}"));
    let stdout = String::from_utf8_lossy(&child.stdout);
    let stderr = String::from_utf8_lossy(&child.stderr);
    assert!(child.status.success(), "{stdout}{stderr}");
    match passed(&stdout) {
        Some(1) => {}
        Some(0) | None => panic!("the child test ran no test:\n{stdout}{stderr}"),
        Some(count) => panic!("the child test ran {count} tests, not one:\n{stdout}{stderr}"),
    }
}

/// How many tests passed, by the last `test result: ok. <n> passed; ...`
/// line of a test binary's `stdout`; `None` when it has no such line.
fn passed(stdout: &str) -> Option<u64> {
    let summary = stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("test result: ok. "))?;
    summary
        .split("; ")
        .next()?
        .strip_suffix(" passed")?
        .parse()
        .ok()
}

/// Runs `body` only in the child process [`child_test`] started with
/// `marker`, so that the ignored test that holds it returns at once when it
/// runs on its own (`cargo test -- --ignored`).
pub fn only_in_child(marker: &str, body: impl FnOnce()) {
    if std::env::var_os(marker).is_some() {
        body();
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    const MARKER: &str = "MORA_TEST_SUPPORT_CHILD";

    #[test]
    fn a_child_runs_one_ignored_test_by_its_exact_name() {
        let command = child_test("child::tests::child_exits_with_7", MARKER);
        assert_eq!(command.get_program(), std::env::current_exe().unwrap());
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            args,
            [
                "child::tests::child_exits_with_7",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1"
            ]
            .map(OsStr::new)
        );
        let marker = command.get_envs().find(|(name, _)| *name == MARKER);
        assert_eq!(marker, Some((OsStr::new(MARKER), Some(OsStr::new("1")))));
    }

    #[test]
    fn the_child_runs_the_body_and_the_parent_does_not() {
        only_in_child(MARKER, || panic!("ran outside a child process"));
        let status = child_test("child::tests::child_exits_with_7", MARKER)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(7));
    }

    #[test]
    fn a_child_that_passes_passes() {
        assert_child_passes(&mut child_test("child::tests::child_passes", MARKER));
    }

    #[test]
    #[should_panic(expected = "the reason the child failed")]
    fn a_child_that_fails_panics_with_what_it_wrote() {
        assert_child_passes(&mut child_test("child::tests::child_fails", MARKER));
    }

    #[test]
    fn the_passed_count_is_read_from_the_summary_line() {
        let ok = "\nrunning 1 test\ntest a ... ok\n\n\
                  test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; \
                  9 filtered out; finished in 0.00s\n\n";
        assert_eq!(passed(ok), Some(1));
        assert_eq!(
            passed("test result: ok. 0 passed; 0 failed; 0 ignored"),
            Some(0)
        );
        assert_eq!(passed("test result: ok. 12 passed; 0 failed"), Some(12));
        // A test that prints a summary of its own comes before libtest's.
        assert_eq!(
            passed("test result: ok. 5 passed;\ntest result: ok. 1 passed; 0 failed"),
            Some(1)
        );
        assert_eq!(passed("test result: FAILED. 0 passed; 1 failed"), None);
        assert_eq!(passed("running 0 tests\n"), None);
    }

    /// A name that matches no test runs none, and libtest exits 0 then.
    #[test]
    #[should_panic(expected = "ran no test")]
    fn a_child_name_that_matches_no_test_panics() {
        assert_child_passes(&mut child_test("child::tests::no_such_child_test", MARKER));
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_passes() {
        only_in_child(MARKER, || {});
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_fails() {
        only_in_child(MARKER, || panic!("the reason the child failed"));
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_exits_with_7() {
        only_in_child(MARKER, || std::process::exit(7));
    }
}
