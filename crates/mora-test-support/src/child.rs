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

/// Runs `command`, a [`child_test`], and passes when the child does.
///
/// # Panics
///
/// When the child cannot be started, or fails: the message is what it
/// wrote to stdout and stderr.
pub fn assert_child_passes(command: &mut Command) {
    let child = command
        .output()
        .unwrap_or_else(|error| panic!("the child test: {error}"));
    assert!(
        child.status.success(),
        "{}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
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
