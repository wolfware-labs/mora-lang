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

#[cfg(unix)]
#[test]
fn launch_waits_for_an_executable_that_is_still_open_for_writing() {
    use std::os::unix::fs::PermissionsExt;

    let root = mora_test_support::Scratch::in_temp("cli-launch-busy");
    let program = root.join("program");
    let mut file = std::fs::File::create(&program).unwrap();
    file.write_all(b"#!/bin/sh\nexit 3\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            drop(file);
        });
        assert_eq!(launch(&program, &[]).unwrap(), 3);
    });
}

/// An attempt that is always busy, and that succeeds when the retries do not
/// stop, so that a loop which does not end is a failed assertion and not a
/// hang, even one that retries any error.
fn busy_attempts(calls: &mut u32) -> io::Result<()> {
    *calls += 1;
    if *calls > BUSY_TRIES + 5 {
        return Ok(());
    }
    Err(io::ErrorKind::ExecutableFileBusy.into())
}

#[test]
fn a_start_that_stays_busy_is_tried_exactly_the_tries_allowed_and_then_reported() {
    let mut calls = 0;
    let started = std::time::Instant::now();
    let error = retry_busy(|| busy_attempts(&mut calls)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ExecutableFileBusy);
    assert_eq!(calls, BUSY_TRIES);
    // One wait between two tries, none after the last.
    assert!(started.elapsed() >= BUSY_WAIT * (BUSY_TRIES - 1));
}

/// Only a busy file is tried again: any other error is reported at once. The
/// attempt succeeds on a later try, so a loop that retried it would end with
/// a success and fail the assertion instead of hanging.
#[test]
fn a_start_that_fails_otherwise_is_not_tried_again() {
    let mut calls = 0;
    let error = retry_busy(|| {
        calls += 1;
        if calls == 1 {
            Err(io::Error::from(io::ErrorKind::NotFound))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(calls, 1);
}

#[test]
fn a_start_that_works_after_a_busy_one_is_not_tried_again() {
    let mut calls = 0;
    let result = retry_busy(|| {
        calls += 1;
        if calls < 3 {
            Err(io::ErrorKind::ExecutableFileBusy.into())
        } else {
            Ok(calls)
        }
    });
    assert_eq!(result.unwrap(), 3);
}

/// Only Linux refuses to exec a file that is open for writing (`ETXTBSY`);
/// macOS runs it, so there the call returns the program's own status.
#[cfg(target_os = "linux")]
#[test]
fn launch_reports_an_executable_that_stays_open_for_writing() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc::channel;

    let root = mora_test_support::Scratch::in_temp("cli-launch-always-busy");
    let program = root.join("program");
    let mut file = std::fs::File::create(&program).unwrap();
    file.write_all(b"#!/bin/sh\nexit 3\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The file stays open for writing during the whole call. The call runs
    // in a thread that is waited for a bounded time, so a retry loop that
    // does not end fails the test instead of hanging it.
    let (sender, receiver) = channel();
    let runner = std::thread::spawn(move || {
        let _ = sender.send(launch(&program, &[]));
    });
    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("launch did not return");
    runner.join().unwrap();
    drop(file);
    let error = result.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ExecutableFileBusy);
}

#[test]
fn a_plain_error_quotes_line_separators_and_zero_width_characters() {
    let mut written = Vec::new();
    assert_eq!(
        report_error(&mut written, "bad\u{2028}name\u{200b}", false),
        1
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "error: bad\\u{2028}name\\u{200b}\n"
    );
}

#[test]
fn skip_reason_names_every_refusal() {
    use std::collections::BTreeSet;

    let cases = [
        (
            NotApplied::NotProjectSource,
            "outside the project's loaded sources",
        ),
        (
            NotApplied::NonRegular,
            "expected a regular file without links",
        ),
        (NotApplied::ReadOnly, "file is read-only"),
        (NotApplied::Linked, "file has multiple hard links"),
        (NotApplied::Busy, "file is open elsewhere"),
        (NotApplied::Changed, "file changed since the check"),
        (NotApplied::SeveralFiles, "fix edits more than one file"),
        (
            NotApplied::Waits,
            "waits for a fix selected earlier in this round",
        ),
        (NotApplied::Io("disk full".into()), "disk full"),
        (
            NotApplied::Edit(EditProblem::OutOfBounds),
            "edit outside the file",
        ),
        (
            NotApplied::Edit(EditProblem::SplitCharacter),
            "edit splits a character",
        ),
        (
            NotApplied::Edit(EditProblem::InvalidCharacter('\u{202e}')),
            "replacement contains a disallowed character",
        ),
        (
            NotApplied::Edit(EditProblem::OverlappingRanges),
            "edits overlap",
        ),
        (
            NotApplied::Edit(EditProblem::LoneCarriageReturn),
            "edit leaves a carriage return without a line feed",
        ),
        (
            NotApplied::Edit(EditProblem::TooLarge),
            "resulting file is too large",
        ),
    ];
    let mut reasons = BTreeSet::new();
    for (problem, expected) in &cases {
        let reason = skip_reason(problem);
        assert_eq!(reason, *expected, "{problem:?}");
        reasons.insert(reason);
    }
    assert_eq!(reasons.len(), cases.len());
}

#[test]
fn fix_outcomes_report_only_io_failures_as_failed_writes() {
    let mut written = Vec::new();
    let mut output = CommandOutput {
        stderr: Some(&mut written),
        options: verbose(),
    };
    let outcome = |result| FixOutcome {
        file: "src/Program.mr".into(),
        code: mora_diag::codes::MR0111,
        message: "remove the keyword".into(),
        result,
    };
    let skipped = [
        outcome(Err(NotApplied::Changed)),
        outcome(Err(NotApplied::Waits)),
        outcome(Ok(())),
    ];
    assert!(!output.fix_outcomes(&skipped).unwrap());
    let failed = [
        outcome(Err(NotApplied::Io("write failed".into()))),
        outcome(Ok(())),
        outcome(Err(NotApplied::Io("another write failed".into()))),
    ];
    assert!(output.fix_outcomes(&failed).unwrap());
    assert_eq!(String::from_utf8(written).unwrap().lines().count(), 6);
}

#[test]
fn fix_report_prints_outcomes_before_the_last_check_error() {
    use mora_driver::{FixReport, ProjectIoError};

    let mut written = Vec::new();
    let mut output = CommandOutput {
        stderr: Some(&mut written),
        options: verbose(),
    };
    let report = FixReport {
        outcomes: vec![FixOutcome {
            file: "src/Program.mr".into(),
            code: mora_diag::codes::MR0111,
            message: "remove the keyword".into(),
            result: Ok(()),
        }],
        last_check: Err(ProjectIoError {
            path: "src/Other.mr".into(),
            source: io::ErrorKind::PermissionDenied.into(),
        }),
    };
    let Err(error) = output.fix_report(report) else {
        panic!("expected the last check to fail");
    };
    let error = error.downcast_ref::<ProjectIoError>().unwrap();
    assert_eq!(error.path, Path::new("src/Other.mr"));
    assert_eq!(error.source.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "src/Program.mr: applied MR0111: remove the keyword\n"
    );
}

#[test]
fn fix_write_failure_sets_the_exit_status_without_diagnostics() {
    let root = project("cli-fix-write-status");
    let session = Session::open(&root).unwrap();
    let mut written = Vec::new();
    let mut output = CommandOutput {
        stderr: Some(&mut written),
        options: verbose(),
    };
    assert!(matches!(
        output.checked(&session, &[], true).unwrap(),
        Outcome::Diagnostics
    ));
    assert!(matches!(
        output.checked(&session, &[], false).unwrap(),
        Outcome::Success
    ));
}

#[test]
fn the_note_on_a_kept_folder_quotes_hidden_characters_in_its_path() {
    let mut written = Vec::new();
    let mut output = CommandOutput {
        stderr: Some(&mut written),
        options: verbose(),
    };
    output
        .kept_backup(Path::new("tmp/a\u{2028}b\u{200b}"))
        .unwrap();
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "note: tmp/a\\u{2028}b\\u{200b} holds the artifact an earlier build replaced; \
         remove it when it is no longer needed\n"
    );
}

#[test]
fn the_reason_the_cache_is_unavailable_quotes_hidden_characters() {
    let mut written = Vec::new();
    let mut output = CommandOutput {
        stderr: Some(&mut written),
        options: verbose(),
    };
    output
        .cache_report(&CacheReport {
            unavailable: Some("cache entry unavailable (a\u{1b}[2Jb\u{2028}c\u{200b})".into()),
            ..CacheReport::default()
        })
        .unwrap();
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "std cache: 0 hit, 0 miss, 0 rejected\n\
         std cache: cache entry unavailable (a\\u{1b}[2Jb\\u{2028}c\\u{200b})\n"
    );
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

/// A stderr that runs `on_built` when the final `built` line arrives and
/// keeps every other line, so a failing run can show why it failed.
struct BuildProgress<F> {
    on_built: F,
    lines: String,
}

impl<F> BuildProgress<F> {
    fn new(on_built: F) -> Self {
        Self {
            on_built,
            lines: String::new(),
        }
    }
}

impl<F: FnMut() -> io::Result<()>> Write for BuildProgress<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.starts_with(b"built ") {
            (self.on_built)()?;
        } else {
            self.lines.push_str(&String::from_utf8_lossy(bytes));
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
        let mut output = BuildProgress::new(|| {
            attempted = true;
            Err(kind.into())
        });
        let code = run_project_with_toolchain(
            &root,
            ProjectCommand::Run {
                profile: ProfileName::Dev,
                args: Vec::new(),
            },
            verbose(),
            &mut output,
            test_toolchain,
        );
        assert_eq!(code, status, "{kind:?}: {}", output.lines);
        assert!(!output.lines.contains("cannot run"), "{}", output.lines);
        // Only the failed write itself is reported, and only while stderr is open.
        assert_eq!(
            output.lines.contains("error: no storage space"),
            kind == io::ErrorKind::StorageFull,
            "{}",
            output.lines
        );
        assert!(attempted);
    }
}

#[test]
fn run_launches_its_own_build_when_another_build_publishes_first() {
    let root = project("cli-run-ownership");
    let mut replaced = false;
    let mut output = BuildProgress::new(|| {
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

    // SIGSTOP is 19 on Linux but 17 on macOS and the BSDs, where 19 is
    // SIGCONT, which `WIFSTOPPED` does not count as a stop.
    const SIGSTOP: i32 = if cfg!(any(target_os = "linux", target_os = "android")) {
        19
    } else {
        17
    };
    let stopped = ExitStatus::from_raw((SIGSTOP << 8) | 0x7f);
    assert_eq!(stopped.stopped_signal(), Some(SIGSTOP));
    assert_eq!(exit_code_of(stopped), 1);
}

#[test]
fn a_run_reports_failure_if_its_executable_is_gone_at_launch() {
    let root = project("cli-launch-missing-file");
    let mut removed = false;
    let mut output = BuildProgress::new(|| {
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

#[test]
fn an_executable_with_no_folder_above_its_own_has_no_toolchain_beside_it() {
    let error = toolchain_from(None, || Ok(PathBuf::from("/mora"))).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        error.to_string(),
        "cannot find the toolchain beside the executable"
    );
}

#[test]
fn a_toolchain_beside_the_executable_is_the_lib_folder_next_to_its_bin_folder() {
    let toolchain = toolchain_from(Some(OsString::new()), || {
        Ok(PathBuf::from("/prefix/bin/mora"))
    })
    .unwrap();
    assert_eq!(toolchain.lib, PathBuf::from("/prefix/lib"));
}
