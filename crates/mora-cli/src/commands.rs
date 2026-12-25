//! Project commands and their process I/O (§17.1).

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;

use clap::ValueEnum;
use mora_diag::{
    Code, Diagnostic, EditProblem, Sources, render, sort_for_output, terminal_text, to_json_line,
    to_json_object,
};
#[cfg(all(unix, test))]
use mora_driver::test_support::CacheFixture;
use mora_driver::{
    BuildError, BuiltProject, CacheReport, DiskBuild, Emit, FixOutcome, FixReport, FixRequest,
    NotApplied, ProfileName, Session, TargetChoice, find_project, fix, on_compiler_stack,
};
use mora_link::Toolchain;
use mora_target::Target;
use serde::Serialize;

/// The project commands supported by the driver.
#[derive(Debug)]
pub enum ProjectCommand {
    Check,
    Fix(FixRequest),
    Build {
        profile: ProfileName,
        target: Option<String>,
        emit: Option<Emit>,
    },
    Run {
        profile: ProfileName,
        args: Vec<OsString>,
    },
}

/// The text `mora demangle` prints for `symbol` (§13.7, §17.1): the name its
/// segments make, or the argument's own bytes when it is not a symbol.
pub fn demangle(symbol: &OsStr) -> Vec<u8> {
    let bytes = symbol.as_encoded_bytes();
    match mora_rt_core::symbol::demangle(bytes) {
        Some(name) => name.to_string().into_bytes(),
        None => bytes.to_vec(),
    }
}

/// How diagnostics are written.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MessageFormat {
    Human,
    Json,
}

/// How a project command writes to stderr.
#[derive(Clone, Copy)]
pub struct OutputOptions {
    pub format: MessageFormat,
    pub color: bool,
    pub verbose: bool,
}

enum Outcome<'a> {
    Success,
    Diagnostics,
    Run(BuiltProject, &'a [OsString]),
    BuildFailure(BuildError),
}

type CommandError = Box<dyn Error + Send + Sync>;

enum BuildCache {
    /// Compiles the standard library from source and uses no cache.
    #[cfg(test)]
    Disabled,
    /// Uses the standard library cache of the running executable.
    Production,
    /// Uses the given development fixture, or no cache when it is `None`.
    #[cfg(all(unix, test))]
    Fixture(Option<CacheFixture>),
}

/// Runs a project command from `current` and returns its process status.
/// A built executable runs on the calling thread and inherits the process I/O.
pub fn run_project(
    current: &Path,
    command: ProjectCommand,
    options: OutputOptions,
    stderr: &mut (dyn Write + Send),
) -> i32 {
    run_project_in_mode(
        current,
        command,
        options,
        stderr,
        toolchain,
        BuildCache::Production,
    )
}

#[cfg(test)]
fn run_project_with_toolchain(
    current: &Path,
    command: ProjectCommand,
    options: OutputOptions,
    stderr: &mut (dyn Write + Send),
    find_toolchain: impl FnOnce() -> io::Result<Toolchain> + Send,
) -> i32 {
    run_project_in_mode(
        current,
        command,
        options,
        stderr,
        find_toolchain,
        BuildCache::Disabled,
    )
}

fn run_project_in_mode(
    current: &Path,
    command: ProjectCommand,
    options: OutputOptions,
    stderr: &mut (dyn Write + Send),
    find_toolchain: impl FnOnce() -> io::Result<Toolchain> + Send,
    cache: BuildCache,
) -> i32 {
    let mut output = CommandOutput {
        stderr: Some(stderr),
        options,
    };
    let result =
        on_compiler_stack(|| compile(current, &command, &mut output, find_toolchain, cache));
    match result {
        Ok(Ok(Outcome::Success)) => 0,
        Ok(Ok(Outcome::Diagnostics)) => 1,
        Ok(Ok(Outcome::BuildFailure(error))) => output.build_error(error),
        Ok(Ok(Outcome::Run(build, args))) => match launch(build.executable(), args) {
            Ok(code) => code,
            Err(error) => {
                let _ = output.error(&format!("cannot run {}: {error}", build.output().display()));
                1
            }
        },
        Ok(Err(error)) => {
            let _ = output.error(&error.to_string());
            1
        }
        Err(error) => {
            let _ = output.error(&format!("cannot start the compiler: {error}"));
            1
        }
    }
}

fn compile<'a>(
    current: &Path,
    command: &'a ProjectCommand,
    output: &mut CommandOutput<'_>,
    find_toolchain: impl FnOnce() -> io::Result<Toolchain>,
    cache: BuildCache,
) -> Result<Outcome<'a>, CommandError> {
    let root = find_project(current)?;
    let (profile, target, emit) = match command {
        ProjectCommand::Check => {
            let session = output.open(&root)?;
            return Ok(output.checked(&session, &session.check(), false)?);
        }
        ProjectCommand::Fix(request) => return output.fix_report(fix(&root, request.clone())),
        ProjectCommand::Build {
            profile,
            target,
            emit,
        } => (*profile, target.as_deref(), *emit),
        ProjectCommand::Run { profile, .. } => (*profile, None, None),
    };
    let session = output.open(&root)?;
    let named = target.map(Target::resolve).transpose()?;
    let host;
    let choice = match &named {
        Some(target) => TargetChoice::Explicit(target),
        None => {
            host = Target::host()?;
            TargetChoice::Host(&host)
        }
    };
    let toolchain = find_toolchain()?;
    let run = match command {
        ProjectCommand::Run { args, .. } => Some(args.as_slice()),
        _ => None,
    };
    let request = DiskBuild {
        target: choice,
        profile,
        emit,
        toolchain: &toolchain,
        keep_for_run: run.is_some(),
    };
    let report = match cache {
        #[cfg(test)]
        BuildCache::Disabled => session.build(request),
        BuildCache::Production => {
            let (report, cache) = session.build_with_std_cache(request);
            output.cache_report(&cache)?;
            report
        }
        #[cfg(all(unix, test))]
        BuildCache::Fixture(fixture) => {
            let (report, cache) = session.build_with_fixture(request, fixture.as_ref());
            output.cache_report(&cache)?;
            report
        }
    };
    for folder in &report.kept_backups {
        output.kept_backup(folder)?;
    }
    match report.result {
        Ok((build, diagnostics)) => {
            output.diagnostics(session.sources(), &diagnostics)?;
            if output.options.verbose {
                output.line(format_args!(
                    "built {}",
                    terminal_text(&build.output().to_string_lossy())
                ))?;
            }
            Ok(match run {
                Some(args) => Outcome::Run(build, args),
                None => Outcome::Success,
            })
        }
        Err(BuildError::Program(diagnostics)) => {
            output.diagnostics(session.sources(), &diagnostics)?;
            Ok(Outcome::Diagnostics)
        }
        Err(error) => Ok(Outcome::BuildFailure(error)),
    }
}

fn toolchain() -> io::Result<Toolchain> {
    toolchain_from(std::env::var_os("MORA_LIB"), std::env::current_exe)
}

/// The toolchain `lib` (`MORA_LIB`) names, or else the one beside the
/// executable `executable` finds.
fn toolchain_from(
    lib: Option<OsString>,
    executable: impl FnOnce() -> io::Result<PathBuf>,
) -> io::Result<Toolchain> {
    if let Some(lib) = lib.filter(|path| !path.is_empty()) {
        if Path::new(&lib).is_absolute() {
            return Ok(Toolchain::at(lib));
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "MORA_LIB must be an absolute path",
        ));
    }
    Toolchain::beside(&executable()?).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "cannot find the toolchain beside the executable",
        )
    })
}

#[derive(Serialize)]
struct FixJson<'a> {
    schema: &'static str,
    file: &'a str,
    code: Code,
    message: &'a str,
    applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'a str>,
}

fn skip_reason(problem: &NotApplied) -> &str {
    match problem {
        NotApplied::NotProjectSource => "outside the project's loaded sources",
        NotApplied::NonRegular => "expected a regular file without links",
        NotApplied::ReadOnly => "file is read-only",
        NotApplied::Linked => "file has multiple hard links",
        NotApplied::Busy => "file is open elsewhere",
        NotApplied::Changed => "file changed since the check",
        NotApplied::Io(message) => message,
        NotApplied::SeveralFiles => "fix edits more than one file",
        NotApplied::Waits => "waits for a fix selected earlier in this round",
        NotApplied::Edit(problem) => match problem {
            EditProblem::OutOfBounds => "edit outside the file",
            EditProblem::SplitCharacter => "edit splits a character",
            EditProblem::InvalidCharacter(_) => "replacement contains a disallowed character",
            EditProblem::OverlappingRanges => "edits overlap",
            EditProblem::LoneCarriageReturn => "edit leaves a carriage return without a line feed",
            EditProblem::TooLarge => "resulting file is too large",
        },
    }
}

struct CommandOutput<'a> {
    stderr: Option<&'a mut (dyn Write + Send)>,
    options: OutputOptions,
}

impl CommandOutput<'_> {
    fn line(&mut self, line: fmt::Arguments<'_>) -> io::Result<()> {
        let Some(stderr) = &mut self.stderr else {
            return Ok(());
        };
        match writeln!(stderr, "{line}") {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                self.stderr = None;
                Ok(())
            }
            result => result,
        }
    }

    fn open(&mut self, root: &Path) -> Result<Session, CommandError> {
        let session = Session::open(root)?;
        if self.options.verbose {
            self.line(format_args!(
                "checked project inputs: {} source files",
                session.source_count()
            ))?;
        }
        Ok(session)
    }

    fn checked(
        &mut self,
        session: &Session,
        diagnostics: &[Diagnostic],
        write_failed: bool,
    ) -> io::Result<Outcome<'static>> {
        self.diagnostics(session.sources(), diagnostics)?;
        Ok(
            if write_failed || diagnostics.iter().any(Diagnostic::is_error) {
                Outcome::Diagnostics
            } else {
                Outcome::Success
            },
        )
    }

    /// Prints every outcome, then the last check's diagnostics, or returns its
    /// error after the outcomes (§17.6).
    fn fix_report(&mut self, report: FixReport) -> Result<Outcome<'static>, CommandError> {
        let write_failed = self.fix_outcomes(&report.outcomes)?;
        let last = report.last_check?;
        Ok(self.checked(&last.session, &last.diagnostics, write_failed)?)
    }

    fn fix_outcomes(&mut self, outcomes: &[FixOutcome]) -> io::Result<bool> {
        let mut write_failed = false;
        for outcome in outcomes {
            write_failed |= matches!(outcome.result, Err(NotApplied::Io(_)));
            self.fix_outcome(outcome)?;
        }
        Ok(write_failed)
    }

    fn fix_outcome(&mut self, outcome: &FixOutcome) -> io::Result<()> {
        let reason = outcome.result.as_ref().err().map(skip_reason);
        match self.options.format {
            MessageFormat::Json => {
                let line = to_json_object(&FixJson {
                    schema: "mora.fix/1",
                    file: &outcome.file,
                    code: outcome.code,
                    message: &outcome.message,
                    applied: reason.is_none(),
                    reason,
                })
                .map_err(io::Error::other)?;
                self.line(format_args!("{line}"))
            }
            MessageFormat::Human => {
                let file = terminal_text(&outcome.file);
                let message = terminal_text(&outcome.message);
                let code = outcome.code;
                if let Some(reason) = reason {
                    self.line(format_args!(
                        "{file}: skipped {code}: {message} ({})",
                        terminal_text(reason)
                    ))
                } else {
                    self.line(format_args!("{file}: applied {code}: {message}"))
                }
            }
        }
    }

    fn cache_report(&mut self, report: &CacheReport) -> io::Result<()> {
        if self.options.verbose {
            self.line(format_args!(
                "std cache: {} hit, {} miss, {} rejected",
                report.hits, report.misses, report.rejected
            ))?;
            if let Some(reason) = &report.unavailable {
                self.line(format_args!("std cache: {}", terminal_text(reason)))?;
            }
        }
        Ok(())
    }

    fn diagnostics(&mut self, sources: &dyn Sources, diagnostics: &[Diagnostic]) -> io::Result<()> {
        if self.stderr.is_none() {
            return Ok(());
        }
        let mut ordered: Vec<_> = diagnostics.iter().collect();
        sort_for_output(&mut ordered, sources);
        for diagnostic in ordered {
            let line = match self.options.format {
                MessageFormat::Human => render(diagnostic, sources, self.options.color),
                MessageFormat::Json => to_json_line(diagnostic, sources),
            };
            self.line(format_args!("{line}"))?;
            if self.stderr.is_none() {
                break;
            }
        }
        Ok(())
    }

    fn error(&mut self, message: &str) -> io::Result<()> {
        let label = error_label(self.options.color);
        self.line(format_args!("{label}: {}", terminal_text(message)))
    }

    /// The plain `note:` line, in either message format, on a work folder the
    /// build's clean-up kept because it holds the artifact an earlier build
    /// replaced (§17.3), whether the build then succeeds or fails.
    fn kept_backup(&mut self, folder: &Path) -> io::Result<()> {
        let folder = folder.to_string_lossy();
        self.line(format_args!(
            "note: {} holds the artifact an earlier build replaced; remove it when it is no \
             longer needed",
            terminal_text(&folder)
        ))
    }

    fn build_error(&mut self, error: BuildError) -> i32 {
        match error {
            BuildError::Internal(error) => {
                match self.error(&format!("internal compiler error: {error}")) {
                    Ok(()) => 101,
                    Err(_) => 1,
                }
            }
            error => {
                let _ = self.error(&error.to_string());
                1
            }
        }
    }
}

fn error_label(color: bool) -> &'static str {
    if color {
        "\x1b[1;31merror\x1b[0m"
    } else {
        "error"
    }
}

/// Writes a terminal-safe plain error and returns failure status 1.
/// A failed error write has no remaining stream to report it on.
pub fn report_error(stderr: &mut dyn Write, message: &str, color: bool) -> i32 {
    let label = error_label(color);
    let _ = writeln!(stderr, "{label}: {}", terminal_text(message));
    1
}

/// How often and how long `launch` waits for an executable that is still open
/// for writing.
const BUSY_TRIES: u32 = 10;
const BUSY_WAIT: Duration = Duration::from_millis(20);

/// Runs the executable. Linux refuses to start a file while any process holds it
/// open for writing, and a process forked elsewhere in this one can briefly
/// inherit the descriptor of the copy that was just written, so the start is
/// tried again a few times before the error is reported.
fn launch(executable: &Path, args: &[OsString]) -> io::Result<i32> {
    retry_busy(|| Command::new(executable).args(args).status()).map(exit_code_of)
}

/// Runs `attempt` up to [`BUSY_TRIES`] times, waiting [`BUSY_WAIT`] between
/// tries, for as long as it fails with `ExecutableFileBusy`. The tries are a
/// bounded loop, so no condition on them can make it run without end.
fn retry_busy<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut result = attempt();
    for _ in 1..BUSY_TRIES {
        match &result {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(BUSY_WAIT);
                result = attempt();
            }
            _ => break,
        }
    }
    result
}

/// The child's native process status, with Unix signals mapped to 128 plus
/// the signal number.
pub fn exit_code_of(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;

        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

#[cfg(test)]
mod tests;
