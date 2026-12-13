//! Shell scripts a test writes and then runs, on Unix.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes `body` at `path` as an executable `/bin/sh` script, `path`'s
/// folder made when missing.
///
/// A child process writes the file, so this process never holds it open:
/// a process another test thread starts while this one wrote it would keep
/// the open file until it started its own program, and running the script
/// meanwhile would fail with "Text file busy".
///
/// # Panics
///
/// When the folder cannot be made or the script cannot be written.
pub fn write_script(path: &Path, body: &str) {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder).unwrap_or_else(|error| panic!("{}: {error}", folder.display()));
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("/bin/sh: {error}"));
    let mut stdin = writer.stdin.take().unwrap_or_else(|| panic!("no stdin"));
    stdin
        .write_all(format!("#!/bin/sh\n{body}").as_bytes())
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    drop(stdin);
    let status = writer
        .wait()
        .unwrap_or_else(|error| panic!("/bin/sh: {error}"));
    assert!(status.success(), "{}: {status}", path.display());
}

/// The output of the program `command` builds, a program this process wrote
/// (a built executable, a kept copy of one): while another thread's child,
/// forked before the file was closed, has not yet started its own program,
/// it holds the file open for writing, and on Linux running it fails with
/// "Text file busy" (macOS starts it anyway). The run is tried again, up to
/// 10 times 20 ms apart, as `mora run` waits for its own copy (D-165).
///
/// # Panics
///
/// When the program cannot be started, or is still busy after the tries.
pub fn output_of_written_program(mut command: impl FnMut() -> Command) -> std::process::Output {
    const TRIES: u32 = 10;
    for _ in 1..TRIES {
        match command().output() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result.unwrap_or_else(|error| panic!("{error}")),
        }
    }
    command()
        .output()
        .unwrap_or_else(|error| panic!("still busy after {TRIES} tries: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scratch;

    #[test]
    fn a_script_is_written_executable_and_can_be_written_again() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-test-support-script");
        let script = dir.join("bin").join("tool");
        for word in ["one", "two"] {
            write_script(&script, &format!("echo {word} \"$1\"\n"));
            let output = Command::new(&script).arg("x").output().unwrap();
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                format!("{word} x\n")
            );
        }
        assert_eq!(
            std::fs::read_to_string(&script).unwrap(),
            "#!/bin/sh\necho two \"$1\"\n"
        );
    }

    /// A program that is not there fails at once with its own error: only a
    /// program that is busy is tried again.
    #[test]
    fn a_missing_program_panics_with_its_own_error() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-test-support-missing");
        let program = dir.join("absent");
        let panic =
            std::panic::catch_unwind(|| output_of_written_program(|| Command::new(&program)))
                .unwrap_err();
        let message = panic.downcast_ref::<String>().unwrap();
        assert_eq!(message, "No such file or directory (os error 2)");
    }

    /// A program still open for writing runs once it is closed; on Linux,
    /// where it cannot start meanwhile ("Text file busy"), the run waits for
    /// that and gives up after its tries.
    #[test]
    fn a_program_still_open_for_writing_is_run_once_it_is_closed() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-test-support-busy");
        let program = dir.join("program");
        write_script(&program, "echo ran\n");

        let writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&program)
            .unwrap();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            drop(writer);
        });
        let output = output_of_written_program(|| Command::new(&program));
        closer.join().unwrap();
        assert_eq!(output.stdout, b"ran\n");

        // Only Linux refuses to start a program open for writing; macOS
        // starts it, so nothing there is busy for the run to give up on.
        #[cfg(target_os = "linux")]
        {
            let _writer = std::fs::OpenOptions::new()
                .write(true)
                .open(&program)
                .unwrap();
            let busy =
                std::panic::catch_unwind(|| output_of_written_program(|| Command::new(&program)));
            assert!(busy.is_err(), "a program that stays busy is not run");
        }
    }
}
