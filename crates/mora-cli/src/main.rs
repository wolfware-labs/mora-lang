//! The `mora` executable (§17.1).

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Write};
use std::panic;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use mora_cli::{MessageFormat, OutputOptions, ProjectCommand, run_project};
use mora_diag::{Applicability, Code, registry, to_json_object};
use mora_driver::ProfileName;
use mora_link::Toolchain;
use mora_target::{Runtime, RuntimeBuild};
use serde::Serialize;

/// The exit codes of §17.1.
mod exit {
    /// A build or test failed, or the output could not be written.
    pub const FAILURE: i32 = 1;
    /// The command line is wrong, or the command does not exist yet.
    pub const USAGE: i32 = 2;
}

/// The Mora toolchain.
#[derive(Parser)]
#[command(name = "mora", version, propagate_version = true)]
struct Cli {
    /// When to color output.
    #[arg(long, global = true, value_enum, default_value_t = Color::Auto)]
    color: Color,
    /// How to print diagnostics: for people, or one JSON object per line.
    #[arg(long, global = true, value_enum, default_value_t = MessageFormat::Human)]
    message_format: MessageFormat,
    /// Print project progress to stderr.
    #[arg(long, global = true)]
    verbose: bool,
    /// What to do.
    #[command(subcommand)]
    command: Command,
}

/// When diagnostics and messages are colored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Color {
    /// Color when the output is a terminal and NO_COLOR is unset or empty.
    Auto,
    /// Always color.
    Always,
    /// Never color.
    Never,
}

impl From<Color> for clap::ColorChoice {
    fn from(color: Color) -> Self {
        match color {
            Color::Auto => Self::Auto,
            Color::Always => Self::Always,
            Color::Never => Self::Never,
        }
    }
}

/// A project template for `mora new`.
#[derive(Clone, Copy, ValueEnum)]
enum Template {
    /// The program of §2.2 trimmed to one endpoint.
    Web,
}

/// An intermediate form `mora build` can also write.
#[derive(Clone, Copy, ValueEnum)]
enum Emit {
    /// An object file.
    Obj,
    /// MIR after optimization.
    Mir,
    /// Cranelift IR.
    Clif,
}

/// Which fixes the command may apply.
#[derive(Clone, Copy, ValueEnum)]
enum FixLevel {
    Safe,
    Review,
}

fn registered_code(text: &str) -> Result<Code, String> {
    let code = text.parse::<Code>().map_err(|error| error.to_string())?;
    if registry::CODES.iter().any(|entry| entry.code == code) {
        Ok(code)
    } else {
        Err(format!("unregistered diagnostic code {code}"))
    }
}

#[derive(Subcommand)]
#[expect(dead_code, reason = "each command reads its arguments once it exists")]
enum Command {
    /// Create a project.
    New {
        /// The project's name and directory.
        name: String,
        /// Create a library instead of an application.
        #[arg(long)]
        lib: bool,
        /// Start from a template.
        #[arg(long, value_enum)]
        template: Option<Template>,
    },
    /// Build the project into its target directory.
    Build {
        /// Build with the release profile.
        #[arg(long)]
        release: bool,
        /// The target to build for: a built-in name or a description file.
        #[arg(long)]
        target: Option<String>,
        /// Also write an intermediate form.
        #[arg(long, value_enum)]
        emit: Option<Emit>,
    },
    /// Build and run the project.
    Run {
        /// Build with the release profile.
        #[arg(long)]
        release: bool,
        /// Arguments for the program, after `--`.
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    /// Run every analysis and check, without generating code.
    Check,
    /// Apply eligible fixes to this project's source files.
    Fix {
        /// Limit fixes to this diagnostic code. May be repeated.
        #[arg(long, value_name = "MRnnnn", value_parser = registered_code)]
        code: Vec<Code>,
        /// Include fixes up to this level of review.
        #[arg(long, value_enum, default_value_t = FixLevel::Safe)]
        applicability: FixLevel,
    },
    /// Build and run the project's tests.
    Test {
        /// Run only the tests whose name contains this.
        filter: Option<String>,
    },
    /// Format every .mr file in the project.
    Fmt {
        /// Report files that would change instead of changing them.
        #[arg(long)]
        check: bool,
    },
    /// Start the interactive loop.
    Repl,
    /// Explain an error code, with an example of the error and its fix.
    Explain {
        /// A code such as MR0310.
        code: String,
    },
    /// Run the language server on stdin and stdout.
    Lsp,
    /// Turn a mangled symbol back into a Mora name.
    Demangle {
        /// The mangled symbol.
        symbol: OsString,
    },
    /// Print the toolchain version, commit and installed runtime targets.
    Version,
}

impl Command {
    fn name(&self) -> &'static str {
        match self {
            Self::New { .. } => "new",
            Self::Build { .. } => "build",
            Self::Run { .. } => "run",
            Self::Check => "check",
            Self::Fix { .. } => "fix",
            Self::Test { .. } => "test",
            Self::Fmt { .. } => "fmt",
            Self::Repl => "repl",
            Self::Explain { .. } => "explain",
            Self::Lsp => "lsp",
            Self::Demangle { .. } => "demangle",
            Self::Version => "version",
        }
    }
}

fn main() {
    // The cache names the compiler by the image that runs, before anything else.
    mora_driver::pin_running_executable();
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<OsString> = std::env::args_os().collect();
    let color = color_option(&args);
    let mut command = Cli::command().color(color.into());
    let cli = match command
        .try_get_matches_from_mut(&args)
        .and_then(|matches| Cli::from_arg_matches(&matches))
    {
        Ok(cli) => cli,
        Err(error) => return clap_exit(&error.format(&mut command), color),
    };
    let profile = |release| {
        if release {
            ProfileName::Release
        } else {
            ProfileName::Dev
        }
    };
    let project = match cli.command {
        Command::Version => return version(cli.message_format, cli.color),
        Command::Demangle { symbol } => {
            let name = mora_cli::demangle(&symbol);
            return finish(write_stdout_bytes(&name), 0, cli.color);
        }
        Command::Check => ProjectCommand::Check,
        Command::Fix {
            code,
            applicability,
        } => ProjectCommand::Fix(mora_driver::FixRequest {
            level: match applicability {
                FixLevel::Safe => Applicability::Safe,
                FixLevel::Review => Applicability::Review,
            },
            codes: code,
        }),
        Command::Build {
            release,
            target,
            emit,
        } => ProjectCommand::Build {
            profile: profile(release),
            target,
            emit: emit.map(|emit| match emit {
                Emit::Obj => mora_driver::Emit::Object,
                Emit::Mir => mora_driver::Emit::Mir,
                Emit::Clif => mora_driver::Emit::Clif,
            }),
        },
        Command::Run { release, args } => ProjectCommand::Run {
            profile: profile(release),
            args,
        },
        command => {
            let message = format!("`mora {}` is not implemented yet", command.name());
            report_error(&message, cli.color);
            return exit::USAGE;
        }
    };
    let current = match std::env::current_dir() {
        Ok(path) => path,
        Err(error) => {
            return report_error(
                &format!("cannot read the current directory: {error}"),
                cli.color,
            );
        }
    };
    let options = OutputOptions {
        format: cli.message_format,
        color: colored(cli.color),
        verbose: cli.verbose,
    };
    with_compiler_panic_reporting(cli.color, || {
        run_project(&current, project, options, &mut io::stderr())
    })
}

fn with_compiler_panic_reporting(
    color: Color,
    compile: impl FnOnce() -> i32 + panic::UnwindSafe,
) -> i32 {
    panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or("unknown compiler panic");
        report_error(&format!("internal compiler error: {message}"), color);
    }));
    panic::catch_unwind(compile).unwrap_or(101)
}

/// The `--color` value on the command line, read before clap parses it, so
/// that clap's help and usage errors follow it too. The last one before `--`
/// counts; `auto` when there is none or its value is not valid, which clap
/// then reports.
fn color_option(args: &[OsString]) -> Color {
    let mut color = Color::Auto;
    let mut args = args.iter().skip(1);
    while let Some(arg) = args.next() {
        let value = match arg.to_str() {
            Some("--") => break,
            Some("--color") => args.next().map(OsString::as_os_str),
            Some(arg) => arg.strip_prefix("--color=").map(OsStr::new),
            None => None,
        };
        if let Some(value) = value {
            color = value
                .to_str()
                .and_then(|value| Color::from_str(value, false).ok())
                .unwrap_or(Color::Auto);
        }
    }
    color
}

/// Prints what clap stopped on, in clap's colors as `--color` sets them: help
/// or the version on stdout, a usage error on stderr. `Error::exit` would
/// drop a failed write to stdout and exit 0.
fn clap_exit(error: &clap::Error, color: Color) -> i32 {
    let code = error.exit_code();
    let written = error.print();
    if error.use_stderr() {
        // As in `report_error`, a failed write to stderr cannot be reported.
        code
    } else {
        finish(written.and_then(|()| io::stdout().flush()), code, color)
    }
}

/// Writes `text` and a newline to stdout. Every command prints through here:
/// `println!` panics when the write fails, and a panic exits with 101.
fn write_stdout(text: &str) -> io::Result<()> {
    write_stdout_bytes(text.as_bytes())
}

/// Writes `bytes` and a newline to stdout, for text that need not be UTF-8.
fn write_stdout_bytes(bytes: &[u8]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(bytes)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

/// The exit code of a command that ends with `code` once its output is
/// written. A reader that closed the pipe early, as `head -1` does, is not a
/// failure; any other write error is one, and is reported on stderr.
fn finish(written: io::Result<()>, code: i32, color: Color) -> i32 {
    match written {
        Ok(()) => code,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => code,
        Err(error) => {
            report_error(&format!("cannot write to stdout: {error}"), color);
            exit::FAILURE
        }
    }
}

/// Writes `error: <message>` to stderr. A failed write is dropped, since
/// there is nowhere left to report it.
fn report_error(message: &str, color: Color) -> i32 {
    mora_cli::report_error(&mut io::stderr(), message, colored(color))
}

/// Whether stderr gets color.
fn colored(color: Color) -> bool {
    match color {
        Color::Always => true,
        Color::Never => false,
        // no-color.org: only a non-empty NO_COLOR turns color off.
        Color::Auto => {
            std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
                && io::stderr().is_terminal()
        }
    }
}

/// What `mora version` prints as JSON, one object on one line.
#[derive(Serialize)]
struct VersionJson<'a> {
    /// The schema name and version, the first key of every JSON object the
    /// toolchain prints (§17.10).
    schema: &'static str,
    /// The toolchain version.
    version: &'a str,
    /// The commit the toolchain was built from.
    commit: &'a str,
    /// The targets whose runtime library is installed, sorted (§19.2).
    runtime_targets: &'a [String],
}

impl VersionJson<'_> {
    const SCHEMA: &'static str = "mora.version/1";
}

fn version(format: MessageFormat, color: Color) -> i32 {
    let version = env!("CARGO_PKG_VERSION");
    let commit = env!("MORA_COMMIT");
    let targets = runtime_targets();
    let text = if format == MessageFormat::Json {
        let json = VersionJson {
            schema: VersionJson::SCHEMA,
            version,
            commit,
            runtime_targets: &targets,
        };
        // Serializing a plain struct of strings cannot fail.
        to_json_object(&json).unwrap_or_default()
    } else {
        let targets = if targets.is_empty() {
            "none".to_owned()
        } else {
            targets.join(", ")
        };
        format!("mora {version}\ncommit: {commit}\nruntime targets: {targets}")
    };
    finish(write_stdout(&text), 0, color)
}

/// The targets with a runtime library in the toolchain's `lib/rt/` (§19.2),
/// found from the executable's place in `bin/`.
fn runtime_targets() -> Vec<String> {
    let runtime = Runtime::Hosted.library(RuntimeBuild::Release);
    let rt = std::env::current_exe()
        .ok()
        .and_then(|exe| Toolchain::beside(&exe))
        .map(|toolchain| toolchain.lib.join("rt"))
        .unwrap_or_default();
    let mut targets: Vec<String> = std::fs::read_dir(rt)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join(runtime).is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    targets.sort();
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANIC_MARKER: &str = "MORA_TEST_COMPILER_PANIC_REPORT";

    #[test]
    fn the_compiler_panic_report_keeps_text_payloads_and_exit_101() {
        let output =
            mora_test_support::child_test("tests::compiler_panics_report_in_a_child", PANIC_MARKER)
                .output()
                .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        for message in ["literal panic", "owned panic", "unknown compiler panic"] {
            assert!(
                stderr.contains(&format!("error: internal compiler error: {message}")),
                "{stderr}"
            );
        }
    }

    /// Replaces the panic hook, so it runs alone in a child process.
    #[test]
    #[ignore = "runs in a child process"]
    fn compiler_panics_report_in_a_child() {
        mora_test_support::only_in_child(PANIC_MARKER, || {
            for compile in [
                (|| panic!("literal panic")) as fn() -> i32,
                || panic::panic_any("owned panic".to_owned()),
                || panic::panic_any(7),
            ] {
                assert_eq!(with_compiler_panic_reporting(Color::Never, compile), 101);
            }
        });
    }

    #[test]
    fn version_json_escapes_quotes_backslashes_and_controls() {
        let json = VersionJson {
            schema: VersionJson::SCHEMA,
            version: "1\"2",
            commit: "a\\b",
            runtime_targets: &["t\tx".to_owned(), "\u{1}".to_owned()],
        };
        assert_eq!(
            to_json_object(&json).unwrap(),
            concat!(
                r#"{"schema":"mora.version/1","version":"1\"2","commit":"a\\b","#,
                r#""runtime_targets":["t\tx","\u0001"]}"#
            )
        );
    }

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_color_option_is_found_before_parsing() {
        let color = |args: &[&str]| {
            let args: Vec<OsString> = ["mora"].iter().chain(args).map(OsString::from).collect();
            color_option(&args)
        };
        assert_eq!(color(&[]), Color::Auto);
        assert_eq!(color(&["--color", "never", "--help"]), Color::Never);
        assert_eq!(color(&["--color=always", "check"]), Color::Always);
        assert_eq!(color(&["check", "--color", "never"]), Color::Never);
        assert_eq!(color(&["--color", "always", "--color=never"]), Color::Never);
        assert_eq!(color(&["--color", "purple"]), Color::Auto);
        assert_eq!(color(&["--color"]), Color::Auto);
        assert_eq!(color(&["run", "--", "--color", "always"]), Color::Auto);
        // The program's own name is not an option.
        let args = [OsString::from("--color=always")];
        assert_eq!(color_option(&args), Color::Auto);
    }

    #[cfg(unix)]
    #[test]
    fn the_color_option_skips_an_argument_that_is_not_text() {
        use std::os::unix::ffi::OsStringExt;
        let args = [
            OsString::from("mora"),
            OsString::from("--color=never"),
            OsString::from_vec(vec![0xff, 0xfe]),
        ];
        assert_eq!(color_option(&args), Color::Never);
    }
}
