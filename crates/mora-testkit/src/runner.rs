//! The child process of a JIT run (§14.16). A panic in a Mora program exits
//! the process with code 101, so the harness runs each program in a
//! `jit-runner` process of its own and reads what it printed. An executable
//! built ahead of time runs through the same helpers.
//!
//! Each runtime has a runner (§13.2): `jit-runner` for release and
//! `jit-runner-debug` for debug. The manifest can override the runtime
//! a profile uses (§17.4).
//!
//! A direct invocation takes `jit-runner <shown path> <profile>` and reads
//! the case from standard input. The harness appends the resolved runtime,
//! optimization level and overflow setting after the profile name to keep
//! the runner and its caller on the same settings.
//!
//! The runner's standard output and error and its exit code are the program's,
//! unless the program has errors that only code generation finds: then it
//! exits with [`COMPILE_ERROR_EXIT`] and writes [`COMPILE_ERROR_PREFIX`] and
//! the diagnostics. A runner refuses a profile whose runtime it does not
//! link, as an internal error.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use cargo_metadata::Message;
use mora_codegen::{JitProgram, Optimize, Settings};
use mora_driver::Profile;
use mora_target::RuntimeBuild;

use crate::Aot;
use crate::compiler::{Analysis, Checked, FrontEnd, Output, error_free, profile_named};
use crate::harness::{panic_text, without_panic_output};
use crate::ui::rendered;

/// The exit code of the runner when the program has errors, the code a
/// build that fails exits with (§17.1).
pub const COMPILE_ERROR_EXIT: i32 = 1;

/// The first line the runner writes to standard error when the program has
/// errors; the diagnostics follow, rendered.
pub const COMPILE_ERROR_PREFIX: &str = "jit-runner: the program has errors\n";

/// Why the runner could not build a program.
pub(crate) enum BuildError {
    /// The program's own errors, which the front end or code generation
    /// reported.
    Program(Checked),
    /// A failure of the compiler or of the target.
    Internal(String),
}

/// The exit code of the runner when it could not build the program: the
/// program itself never ran.
pub const INTERNAL_ERROR_EXIT: i32 = 70;

/// What the runner writes to standard error before the reason it could not
/// build the program.
pub const INTERNAL_ERROR_PREFIX: &str = "jit-runner: internal error: ";

/// The runner with the debug runtime, a binary of this package that only
/// [`Runners::build`] builds.
pub const DEBUG_RUNNER: &str = "jit-runner-debug";

/// The runner of each runtime; a program runs in the one that links its
/// profile's runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runners {
    /// `jit-runner`, with the release runtime.
    pub release: PathBuf,
    /// [`DEBUG_RUNNER`], with the debug runtime.
    pub debug: PathBuf,
}

impl Runners {
    /// The runner that links `profile`'s runtime.
    pub fn of(&self, profile: Profile) -> &Path {
        match profile.runtime {
            RuntimeBuild::Debug => &self.debug,
            RuntimeBuild::Release => &self.release,
        }
    }

    /// `release`, the `jit-runner` cargo built for the tests in
    /// `target_dir`, and the [`DEBUG_RUNNER`] that `cargo build` builds in
    /// the same target folder and profile, so that it shares what does not
    /// depend on the runtime. One build cannot hold the runtime both with
    /// and without its `debug` feature, since cargo gives a package the same
    /// features throughout a build, so the debug runner takes a build of its
    /// own. A test finds `target_dir` as the parent of its
    /// `CARGO_TARGET_TMPDIR`, which a coverage run moves along with the
    /// executables.
    ///
    /// # Errors
    ///
    /// When cargo cannot be started, fails, or builds no debug runner: the
    /// message holds what cargo printed.
    pub fn build(release: PathBuf, target_dir: &Path) -> Result<Runners, String> {
        let output = debug_runner_command(&release, target_dir)
            .output()
            .map_err(|error| format!("cannot run cargo: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "cargo could not build {DEBUG_RUNNER}:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        let debug = built_executable(&output.stdout, DEBUG_RUNNER)
            .ok_or_else(|| format!("cargo built no {DEBUG_RUNNER}"))?;
        Ok(Runners { release, debug })
    }
}

/// The `cargo build` of [`DEBUG_RUNNER`] into `target_dir`, in the profile
/// `release` was built in, which reports what it built as JSON on standard
/// output. `$CARGO` is the cargo that runs the tests.
fn debug_runner_command(release: &Path, target_dir: &Path) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "build",
            "--locked",
            "-p",
            "mora-testkit",
            "--bin",
            DEBUG_RUNNER,
        ])
        .args(["--features", "debug-runtime"])
        .args(["--message-format", "json-render-diagnostics"])
        .arg("--target-dir")
        .arg(target_dir)
        .args(profile_args(release));
    command
}

/// The arguments that make cargo build in the profile whose folder holds
/// `executable`: none for `debug`, the folder of the default profile.
fn profile_args(executable: &Path) -> Vec<&OsStr> {
    match executable.parent().and_then(Path::file_name) {
        Some(folder) if folder != "debug" => vec![OsStr::new("--profile"), folder],
        _ => Vec::new(),
    }
}

/// The executable of the binary `name` among the messages cargo printed as
/// JSON to `stdout`.
fn built_executable(stdout: &[u8], name: &str) -> Option<PathBuf> {
    Message::parse_stream(stdout)
        .filter_map(Result::ok)
        .find_map(|message| match message {
            Message::CompilerArtifact(artifact) if artifact.target.name == name => {
                artifact.executable.map(PathBuf::from)
            }
            _ => None,
        })
}

enum RunnerProfile {
    FromCase(Profile),
    Resolved(Profile),
}

impl RunnerProfile {
    fn parse(name: &str, settings: &[String]) -> Option<Self> {
        let named = profile_named(name)?;
        match settings {
            [] => Some(Self::FromCase(named)),
            [runtime, optimize, overflow_checks] => {
                let runtime = match runtime.as_str() {
                    "debug" => RuntimeBuild::Debug,
                    "release" => RuntimeBuild::Release,
                    _ => return None,
                };
                let optimize = match optimize.as_str() {
                    "none" => Optimize::None,
                    "speed" => Optimize::Speed,
                    _ => return None,
                };
                let settings = Settings {
                    optimize,
                    overflow_checks: overflow_checks.parse().ok()?,
                    line_tables: false,
                };
                Some(Self::Resolved(Profile {
                    name: named.name,
                    settings,
                    runtime,
                }))
            }
            _ => None,
        }
    }
}

/// Runs the case on standard input and exits with the program's status.
/// The first argument gives its path. The second names its profile, which
/// uses the case's settings in a direct invocation.
///
/// The program is compiled on a thread with the compiler's stack and runs
/// on the main thread, where an executable built ahead of time runs it too
/// (§13.10).
pub fn main() -> ! {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let parsed = match args.as_slice() {
        [path, name, settings @ ..] => {
            RunnerProfile::parse(name, settings).map(|profile| (path, profile))
        }
        _ => None,
    };
    let Some((path, profile)) = parsed else {
        fail("usage: jit-runner <path> <dev|release>, with the program on standard input")
    };
    let mut text = String::new();
    let built = match std::io::stdin().read_to_string(&mut text) {
        Ok(_) => build_quietly(path, &text, profile, mora_rt::DEBUG),
        Err(error) => Err(BuildError::Internal(format!(
            "cannot read the program: {error}"
        ))),
    };
    match built {
        Ok(jit) => std::process::exit(jit.run_main()),
        Err(BuildError::Program(checked)) => compile_error(&checked),
        Err(BuildError::Internal(reason)) => fail(&reason),
    }
}

/// Why a runner that links the debug runtime when `debug_runtime` holds,
/// the release runtime otherwise, cannot run a program built in `profile`.
/// A mismatch means the caller started the wrong runner.
fn runtime_problem(profile: Profile, debug_runtime: bool) -> Option<String> {
    let runtime = |debug: bool| if debug { "debug" } else { "release" };
    let needed = profile.runtime == RuntimeBuild::Debug;
    (needed != debug_runtime).then(|| {
        format!(
            "the {} profile runs on the {} runtime, and this runner links the {} runtime",
            profile.name.as_str(),
            runtime(needed),
            runtime(debug_runtime)
        )
    })
}

/// Reports the errors of the program and exits.
fn compile_error(checked: &Checked) -> ! {
    let mut stderr = std::io::stderr();
    // Nothing is left to report a failed write to.
    let _ = write!(stderr, "{COMPILE_ERROR_PREFIX}{}", rendered(checked));
    let _ = stderr.flush();
    std::process::exit(COMPILE_ERROR_EXIT)
}

/// [`build`] with the panic hook silent: the reason a build fails is written
/// once, by `fail`, and the default hook would repeat it. The hook comes
/// back before the program runs, so a panic of the runtime's own code
/// prints its message.
fn build_quietly(
    path: &str,
    text: &str,
    profile: RunnerProfile,
    debug_runtime: bool,
) -> Result<JitProgram, BuildError> {
    without_panic_output(|| build_jit(path, text, profile, Some(debug_runtime)))
}

/// Reports `reason` as an internal error and exits.
fn fail(reason: &str) -> ! {
    let mut stderr = std::io::stderr();
    // Nothing is left to report a failed write to.
    let _ = writeln!(stderr, "{INTERNAL_ERROR_PREFIX}{reason}");
    let _ = stderr.flush();
    std::process::exit(INTERNAL_ERROR_EXIT)
}

/// Analyzes `text` as `path`, compiles it with the dev profile and runs it,
/// returning its exit code. A panic of the compiler is an error, not a crash.
#[cfg(test)]
fn build_and_run(path: &str, text: &str) -> Result<i32, BuildError> {
    Ok(build(path, text, Profile::dev())?.run_main())
}

/// Analyzes `text` as `path` and compiles it with the resolved `profile`, on a thread with
/// the compiler's stack. The errors of code generation that are
/// the program's, such as a type too large, join the front end's. A panic of
/// the compiler is an error, not a crash.
pub(crate) fn build(path: &str, text: &str, profile: Profile) -> Result<JitProgram, BuildError> {
    build_jit(path, text, RunnerProfile::Resolved(profile), None)
}

fn build_jit(
    path: &str,
    text: &str,
    profile: RunnerProfile,
    debug_runtime: Option<bool>,
) -> Result<JitProgram, BuildError> {
    caught(|| {
        FrontEnd::new().analyzed(path, text, |analysis| {
            compile(analysis, profile, debug_runtime)
        })
    })
}

/// Compiles the analysis of [`build`] in `profile` with
/// [`mora_driver::jit`], on the compiler's thread and in the analysis'
/// database, where the queries the analysis ran keep their results; only
/// the size check, which is not a query, runs again. An analysis with an
/// error, loading's included, is not compiled.
fn compile(
    analysis: Result<Analysis, Checked>,
    profile: RunnerProfile,
    debug_runtime: Option<bool>,
) -> Result<JitProgram, BuildError> {
    let analysis = error_free(analysis).map_err(BuildError::Program)?;
    let profile = match profile {
        RunnerProfile::FromCase(profile) => analysis.profile(profile),
        RunnerProfile::Resolved(profile) => profile,
    };
    if let Some(debug_runtime) = debug_runtime
        && let Some(problem) = runtime_problem(profile, debug_runtime)
    {
        return Err(BuildError::Internal(problem));
    }
    mora_driver::jit(&analysis.db, &analysis.loaded, &profile)
        .map_err(|error| from_driver(error, analysis.checked))
}

/// Analyzes `text` as `path` and builds it ahead of time in `profile` with
/// `aot` into the folder `out_dir`, on a thread with the compiler's stack,
/// and returns the executable's path. The errors are those of [`build`].
pub(crate) fn build_executable(
    path: &str,
    text: &str,
    profile: Profile,
    aot: &Aot,
    out_dir: &Path,
) -> Result<(PathBuf, RuntimeBuild), BuildError> {
    caught(|| {
        FrontEnd::new().analyzed(path, text, |analysis| {
            let analysis = error_free(analysis).map_err(BuildError::Program)?;
            let profile = analysis.profile(profile);
            mora_driver::build(
                &analysis.db,
                &analysis.loaded,
                &aot.target,
                &profile,
                &aot.toolchain,
                out_dir,
            )
            .map(|executable| (executable, profile.runtime))
            .map_err(|error| from_driver(error, analysis.checked))
        })
    })
}

/// The driver's `error` in a build whose analysis found `checked`.
fn from_driver(error: mora_driver::BuildError, checked: Checked) -> BuildError {
    match error {
        mora_driver::BuildError::Program(diagnostics) => BuildError::Program(Checked {
            diagnostics,
            ..checked
        }),
        mora_driver::BuildError::Write { path, source } => {
            BuildError::Internal(format!("{}: {source}", path.display()))
        }
        mora_driver::BuildError::ProjectName(name) => {
            BuildError::Internal(format!("not a project name: {name:?}"))
        }
        error => BuildError::Internal(error.to_string()),
    }
}

/// What `compile` gives, with a panic in it as an internal error: its
/// message, or a fixed text for a payload that is not a string.
fn caught<T>(compile: impl FnOnce() -> Result<T, BuildError>) -> Result<T, BuildError> {
    catch_unwind(AssertUnwindSafe(compile)).map_err(|payload| {
        BuildError::Internal(
            panic_text(payload.as_ref()).unwrap_or_else(|| "the compiler panicked".to_owned()),
        )
    })?
}

/// Runs the case in a `runner` process, built in `profile`, and returns what
/// the program did.
///
/// # Panics
///
/// When the process cannot be started, the program runs longer than
/// `timeout`, a signal ends it, or the runner cannot build it. A panic fails
/// only the case.
///
/// # Errors
///
/// The diagnostics the runner wrote, rendered, when the program has errors
/// that only code generation finds.
pub(crate) fn run_child(
    runner: &Path,
    path: &str,
    text: &str,
    profile: Profile,
    timeout: Duration,
) -> Result<Output, String> {
    let ended = spawn(runner_command(runner, path, profile), text, timeout);
    output_of(ended.code, &ended.stdout, &ended.stderr)
}

/// How a process ended: its exit code (`None` when a signal ended it) and
/// what it wrote to standard output and error.
pub(crate) struct Ended {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Runs `command` with `input` on its standard input and waits for it to
/// end.
///
/// # Panics
///
/// When the process cannot be started or runs longer than `timeout`, which
/// fails only the case.
pub(crate) fn spawn(mut command: Command, input: &str, timeout: Duration) -> Ended {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| {
            panic!(
                "cannot start {}: {error}",
                Path::new(command.get_program()).display()
            )
        });
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    // The pipes are read and written on threads of their own, so a program
    // that fills one cannot stop the others.
    let input = input.to_owned();
    let writer = thread::spawn(move || {
        let mut stdin = stdin;
        // A program that exits without reading its input closes the pipe.
        let _ = stdin.write_all(input.as_bytes());
    });
    let stdout = thread::spawn(move || read_all(stdout));
    let stderr = thread::spawn(move || read_all(stderr));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() >= timeout {
            // The program may have just exited.
            let _ = child.kill();
            let _ = child.wait();
            panic!("the program ran longer than {} s", timeout.as_secs_f64());
        }
        thread::sleep(Duration::from_millis(5));
    };
    let _ = writer.join();
    Ended {
        code: status.code(),
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    }
}

/// The command that runs the case at `path` in a `runner` process, built in
/// `profile`, as [`program_command`] starts it.
fn runner_command(runner: &Path, path: &str, profile: Profile) -> Command {
    let mut command = program_command(runner);
    let Profile {
        name: _,
        runtime,
        settings:
            Settings {
                optimize,
                overflow_checks,
                ..
            },
    } = profile;
    let runtime = match runtime {
        RuntimeBuild::Debug => "debug",
        RuntimeBuild::Release => "release",
    };
    let optimize = match optimize {
        Optimize::None => "none",
        Optimize::Speed => "speed",
    };
    let overflow_checks = if overflow_checks { "true" } else { "false" };
    command.args([
        path,
        profile.name.as_str(),
        runtime,
        optimize,
        overflow_checks,
    ]);
    command
}

/// The command that starts `program`, the runner or an executable built
/// ahead of time. `MORA_BACKTRACE` is cleared, so that the stderr a case
/// expects does not depend on the environment the tests run in (§11.4).
pub(crate) fn program_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_remove(mora_rt::BACKTRACE_SETTING);
    command
}

/// Everything `pipe` yields until it closes.
fn read_all(mut pipe: impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    // A pipe that fails part way leaves what it read, which the case reports.
    let _ = pipe.read_to_end(&mut bytes);
    bytes
}

/// What a finished runner left: its exit code (`None` when a signal ended it)
/// and what it wrote to standard output and error.
///
/// # Panics
///
/// When a signal ended the runner, or it could not build the program, which
/// fails the case.
///
/// # Errors
///
/// The rendered diagnostics, when the runner reported that the program has
/// errors.
pub(crate) fn output_of(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<Output, String> {
    let output = finished(Ended {
        code,
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    });
    if output.exit == INTERNAL_ERROR_EXIT && output.stderr.contains(INTERNAL_ERROR_PREFIX) {
        panic!("{}", output.stderr);
    }
    if output.exit == COMPILE_ERROR_EXIT
        && let Some(shown) = output.stderr.strip_prefix(COMPILE_ERROR_PREFIX)
    {
        return Err(shown.to_owned());
    }
    Ok(output)
}

/// What a process that `ended` did.
///
/// # Panics
///
/// When a signal ended it, which fails the case.
pub(crate) fn finished(ended: Ended) -> Output {
    let stdout = String::from_utf8_lossy(&ended.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&ended.stderr).into_owned();
    let Some(exit) = ended.code else {
        panic!("the program was killed by a signal:\n{stderr}");
    };
    Output {
        stdout,
        stderr,
        exit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Compiler;
    use crate::aot::aot_in;
    use crate::compiler::PROFILES;
    use crate::harness::{HOOK_MARK, assert_gives_the_hook_back};

    #[test]
    fn a_build_that_fails_outside_the_program_is_internal() {
        let internal = |error, expected: &str| {
            let checked = FrontEnd::new().check("a.mr", "return 0;\n");
            let built = from_driver(error, checked);
            assert!(
                matches!(&built, BuildError::Internal(reason) if reason == expected),
                "not {expected:?}"
            );
        };
        let write = mora_driver::BuildError::Write {
            path: "out/app.o".into(),
            source: std::io::Error::other("disk full"),
        };
        internal(write, "out/app.o: disk full");
        let link =
            mora_driver::BuildError::Link(mora_link::LinkError::FileMissing("out/app.o".into()));
        internal(link, "the linker input out/app.o is not a file");
        let name = mora_driver::BuildError::ProjectName("../x".to_owned());
        internal(name, "not a project name: \"../x\"");
    }

    #[test]
    fn a_runner_runs_only_the_profile_of_its_runtime() {
        assert_eq!(runtime_problem(Profile::dev(), true), None);
        assert_eq!(runtime_problem(Profile::release(), false), None);
        assert_eq!(
            runtime_problem(Profile::dev(), false).as_deref(),
            Some(
                "the dev profile runs on the debug runtime, and this runner links the release runtime"
            )
        );
        assert_eq!(
            runtime_problem(Profile::release(), true).as_deref(),
            Some(
                "the release profile runs on the release runtime, and this runner links the debug runtime"
            )
        );
    }

    #[test]
    fn the_runner_protocol_names_each_profile_as_the_manifest_does() {
        for (label, profile) in [("dev", Profile::dev()), ("release", Profile::release())] {
            assert_eq!(profile.name.as_str(), label);
            assert_eq!(crate::compiler::profile_named(label), Some(profile));
        }
    }

    #[test]
    fn each_profile_has_its_runner() {
        let runners = Runners {
            release: "r".into(),
            debug: "d".into(),
        };
        assert_eq!(runners.of(Profile::dev()), Path::new("d"));
        assert_eq!(runners.of(Profile::release()), Path::new("r"));
    }

    #[test]
    fn the_debug_runner_is_built_in_the_profile_of_the_release_one() {
        let args = |path: &'static str| profile_args(Path::new(path));
        assert!(args("target/debug/jit-runner").is_empty());
        assert!(args("jit-runner").is_empty());
        assert_eq!(args("target/release/jit-runner"), ["--profile", "release"]);
        assert_eq!(
            args("target/x86_64-unknown-linux-gnu/fast/jit-runner"),
            ["--profile", "fast"]
        );
        let command =
            debug_runner_command(Path::new("target/release/jit-runner"), Path::new("target"));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            args,
            [
                "build",
                "--locked",
                "-p",
                "mora-testkit",
                "--bin",
                DEBUG_RUNNER,
                "--features",
                "debug-runtime",
                "--message-format",
                "json-render-diagnostics",
                "--target-dir",
                "target",
                "--profile",
                "release"
            ]
        );
    }

    #[test]
    fn the_debug_runner_is_found_among_cargo_s_messages() {
        let artifact = |name: &str, executable: &str| {
            format!(
                r#"{{"reason":"compiler-artifact","package_id":"path+file:///w#mora-testkit@0.0.0","manifest_path":"/w/Cargo.toml","target":{{"kind":["bin"],"crate_types":["bin"],"name":"{name}","src_path":"/w/src/main.rs","edition":"2024","doc":true,"doctest":false,"test":false}},"profile":{{"opt_level":"0","debuginfo":2,"debug_assertions":true,"overflow_checks":true,"test":false}},"features":[],"filenames":["{executable}"],"executable":"{executable}","fresh":true}}"#
            )
        };
        let stdout = format!(
            "{}\n{}\n{{\"reason\":\"build-finished\",\"success\":true}}\n",
            artifact("jit-runner", "/t/jit-runner"),
            artifact(DEBUG_RUNNER, "/t/jit-runner-debug"),
        );
        assert_eq!(
            built_executable(stdout.as_bytes(), DEBUG_RUNNER),
            Some(PathBuf::from("/t/jit-runner-debug"))
        );
        assert_eq!(built_executable(stdout.as_bytes(), "other"), None);
    }

    #[test]
    fn the_runner_command_transmits_every_profile_setting() {
        for base in PROFILES {
            for runtime in [RuntimeBuild::Debug, RuntimeBuild::Release] {
                for optimize in [Optimize::None, Optimize::Speed] {
                    for overflow_checks in [false, true] {
                        let profile = Profile {
                            runtime,
                            settings: Settings {
                                optimize,
                                overflow_checks,
                                line_tables: false,
                            },
                            ..base
                        };
                        let command = runner_command(Path::new("jit-runner"), "a.mr", profile);
                        let args: Vec<_> = command
                            .get_args()
                            .map(|arg| arg.to_str().unwrap().to_owned())
                            .collect();
                        assert_eq!(args[0], "a.mr");
                        assert!(matches!(
                            RunnerProfile::parse(&args[1], &args[2..]),
                            Some(RunnerProfile::Resolved(decoded)) if decoded == profile
                        ));
                    }
                }
            }
        }
    }

    #[test]
    fn the_runner_refuses_a_name_that_is_not_a_profile() {
        let settings = ["debug", "none", "true"].map(str::to_owned);
        for name in ["debug", "Dev", "fast", ""] {
            assert!(RunnerProfile::parse(name, &[]).is_none(), "{name:?}");
            assert!(RunnerProfile::parse(name, &settings).is_none(), "{name:?}");
        }
    }

    #[test]
    fn the_runner_refuses_incomplete_or_invalid_settings() {
        for settings in [
            &["debug"][..],
            &["debug", "none", "invalid"],
            &["debug", "invalid", "true"],
            &["invalid", "speed", "false"],
            &["release", "speed", "false", "extra"],
        ] {
            let settings: Vec<_> = settings.iter().map(|value| (*value).to_owned()).collect();
            assert!(RunnerProfile::parse("release", &settings).is_none());
        }
    }

    #[test]
    fn the_runner_runs_without_the_developers_backtrace_setting() {
        let command = runner_command(Path::new("jit-runner"), "a.mr", Profile::release());
        let setting = mora_rt::BACKTRACE_SETTING;
        let backtrace = command.get_envs().find(|(name, _)| *name == setting);
        // Removed, so a case's exact stderr does not depend on it.
        assert_eq!(backtrace, Some((setting.as_ref(), None)));
    }

    #[test]
    fn output_passes_exit_codes_through() {
        assert_eq!(
            output_of(Some(101), b"x\n", b"panic\n"),
            Ok(Output {
                stdout: "x\n".into(),
                stderr: "panic\n".into(),
                exit: 101
            })
        );
        // A program's own exit code of 1 is not a compile error.
        assert_eq!(output_of(Some(1), b"", b"error: no\n").unwrap().exit, 1);
    }

    #[test]
    #[should_panic(expected = "killed by a signal")]
    fn a_signal_fails_the_case() {
        let _ = output_of(None, b"", b"");
    }

    #[test]
    #[should_panic(expected = "internal error: boom")]
    fn an_internal_error_fails_the_case() {
        let _ = output_of(
            Some(INTERNAL_ERROR_EXIT),
            b"",
            b"jit-runner: internal error: boom\n",
        );
    }

    #[test]
    fn exit_70_without_the_prefix_is_the_program_s_own() {
        assert_eq!(output_of(Some(70), b"", b"other\n").unwrap().exit, 70);
    }

    #[test]
    fn a_compile_error_returns_the_diagnostics() {
        let stderr = format!("{COMPILE_ERROR_PREFIX}error[MR0156]: x\n");
        assert_eq!(
            output_of(Some(COMPILE_ERROR_EXIT), b"", stderr.as_bytes()),
            Err("error[MR0156]: x\n".to_owned())
        );
    }

    #[test]
    fn a_program_runs_and_returns_its_exit_code() {
        assert!(matches!(build_and_run("a.mr", "return 3;\n"), Ok(3)));
    }

    /// A program that nests one construct `n` levels deep, the most the
    /// nesting limit accepts, and what it returns once code generation
    /// lowers it.
    struct Nested {
        name: &'static str,
        text: fn(usize) -> String,
        n: usize,
        returns: Option<i32>,
    }

    /// The constructs whose passes need the most stack a level.
    const NESTED: &[Nested] = &[
        Nested {
            name: "a sum",
            text: |n| format!("let x = 1{};\nreturn x;\n", " + 1".repeat(n)),
            n: 254,
            returns: Some(255),
        },
        Nested {
            name: "parentheses",
            text: |n| format!("return {}1{};\n", "(".repeat(n), ")".repeat(n)),
            n: 254,
            returns: Some(1),
        },
        Nested {
            name: "prefix operators",
            text: |n| format!("let x = {}1;\nreturn x;\n", "- ".repeat(n)),
            n: 254,
            returns: Some(1),
        },
        Nested {
            name: "calls",
            text: |n| {
                let calls = format!("{}1{}", "F(".repeat(n), ")".repeat(n));
                format!("F(x: int): int {{ return x; }}\nreturn {calls};\n")
            },
            n: 254,
            returns: Some(1),
        },
        Nested {
            name: "blocks",
            text: |n| format!("{}{}\nreturn 2;\n", "{ ".repeat(n), "}".repeat(n)),
            n: 256,
            returns: Some(2),
        },
        Nested {
            name: "if statements",
            text: |n| {
                format!(
                    "var x = 0;\n{}x = 1;\nreturn x;\n",
                    "if (x == 0) ".repeat(n)
                )
            },
            n: 253,
            returns: Some(1),
        },
        Nested {
            name: "tuple types",
            text: |n| {
                let ty = format!("{}int, int{}", "(int, ".repeat(n), ")".repeat(n));
                format!("F(t: {ty}) {{}}\nreturn 0;\n")
            },
            n: 255,
            returns: Some(0),
        },
        Nested {
            name: "tuple designations",
            text: |n| format!("let {}x{} = y;\nreturn 0;\n", "(".repeat(n), ")".repeat(n)),
            n: 255,
            returns: None,
        },
        Nested {
            name: "nested types",
            text: |n| format!("{}{}\nreturn 0;\n", "struct A { ".repeat(n), "}".repeat(n)),
            n: 256,
            returns: Some(0),
        },
        Nested {
            name: "union bodies",
            text: |n| format!("{}{}\nreturn 0;\n", "union A{;".repeat(n), "}".repeat(n)),
            n: 256,
            returns: Some(0),
        },
        Nested {
            name: "collections",
            text: |n| format!("let x = {}1{};\n", "[".repeat(n), "]".repeat(n)),
            n: 254,
            returns: None,
        },
        Nested {
            name: "lambdas",
            text: |n| format!("let f = {}1;\n", "(y: int) => ".repeat(n)),
            n: 254,
            returns: None,
        },
        Nested {
            name: "`not` patterns",
            text: |n| format!("let y = 1;\nlet x = y is {}1;\n", "not ".repeat(n)),
            n: 252,
            returns: None,
        },
        Nested {
            name: "`or` patterns",
            text: |n| format!("let y = 1;\nlet x = y is 1{};\n", " or 1".repeat(n)),
            n: 252,
            returns: None,
        },
    ];

    #[test]
    fn every_construct_compiles_at_the_nesting_limit_on_the_compiler_stack() {
        // `build` runs on a thread with exactly the compiler's stack, so a
        // pass that needs more at the limit overflows it here.
        for (nested, profile) in NESTED.iter().flat_map(|n| PROFILES.map(|p| (n, p))) {
            let built = build("a.mr", &(nested.text)(nested.n), profile);
            match (built, nested.returns) {
                (Ok(jit), Some(exit)) => assert_eq!(jit.run_main(), exit, "{}", nested.name),
                // A construct a later milestone lowers goes through every
                // pass up to the one that stops on it.
                (Err(BuildError::Internal(reason)), None) => {
                    assert!(
                        reason.contains("is not lowered until"),
                        "{}: {reason}",
                        nested.name
                    );
                }
                (Err(BuildError::Program(checked)), None) => {
                    let codes: Vec<_> = checked.diagnostics.iter().map(|d| d.code).collect();
                    assert!(
                        !codes.contains(&mora_diag::codes::MR0018),
                        "{}",
                        nested.name
                    );
                }
                _ => panic!("{} did not build as expected", nested.name),
            }
            // One more level is past the limit.
            let Err(BuildError::Program(checked)) =
                build("a.mr", &(nested.text)(nested.n + 1), profile)
            else {
                panic!("{} is not at the limit", nested.name);
            };
            assert!(
                checked
                    .diagnostics
                    .iter()
                    .any(|d| d.code == mora_diag::codes::MR0018),
                "{} is not at the limit",
                nested.name
            );
        }
    }

    #[test]
    fn checks_and_builds_leave_the_calling_thread_s_stack() {
        // 254 nested calls take far more than 256 KiB in the front end.
        let nested = NESTED.iter().find(|nested| nested.name == "calls").unwrap();
        let calls = (nested.text)(nested.n);
        let small = std::thread::Builder::new().stack_size(256 << 10);
        let (diagnostics, built) = small
            .spawn(move || {
                let checked = FrontEnd::new().check("a.mr", &calls);
                (
                    checked.diagnostics.len(),
                    build("a.mr", &calls, Profile::dev()).is_ok(),
                )
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!((diagnostics, built), (0, true));
    }

    #[test]
    fn a_question_mark_at_top_level_waits_for_results() {
        // With the `?` the generated `Main` returns a `Result`, which neither
        // the front end nor code generation takes for `()`; its type and the
        // `?` both wait for results, and the type names the milestone: the
        // program's error, never an internal one.
        for text in ["let x = F()?;\n", "let x = F()?;\nreturn x;\n"] {
            let text = format!("F(): Result<int, string> => Ok(1);\n{text}");
            let built = build_and_run("a.mr", &text);
            let expected = (
                mora_diag::codes::MR0508,
                "an expression with a type of the standard library is not lowered until M3.7",
            );
            assert!(
                matches!(&built, Err(BuildError::Program(checked))
                    if checked.diagnostics.iter()
                        .map(|d| (d.code, d.message.as_str()))
                        .eq([expected])),
                "not the program's error"
            );
        }
    }

    #[test]
    fn a_program_with_errors_is_not_built() {
        let Err(BuildError::Program(checked)) = build_and_run("a.mr", "let x = y;\n") else {
            panic!("not the program's errors");
        };
        assert_eq!(checked.diagnostics.len(), 1);
    }

    /// A case whose root namespace `Std` causes a loading error (`MR0503`).
    const UNDER_STD: &str =
        "//@ manifest project = { name = 'app', namespace = 'Std' }\nreturn 0;\n";

    /// Whether `built` is the program's error with MR0503 alone.
    fn refused_under_std<T>(built: &Result<T, BuildError>) -> bool {
        matches!(built, Err(BuildError::Program(checked))
            if checked.diagnostics.iter().map(|d| d.code).eq([mora_diag::codes::MR0503]))
    }

    #[test]
    fn a_project_under_std_is_not_compiled() {
        // The runner's build, which `jit-runner` runs.
        for profile in PROFILES {
            assert!(
                refused_under_std(&build("a.mr", UNDER_STD, profile)),
                "{profile:?}: not refused with MR0503"
            );
        }
    }

    #[test]
    fn a_project_under_std_is_not_built_ahead_of_time() {
        let dir = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-under-std");
        let aot = aot_in(dir.to_path_buf());
        let out_dir = aot.build_dir(Profile::dev());
        let built = build_executable("a.mr", UNDER_STD, Profile::dev(), &aot, &out_dir);
        assert!(refused_under_std(&built), "not refused with MR0503");
        // No object file was written, so nothing was generated.
        assert_eq!(std::fs::read_dir(&*out_dir).unwrap().count(), 0);
    }

    #[test]
    fn a_program_without_an_entry_point_is_an_error() {
        let Err(BuildError::Internal(reason)) = build_and_run("a.mr", "") else {
            panic!("not an internal error");
        };
        assert_eq!(reason, "the project has no entry point");
    }

    #[test]
    fn a_panic_of_the_compiler_is_an_error() {
        // The panic hook is left alone: a test that changes it races with
        // `a_quiet_build_gives_the_hook_back`.
        let internal = |result: Result<(), BuildError>| match result {
            Err(BuildError::Internal(reason)) => reason,
            _ => panic!("not an internal error"),
        };
        assert_eq!(internal(caught(|| panic!("boom"))), "boom");
        assert_eq!(
            internal(caught(|| std::panic::panic_any(1))),
            "the compiler panicked"
        );
        assert_eq!(
            internal(caught(|| Err(BuildError::Internal("no".to_owned())))),
            "no"
        );
        assert!(caught(|| Ok(())).is_ok());
    }

    #[test]
    fn a_quiet_build_gives_the_hook_back() {
        // A file listed twice makes the analysis panic, on the compiler's
        // thread, with the mark in the path.
        let file = format!("//@ file src/{HOOK_MARK}.mr\n");
        let twice = format!("{file}{file}");
        assert_gives_the_hook_back(|| {
            let profile = || RunnerProfile::FromCase(Profile::dev());
            assert!(build_quietly("a.mr", "return 3;\n", profile(), true).is_ok());
            let Err(BuildError::Internal(reason)) = build_quietly("a.mr", &twice, profile(), true)
            else {
                panic!("not an internal error");
            };
            assert_eq!(
                reason,
                format!("line 2: `src/{HOOK_MARK}.mr` is listed twice")
            );
        });
    }
}
