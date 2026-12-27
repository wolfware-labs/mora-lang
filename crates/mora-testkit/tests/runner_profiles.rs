#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn the_release_runner_accepts_a_dev_case_that_selects_its_runtime() {
    let mut runner = Command::new(env!("CARGO_BIN_EXE_jit-runner"))
        .args(["case.mr", "dev"])
        .env_remove(mora_rt::BACKTRACE_SETTING)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let case = include_str!("../../../tests/run/manifest_runtime.mr");
    runner
        .stdin
        .take()
        .unwrap()
        .write_all(case.as_bytes())
        .unwrap();
    let output = runner.wait_with_output().unwrap();
    let stderr = String::from_utf8(output.stderr)
        .unwrap()
        .replace("\r\n", "\n");
    assert_eq!(output.status.code(), Some(101), "{stderr}");
    assert!(output.stdout.is_empty());
    assert_eq!(stderr, "panic at src/Program.mr:9:1: selected runtime\n");
}
