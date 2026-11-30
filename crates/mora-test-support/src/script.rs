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
}
