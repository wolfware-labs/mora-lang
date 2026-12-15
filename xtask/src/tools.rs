//! The environment names the programs the commands run. In tests, this module
//! also runs a program and returns its output or the reason it failed.

use std::env;
use std::ffi::OsString;
#[cfg(test)]
use std::process::Command;

/// `$CARGO`, which cargo sets for the commands it runs, or `cargo`.
pub fn cargo() -> OsString {
    from_env("CARGO", "cargo")
}

/// The command's standard output, or the reason it failed.
#[cfg(test)]
pub fn stdout_of(command: &mut Command) -> Result<String, String> {
    let output = command
        .output()
        .map_err(|err| format!("cannot run {command:?}: {err}"))?;
    if !output.status.success() {
        let status = match output.status.code() {
            Some(code) => format!("exit code {code}"),
            None => output.status.to_string(),
        };
        return Err(format!(
            "{command:?} failed with {status}:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|err| format!("{command:?} returned non-UTF-8 stdout: {err}"))
}

/// `$RUSTC`, or `rustc`.
pub fn rustc() -> OsString {
    from_env("RUSTC", "rustc")
}

/// `$CC`, or `cc`.
pub fn cc() -> OsString {
    from_env("CC", "cc")
}

fn from_env(variable: &str, default: &str) -> OsString {
    env::var_os(variable).unwrap_or_else(|| default.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_command_reports_its_exit_code_and_stderr() {
        let message = stdout_of(
            Command::new(cargo())
                .arg("--mora-no-such-option")
                .env("CARGO_TERM_COLOR", "never"),
        )
        .unwrap_err();
        assert!(message.contains("failed with exit code 1:\n"), "{message}");
        assert!(message.contains("unexpected argument"), "{message}");
    }

    #[test]
    fn a_missing_command_reports_its_name_and_io_error() {
        let dir = crate::paths::scratch("missing-command");
        let mut command = Command::new(dir.join("missing-tool"));
        let error = command.output().unwrap_err();
        let message = stdout_of(&mut command).unwrap_err();
        assert_eq!(message, format!("cannot run {command:?}: {error}"));
    }

    #[cfg(unix)]
    #[test]
    fn a_killed_command_reports_its_signal() {
        let message = stdout_of(Command::new("sh").args(["-c", "kill -9 $$"])).unwrap_err();
        assert!(message.contains("signal: 9"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_with_non_utf8_stdout_reports_the_encoding_error() {
        let message = stdout_of(Command::new("sh").args(["-c", r"printf '\377'"])).unwrap_err();
        assert!(message.contains("non-UTF-8 stdout"), "{message}");
    }

    #[test]
    fn programs_come_from_the_environment_or_a_default() {
        assert_eq!(from_env("MORA_XTASK_NEVER_SET", "fallback"), "fallback");
        // Cargo sets `$CARGO` for the tests it runs.
        assert_eq!(cargo(), env::var_os("CARGO").unwrap());
        for (program, variable, default) in [(rustc(), "RUSTC", "rustc"), (cc(), "CC", "cc")] {
            assert_eq!(program, from_env(variable, default));
        }
    }
}
