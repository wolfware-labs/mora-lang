//! Project commands and their process I/O (§17.1).

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, ExitStatus};

use clap::ValueEnum;
use mora_diag::{Diagnostic, Sources, render, terminal_text, to_json_line};
#[cfg(all(unix, any(test, feature = "std-cache-fixture")))]
use mora_driver::test_support::CacheFixture;
use mora_driver::{
    BuildError, BuiltProject, CacheReport, DiskBuild, Emit, ProfileName, Session, find_project,
    on_compiler_stack,
};
use mora_link::Toolchain;
use mora_target::Target;

/// The project commands supported by the driver.
#[derive(Debug)]
pub enum ProjectCommand {
    Check,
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
    #[cfg(all(unix, any(test, feature = "std-cache-fixture")))]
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

#[cfg(all(unix, feature = "std-cache-fixture"))]
pub fn run_project_with_fixture(
    current: &Path,
    command: ProjectCommand,
    options: OutputOptions,
    stderr: &mut (dyn Write + Send),
    fixture: Option<CacheFixture>,
) -> i32 {
    run_project_in_mode(
        current,
        command,
        options,
        stderr,
        toolchain,
        BuildCache::Fixture(fixture),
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
    let session = Session::open(&root)?;
    if output.options.verbose {
        output.line(format_args!(
            "checked project inputs: {} source files",
            session.source_count()
        ))?;
    }
    let (profile, target, emit) = match command {
        ProjectCommand::Check => {
            let diagnostics = session.check();
            let failed = diagnostics.iter().any(Diagnostic::is_error);
            output.diagnostics(session.sources(), &diagnostics)?;
            return Ok(if failed {
                Outcome::Diagnostics
            } else {
                Outcome::Success
            });
        }
        ProjectCommand::Build {
            profile,
            target,
            emit,
        } => (*profile, target.as_deref(), *emit),
        ProjectCommand::Run { profile, .. } => (*profile, None, None),
    };
    let explicit_target = target.is_some();
    let target = target.map_or_else(Target::host, Target::resolve)?;
    let toolchain = find_toolchain()?;
    let run = match command {
        ProjectCommand::Run { args, .. } => Some(args.as_slice()),
        _ => None,
    };
    let build = match cache {
        #[cfg(test)]
        BuildCache::Disabled => session.build(
            &target,
            profile,
            explicit_target,
            emit,
            &toolchain,
            run.is_some(),
        ),
        BuildCache::Production => {
            let (result, report) = session.build_with_std_cache(DiskBuild {
                target: &target,
                profile,
                target_in_path: explicit_target,
                emit,
                toolchain: &toolchain,
                keep_for_run: run.is_some(),
            });
            output.cache_report(&report)?;
            result
        }
        #[cfg(all(unix, any(test, feature = "std-cache-fixture")))]
        BuildCache::Fixture(fixture) => {
            let (result, report) = session.build_with_fixture(
                DiskBuild {
                    target: &target,
                    profile,
                    target_in_path: explicit_target,
                    emit,
                    toolchain: &toolchain,
                    keep_for_run: run.is_some(),
                },
                fixture.as_ref(),
            );
            output.cache_report(&report)?;
            result
        }
    };
    match build {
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
    if let Some(lib) = std::env::var_os("MORA_LIB").filter(|path| !path.is_empty()) {
        if Path::new(&lib).is_absolute() {
            return Ok(Toolchain::at(lib));
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "MORA_LIB must be an absolute path",
        ));
    }
    Toolchain::beside(&std::env::current_exe()?).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "cannot find the toolchain beside the executable",
        )
    })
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

    fn cache_report(&mut self, report: &CacheReport) -> io::Result<()> {
        if self.options.verbose {
            self.line(format_args!(
                "std cache: {} hit, {} miss, {} rejected",
                report.hits, report.misses, report.rejected
            ))?;
            if let Some(reason) = &report.unavailable {
                self.line(format_args!("std cache: {reason}"))?;
            }
        }
        Ok(())
    }

    fn diagnostics(&mut self, sources: &dyn Sources, diagnostics: &[Diagnostic]) -> io::Result<()> {
        for diagnostic in diagnostics {
            if self.stderr.is_none() {
                break;
            }
            let line = match self.options.format {
                MessageFormat::Human => render(diagnostic, sources, self.options.color),
                MessageFormat::Json => to_json_line(diagnostic, sources),
            };
            self.line(format_args!("{line}"))?;
        }
        Ok(())
    }

    fn error(&mut self, message: &str) -> io::Result<()> {
        let label = error_label(self.options.color);
        self.line(format_args!("{label}: {}", terminal_text(message)))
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

fn launch(executable: &Path, args: &[OsString]) -> io::Result<i32> {
    Command::new(executable)
        .args(args)
        .status()
        .map(exit_code_of)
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
