#[path = "../../tests/support/mod.rs"]
mod support;

use super::*;

#[cfg(unix)]
#[test]
fn launch_preserves_native_argument_bytes_and_signal_status() {
    use std::os::unix::ffi::OsStringExt;

    let args: Vec<OsString> = [
        OsString::from("-c"),
        OsString::from("test \"$1\" = --verbose && test \"$2\" = \"$(printf '\\377')\" || exit 99; kill -TERM $$"),
        OsString::from("mora-test"),
        OsString::from("--verbose"),
        OsString::from_vec(vec![0xff]),
    ].into_iter().collect();
    let status = launch(Path::new("/bin/sh"), &args).unwrap();
    assert_eq!(status, 143);
}

#[cfg(windows)]
#[test]
fn launch_preserves_all_windows_status_bits() {
    let args = ["/C", "exit", "/B", "305419896"].map(OsString::from);
    let status = launch(Path::new("cmd.exe"), &args).unwrap();
    assert_eq!(status, 305419896);
}

struct FailingWriter(io::ErrorKind);

impl Write for FailingWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(self.0.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn verbose_check_reports_output_failure_and_tolerates_a_closed_pipe() {
    let root = project("cli-verbose-check");
    for (kind, status) in [
        (io::ErrorKind::BrokenPipe, 0),
        (io::ErrorKind::StorageFull, 1),
    ] {
        assert_eq!(
            run_project(
                &root,
                ProjectCommand::Check,
                verbose(),
                &mut FailingWriter(kind)
            ),
            status,
            "{kind:?}"
        );
    }
}

fn project(name: &str) -> mora_test_support::Scratch {
    let root = mora_test_support::Scratch::in_temp(name);
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("mora.toml"), "[project]\nname = 'hello'\n").unwrap();
    std::fs::write(root.join("src/Program.mr"), "return 7;\n").unwrap();
    root
}

fn test_toolchain() -> io::Result<Toolchain> {
    support::development_lib(None).map(Toolchain::at)
}

struct BuildProgress<F>(F);

impl<F: FnMut() -> io::Result<()>> Write for BuildProgress<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.starts_with(b"built ") {
            (self.0)()?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn verbose() -> OutputOptions {
    OutputOptions {
        format: MessageFormat::Human,
        color: false,
        verbose: true,
    }
}

#[test]
fn final_build_progress_reports_failure_and_preserves_the_run_status_on_a_closed_pipe() {
    let root = project("cli-verbose-build");
    for (kind, status) in [
        (io::ErrorKind::BrokenPipe, 7),
        (io::ErrorKind::StorageFull, 1),
    ] {
        let mut attempted = false;
        let mut output = BuildProgress(|| {
            attempted = true;
            Err(kind.into())
        });
        assert_eq!(
            run_project_with_toolchain(
                &root,
                ProjectCommand::Run {
                    profile: ProfileName::Dev,
                    args: Vec::new()
                },
                verbose(),
                &mut output,
                test_toolchain,
            ),
            status,
            "{kind:?}"
        );
        assert!(attempted);
    }
}

#[test]
fn run_launches_its_own_build_when_another_build_publishes_first() {
    let root = project("cli-run-ownership");
    let mut replaced = false;
    let mut output = BuildProgress(|| {
        std::fs::write(root.join("src/Program.mr"), "return 9;\n").unwrap();
        let subsequent = run_project_with_toolchain(
            &root,
            ProjectCommand::Build {
                profile: ProfileName::Dev,
                target: None,
                emit: Some(Emit::Object),
            },
            OutputOptions {
                verbose: false,
                ..verbose()
            },
            &mut Vec::new(),
            test_toolchain,
        );
        assert_eq!(subsequent, 0);
        replaced = true;
        Ok(())
    });
    assert_eq!(
        run_project_with_toolchain(
            &root,
            ProjectCommand::Run {
                profile: ProfileName::Dev,
                args: Vec::new()
            },
            verbose(),
            &mut output,
            test_toolchain,
        ),
        7
    );
    assert!(replaced);
    let installed = root.join(format!("target/dev/hello{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(Command::new(installed).status().unwrap().code(), Some(9));
    assert_eq!(
        std::fs::read_dir(root.join("target/mora/tmp"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn reported_build_failures_keep_their_exit_classes() {
    use mora_codegen::CodegenError;

    for (error, status, message) in [
        (
            BuildError::Internal(CodegenError::Cranelift("backend fault".into())),
            101,
            "internal compiler error: code generation failed: backend fault",
        ),
        (
            BuildError::UnsupportedTarget(CodegenError::UnsupportedTarget {
                target: "example".into(),
                reason: "missing backend".into(),
            }),
            1,
            "the target `example` is not supported: missing backend",
        ),
        (
            BuildError::Write {
                path: "target".into(),
                source: io::Error::other("output failed"),
            },
            1,
            "cannot write target: output failed",
        ),
    ] {
        let mut stderr = Vec::new();
        let mut output = CommandOutput {
            stderr: Some(&mut stderr),
            options: verbose(),
        };
        assert_eq!(output.build_error(error), status);
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            format!("error: {message}\n")
        );
    }
}

#[test]
fn closed_verbose_output_keeps_the_project_diagnostic_status() {
    let root = project("cli-verbose-diagnostics");
    std::fs::write(root.join("src/Program.mr"), "return unknown;\n").unwrap();
    let mut writer = FailingAfterClose { attempts: 0 };
    assert_eq!(
        run_project(&root, ProjectCommand::Check, verbose(), &mut writer),
        1
    );
    assert_eq!(writer.attempts, 1);
}

struct FailingAfterClose {
    attempts: usize,
}

impl Write for FailingAfterClose {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        self.attempts += 1;
        Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_closed_progress_stream_keeps_the_child_status() {
    let root = project("cli-closed-progress");
    let status = run_project_with_toolchain(
        &root,
        ProjectCommand::Run {
            profile: ProfileName::Dev,
            args: Vec::new(),
        },
        verbose(),
        &mut FailingWriter(io::ErrorKind::BrokenPipe),
        test_toolchain,
    );
    assert_eq!(status, 7);
}

#[test]
fn a_write_failure_while_reporting_an_internal_error_exits_1() {
    use mora_codegen::CodegenError;

    let mut writer = FailingWriter(io::ErrorKind::StorageFull);
    let mut output = CommandOutput {
        stderr: Some(&mut writer),
        options: verbose(),
    };
    assert_eq!(
        output.build_error(BuildError::Internal(CodegenError::Cranelift(
            "broken".into()
        ))),
        1
    );
}

#[cfg(unix)]
#[test]
fn a_stopped_child_status_is_neither_an_exit_code_nor_a_termination_signal() {
    use std::os::unix::process::ExitStatusExt;

    let stopped = ExitStatus::from_raw((19 << 8) | 0x7f);
    assert_eq!(stopped.stopped_signal(), Some(19));
    assert_eq!(exit_code_of(stopped), 1);
}

#[test]
fn a_run_reports_failure_if_its_executable_is_gone_at_launch() {
    let root = project("cli-launch-missing-file");
    let mut removed = false;
    let mut output = BuildProgress(|| {
        let mut work = std::fs::read_dir(root.join("target/mora/tmp"))?;
        let dir = work.next().unwrap()?.path();
        assert!(work.next().is_none());
        let executable = dir
            .join(".run")
            .join(format!("hello{}", std::env::consts::EXE_SUFFIX));
        std::fs::remove_file(executable)?;
        removed = true;
        Ok(())
    });
    let status = run_project_with_toolchain(
        &root,
        ProjectCommand::Run {
            profile: ProfileName::Dev,
            args: Vec::new(),
        },
        verbose(),
        &mut output,
        test_toolchain,
    );
    assert_eq!(status, 1);
    assert!(removed);
}

#[test]
fn cache_counters_are_verbose_plain_progress_in_either_message_format() {
    for format in [MessageFormat::Human, MessageFormat::Json] {
        for verbose in [false, true] {
            let mut stderr = Vec::new();
            let mut output = CommandOutput {
                stderr: Some(&mut stderr),
                options: OutputOptions {
                    format,
                    color: true,
                    verbose,
                },
            };
            output
                .cache_report(&CacheReport {
                    rejected: 1,
                    unavailable: Some("cannot publish cache entry (read-only directory)".into()),
                    ..CacheReport::default()
                })
                .unwrap();
            assert_eq!(
                String::from_utf8(stderr).unwrap(),
                if verbose {
                    "std cache: 0 hit, 0 miss, 1 rejected\nstd cache: cannot publish cache entry (read-only directory)\n"
                } else {
                    ""
                }
            );
        }
    }
}

#[test]
fn losing_the_cache_progress_writer_preserves_internal_failure_for_a_closed_pipe() {
    use mora_codegen::CodegenError;

    for (kind, code) in [
        (io::ErrorKind::BrokenPipe, 101),
        (io::ErrorKind::StorageFull, 1),
    ] {
        let mut stderr = FailingWriter(kind);
        let mut output = CommandOutput {
            stderr: Some(&mut stderr),
            options: verbose(),
        };
        let progress = output.cache_report(&CacheReport::default());
        if kind == io::ErrorKind::BrokenPipe {
            progress.unwrap();
            assert!(output.stderr.is_none());
        } else {
            assert_eq!(progress.unwrap_err().kind(), kind);
        }
        assert_eq!(
            output.build_error(BuildError::Internal(CodegenError::Cranelift("test".into()))),
            code
        );
    }
}

#[cfg(unix)]
#[test]
fn fixture_progress_preserves_child_status_after_a_broken_pipe() {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;

    let root = project("cli-cache-progress");
    let keys = mora_test_support::Scratch::in_temp("cli-cache-keys");
    set_permissions(keys.path(), Permissions::from_mode(0o700)).unwrap();
    let fixture = || Some(CacheFixture::new([19; 32], keys.path().to_owned()));
    let run = |fixture, stderr: &mut (dyn Write + Send)| {
        run_project_in_mode(
            &root,
            ProjectCommand::Run {
                profile: ProfileName::Dev,
                args: Vec::new(),
            },
            verbose(),
            stderr,
            test_toolchain,
            BuildCache::Fixture(fixture),
        )
    };
    for (context, progress) in [
        (None, "std cache: 0 hit, 0 miss, 0 rejected"),
        (fixture(), "std cache: 0 hit, 1 miss, 0 rejected"),
        (fixture(), "std cache: 1 hit, 0 miss, 0 rejected"),
    ] {
        let mut stderr = Vec::new();
        assert_eq!(run(context, &mut stderr), 7);
        let stderr = String::from_utf8(stderr).unwrap();
        assert!(stderr.lines().any(|line| line == progress), "{stderr}");
    }

    for (kind, code) in [
        (io::ErrorKind::BrokenPipe, 7),
        (io::ErrorKind::StorageFull, 1),
    ] {
        let mut writer = CacheProgressError { kind, failures: 0 };
        assert_eq!(run(fixture(), &mut writer), code);
        assert_ne!(writer.failures, 0);
    }
}

#[cfg(unix)]
struct CacheProgressError {
    kind: io::ErrorKind,
    failures: usize,
}

#[cfg(unix)]
impl Write for CacheProgressError {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.starts_with(b"std cache: ") {
            self.failures += 1;
            return Err(self.kind.into());
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
