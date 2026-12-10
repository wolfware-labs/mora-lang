//! Project commands and their process I/O (§17.1).

use std::error::Error;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use clap::ValueEnum;
use mora_diag::{Diagnostic, Sources, render, terminal_text, to_json_line};
use mora_driver::{BuildError, Emit, ProfileName, Session, find_project, on_compiler_stack};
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

enum Outcome {
    Success,
    Diagnostics,
    Run(PathBuf),
}

type CommandError = Box<dyn Error + Send + Sync>;

/// Runs a project command from `current` and returns its process status.
/// A built executable runs on the calling thread and inherits the process I/O.
pub fn run_project(
    current: &Path,
    command: ProjectCommand,
    options: OutputOptions,
    stderr: &mut (dyn Write + Send),
) -> i32 {
    let result = on_compiler_stack(|| compile(current, &command, options, stderr));
    match result {
        Ok(Ok(Outcome::Success)) => 0,
        Ok(Ok(Outcome::Diagnostics)) => 1,
        Ok(Ok(Outcome::Run(executable))) => {
            let ProjectCommand::Run { args, .. } = command else {
                unreachable!("only run starts the executable");
            };
            match launch(&executable, &args) {
                Ok(code) => code,
                Err(error) => report_error(
                    stderr,
                    &format!("cannot run {}: {error}", executable.display()),
                    options.color,
                ),
            }
        }
        Ok(Err(error)) => report_error(stderr, &error.to_string(), options.color),
        Err(error) => report_error(
            stderr,
            &format!("cannot start the compiler: {error}"),
            options.color,
        ),
    }
}

fn compile(
    current: &Path,
    command: &ProjectCommand,
    options: OutputOptions,
    stderr: &mut dyn Write,
) -> Result<Outcome, CommandError> {
    let root = find_project(current)?;
    let session = Session::open(&root)?;
    if options.verbose {
        let _ = writeln!(
            stderr,
            "checked project inputs: {} source files",
            session.source_count()
        );
    }
    let (profile, target, emit) = match command {
        ProjectCommand::Check => {
            let diagnostics = session.check();
            let failed = diagnostics.iter().any(Diagnostic::is_error);
            write_diagnostics(stderr, session.sources(), &diagnostics, options)?;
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
    let toolchain = toolchain()?;
    match session.build(&target, profile, explicit_target, emit, &toolchain) {
        Ok((executable, diagnostics)) => {
            write_diagnostics(stderr, session.sources(), &diagnostics, options)?;
            if options.verbose {
                let _ = writeln!(
                    stderr,
                    "built {}",
                    terminal_text(&executable.to_string_lossy())
                );
            }
            Ok(match command {
                ProjectCommand::Run { .. } => Outcome::Run(executable),
                _ => Outcome::Success,
            })
        }
        Err(BuildError::Program(diagnostics)) => {
            write_diagnostics(stderr, session.sources(), &diagnostics, options)?;
            Ok(Outcome::Diagnostics)
        }
        Err(error) => Err(Box::new(error)),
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

fn write_diagnostics(
    stderr: &mut dyn Write,
    sources: &dyn Sources,
    diagnostics: &[Diagnostic],
    options: OutputOptions,
) -> io::Result<()> {
    for diagnostic in diagnostics {
        let line = match options.format {
            MessageFormat::Human => render(diagnostic, sources, options.color),
            MessageFormat::Json => to_json_line(diagnostic, sources),
        };
        match writeln!(stderr, "{line}") {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            result => result?,
        }
    }
    Ok(())
}

/// Writes a terminal-safe plain error and returns failure status 1.
/// A failed error write has no remaining stream to report it on.
pub fn report_error(stderr: &mut dyn Write, message: &str, color: bool) -> i32 {
    let error = if color {
        "\x1b[1;31merror\x1b[0m"
    } else {
        "error"
    };
    let _ = writeln!(stderr, "{error}: {}", terminal_text(message));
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
