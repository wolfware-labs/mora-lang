//! The runner processes and the front end that starts them.
#![allow(clippy::unwrap_used)]
// Helpers below unwrap too, and `allow-unwrap-in-tests` covers only test functions.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use mora_hir::test_support::doubling;
use mora_test_support::Scratch;
use mora_testkit::{Aot, Backend, Compiler, FrontEnd, Profile, Runners};

/// The runner of each runtime, the debug one built once for every test.
fn runners() -> Runners {
    static RUNNERS: OnceLock<Runners> = OnceLock::new();
    RUNNERS
        .get_or_init(|| {
            Runners::build(
                env!("CARGO_BIN_EXE_jit-runner").into(),
                &Path::new(env!("CARGO_TARGET_TMPDIR")).join(".."),
            )
            .unwrap_or_else(|problem| panic!("{problem}"))
        })
        .clone()
}

fn front_end() -> FrontEnd {
    FrontEnd::with_runners(runners())
}

/// The folder the AOT builds of the test `name` go in, new and empty,
/// removed with what is left in it on drop, a panic included.
fn run_dir(name: &str) -> Scratch {
    Scratch::new(Path::new(env!("CARGO_TARGET_TMPDIR")).join("runner"), name)
}

/// A front end that also builds programs ahead of time, into `dir`.
fn with_aot(dir: &Path) -> FrontEnd {
    front_end().with_aot(Aot::dev(dir.to_owned()).unwrap_or_else(|problem| panic!("{problem}")))
}

/// What the release runner gives for the program `input` as `a.mr`.
fn runner_with(input: &[u8]) -> std::process::Output {
    runner_output(&runners().release, "release", input)
}

/// What `runner` gives for the program `input` as `a.mr`, built in the
/// profile named `profile`.
fn runner_output(runner: &Path, profile: &str, input: &[u8]) -> std::process::Output {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new(runner)
        .args(["a.mr", profile])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A runner that refuses its arguments exits without reading its input
    // and closes the pipe, which the exit code and stderr then show.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

/// A program with a local tuple of two 1 GiB structs, too large, which
/// only code generation sees.
fn tuple_too_large() -> String {
    let mut text = doubling(28);
    text.push_str("var t: (S28, S28);\n");
    text
}

#[test]
fn the_runner_runs_a_program_and_returns_its_output() {
    let output = front_end()
        .run(
            "a.mr",
            "Console.WriteLine(1);\nreturn 3;\n",
            Backend::Jit,
            Profile::dev(),
        )
        .unwrap();
    assert_eq!(output.stdout, "1\n");
    assert_eq!(output.stderr, "");
    assert_eq!(output.exit, 3);
}

#[test]
fn an_interpolated_string_is_formatted_by_std() {
    let text = "Console.WriteLine($\"{1}\");\n";
    let mir = front_end().mir("a.mr", text).unwrap();
    assert!(mir.contains("Std.Formatter.Begin"), "{mir}");
    for profile in [Profile::dev(), Profile::release()] {
        let output = front_end()
            .run("a.mr", text, Backend::Jit, profile)
            .unwrap();
        assert_eq!(output.stdout, "1\n", "{profile:?}: {}", output.stderr);
        assert_eq!(output.exit, 0, "{profile:?}");
    }
}

#[test]
fn a_panic_reaches_stderr_with_exit_101() {
    let text = "Console.WriteLine(\"before\");\nlet max = 2147483647;\nlet one = 1;\nlet sum = max + one;\nConsole.WriteLine(sum);\n";
    let output = front_end()
        .run("a.mr", text, Backend::Jit, Profile::dev())
        .unwrap();
    assert_eq!(output.stdout, "before\n");
    assert!(
        output
            .stderr
            .starts_with("panic at src/Program.mr:4:11: arithmetic overflow"),
        "{}",
        output.stderr
    );
    assert_eq!(output.exit, 101);
}

#[test]
fn each_profile_runs_with_its_runtime() {
    // The debug runtime prints a backtrace after a panic's text (§11.4);
    // the release runtime prints none, since the runner clears
    // `MORA_BACKTRACE`. A division by zero panics in both profiles.
    let text = "Div(a: int, b: int): int => a / b;\nConsole.WriteLine(Div(7, 0));\n";
    let debug = front_end()
        .run("a.mr", text, Backend::Jit, Profile::dev())
        .unwrap();
    assert!(
        debug.stderr.contains("\nbacktrace:\n   0: "),
        "{}",
        debug.stderr
    );
    let release = front_end()
        .run("a.mr", text, Backend::Jit, Profile::release())
        .unwrap();
    assert_eq!(release.exit, 101, "{}", release.stderr);
    assert!(!release.stderr.contains("backtrace:"), "{}", release.stderr);
}

const PROFILE_OVERFLOW: &str =
    "let max = 2147483647;\nlet one = 1;\nConsole.WriteLine(max + one);\n";

fn check_public_profile(name: &str, text: &str, profile: Profile, expected: &mora_testkit::Output) {
    let dir = run_dir(name);
    let compiler = with_aot(&dir);
    for backend in [Backend::Aot, Backend::Jit] {
        let output = compiler.run("a.mr", text, backend, profile).unwrap();
        assert_eq!(output.exit, expected.exit, "{backend:?}: {output:?}");
        assert_eq!(
            output.stdout.replace("\r\n", "\n"),
            expected.stdout,
            "{backend:?}"
        );
        assert_eq!(
            output.stderr.replace("\r\n", "\n"),
            expected.stderr,
            "{backend:?}"
        );
    }
}

#[test]
fn public_profile_keeps_caller_overflow_checks_without_a_manifest() {
    let mut profile = Profile::release();
    profile.settings.optimize = mora_codegen::Optimize::None;
    profile.settings.overflow_checks = true;
    let expected = mora_testkit::Output {
        stdout: String::new(),
        stderr: "panic at src/Program.mr:3:19: arithmetic overflow: 2147483647 + 1\n".into(),
        exit: 101,
    };
    check_public_profile(
        "profile-caller-overflow",
        PROFILE_OVERFLOW,
        profile,
        &expected,
    );
}

#[test]
fn public_profile_keeps_caller_runtime_without_a_manifest() {
    let profile = Profile {
        runtime: mora_target::RuntimeBuild::Release,
        ..Profile::dev()
    };
    let expected = mora_testkit::Output {
        stdout: String::new(),
        stderr: "panic at src/Program.mr:1:1: caller selected its runtime\n".into(),
        exit: 101,
    };
    check_public_profile(
        "profile-caller-runtime",
        "panic(\"caller selected its runtime\");\n",
        profile,
        &expected,
    );
}

#[test]
fn public_profile_manifest_overrides_written_fields_and_keeps_the_others() {
    let mut profile = Profile::dev();
    profile.settings.overflow_checks = false;
    let text = format!(
        "//@ manifest [project]\n//@ manifest name='app'\n//@ manifest [profile.dev]\n//@ manifest runtime='release'\n{PROFILE_OVERFLOW}panic(\"manifest selected its runtime\");\n"
    );
    let expected = mora_testkit::Output {
        stdout: "-2147483648\n".into(),
        stderr: "panic at src/Program.mr:8:1: manifest selected its runtime\n".into(),
        exit: 101,
    };
    check_public_profile("profile-manifest-precedence", &text, profile, &expected);
}

#[test]
fn public_profile_manifest_overflow_overrides_the_caller_without_changing_the_runtime() {
    let profile = Profile {
        runtime: mora_target::RuntimeBuild::Release,
        ..Profile::dev()
    };
    let text = format!(
        "//@ manifest [project]\n//@ manifest name='app'\n//@ manifest [profile.dev]\n//@ manifest overflow-checks=false\n{PROFILE_OVERFLOW}panic(\"caller kept its runtime\");\n"
    );
    let expected = mora_testkit::Output {
        stdout: "-2147483648\n".into(),
        stderr: "panic at src/Program.mr:8:1: caller kept its runtime\n".into(),
        exit: 101,
    };
    check_public_profile("profile-manifest-overflow", &text, profile, &expected);
}

#[test]
fn a_program_with_errors_is_not_run() {
    let checked = front_end()
        .run("a.mr", "let x = y;\n", Backend::Jit, Profile::dev())
        .unwrap_err();
    assert_eq!(checked.diagnostics.len(), 1);
}

#[test]
#[should_panic(expected = "ran longer than")]
fn a_program_that_runs_too_long_fails_its_case() {
    let _ = front_end().with_timeout(Duration::from_millis(500)).run(
        "a.mr",
        "while (true) {}\n",
        Backend::Jit,
        Profile::dev(),
    );
}

#[test]
#[should_panic(expected = "cannot start")]
fn a_missing_runner_fails_the_case() {
    let missing = Runners {
        release: "/nonexistent/jit-runner".into(),
        debug: "/nonexistent/jit-runner-debug".into(),
    };
    let _ =
        FrontEnd::with_runners(missing).run("a.mr", "return 0;\n", Backend::Jit, Profile::dev());
}

#[test]
#[should_panic(expected = "internal error")]
fn a_program_the_runner_cannot_build_fails_the_case() {
    // The parent only analyzes; a program with no entry point passes that and
    // the runner reports it.
    let _ = front_end().run("a.mr", "", Backend::Jit, Profile::dev());
}

#[test]
fn input_that_is_not_text_is_an_internal_error() {
    let output = runner_with(&[0xff, 0xfe]);
    assert_eq!(output.status.code(), Some(70));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("jit-runner: internal error: cannot read the program"),
        "{stderr}"
    );
}

#[test]
fn a_runner_refuses_the_profile_of_the_other_runtime() {
    let runners = runners();
    for (runner, profile, problem) in [
        (
            &runners.release,
            "dev",
            "the dev profile runs on the debug runtime, and this runner links the release runtime",
        ),
        (
            &runners.debug,
            "release",
            "the release profile runs on the release runtime, and this runner links the debug runtime",
        ),
    ] {
        let output = runner_output(runner, profile, b"return 0;\n");
        assert_eq!(output.status.code(), Some(70), "{profile}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!("jit-runner: internal error: {problem}\n")
        );
    }
    // Each runs the profile of its runtime.
    assert_eq!(
        runner_output(&runners.debug, "dev", b"return 3;\n")
            .status
            .code(),
        Some(3)
    );
    assert_eq!(runner_with(b"return 3;\n").status.code(), Some(3));
}

#[test]
fn a_runner_without_a_path_is_a_usage_error() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_jit-runner"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_usage_error(output);
}

#[test]
fn the_release_runner_refuses_debug_as_a_profile_name() {
    let runners = runners();
    let output = runner_output(&runners.release, "debug", b"return 0;\n");
    assert_usage_error(output);
}

fn assert_usage_error(output: std::process::Output) {
    assert_eq!(output.status.code(), Some(70));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "jit-runner: internal error: usage: jit-runner <path> <dev|release>, with the program on \
         standard input\n"
    );
}

#[test]
fn an_error_only_code_generation_finds_is_a_compile_error() {
    let text = tuple_too_large();
    // The runner reports it as a build that fails, not as its own error.
    let out = runner_with(text.as_bytes());
    assert_eq!(
        out.status.code(),
        Some(mora_testkit::runner::COMPILE_ERROR_EXIT)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.starts_with("jit-runner: the program has errors\nerror[MR0156]"),
        "{stderr}"
    );
    let checked = front_end()
        .run("a.mr", &text, Backend::Jit, Profile::dev())
        .unwrap_err();
    let codes: Vec<String> = checked
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.to_string())
        .collect();
    assert_eq!(codes, ["MR0156"]);
}

#[test]
fn a_tuple_too_large_is_shown_as_its_diagnostic() {
    let checked = front_end()
        .run("a.mr", &tuple_too_large(), Backend::Jit, Profile::dev())
        .unwrap_err();
    let shown = mora_testkit::ui::rendered(&checked);
    assert!(
        shown.starts_with("error[MR0156]: a value of `(S28, S28)` would take more than"),
        "{shown}"
    );
}

#[cfg(unix)]
#[test]
fn an_aot_build_runs_under_its_emulator() {
    let dir = run_dir("aot emulator");
    let script = dir.join("emulator");
    mora_test_support::write_script(
        &script,
        r#"printf '%s\n' "$@" > "${0%/*}/arguments"
exec "$@"
"#,
    );
    let aot = Aot::dev(dir.to_path_buf()).unwrap().with_emulator(script);
    let compiler = FrontEnd::new().with_aot(aot);
    assert_eq!(compiler.backends(), [Backend::Aot]);
    let output = compiler
        .run(
            "a.mr",
            "Console.WriteLine(42);\nreturn 7;\n",
            Backend::Aot,
            Profile::dev(),
        )
        .unwrap();
    assert_eq!(output.stdout, "42\n");
    assert_eq!(output.stderr, "");
    assert_eq!(output.exit, 7);
    let exe = dir
        .join(format!("build-0-dev-{}", std::process::id()))
        .join("app");
    assert_eq!(
        std::fs::read_to_string(dir.join("arguments")).unwrap(),
        format!("{}\n", exe.display())
    );
}

#[test]
fn the_aot_build_runs_a_program_and_leaves_no_files() {
    let dir = run_dir("aot-runs");
    let front_end = with_aot(&dir);
    assert_eq!(front_end.backends(), [Backend::Jit, Backend::Aot]);
    for profile in [Profile::dev(), Profile::release()] {
        let output = front_end
            .run(
                "tests/run/a.mr",
                "Console.WriteLine(1);\nreturn 3;\n",
                Backend::Aot,
                profile,
            )
            .unwrap();
        assert_eq!(output.stdout.replace("\r\n", "\n"), "1\n");
        assert_eq!(output.stderr, "");
        assert_eq!(output.exit, 3);
    }
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0);
}

/// A case whose name holds `%`, which lld cannot write to, builds and
/// runs: the build folder's name does not come from the case.
#[test]
fn a_case_named_with_a_percent_builds_ahead_of_time() {
    let dir = run_dir("aot-percent");
    let output = with_aot(&dir)
        .run(
            "tests/run/foo%bar.mr",
            "return 4;\n",
            Backend::Aot,
            Profile::dev(),
        )
        .unwrap();
    assert_eq!(output.exit, 4);
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0);
}

#[test]
fn a_panic_of_an_aot_build_reaches_stderr_with_exit_101() {
    let dir = run_dir("aot-panic");
    let text =
        "let max = 2147483647;\nlet one = 1;\nlet sum = max + one;\nConsole.WriteLine(sum);\n";
    let output = with_aot(&dir)
        .run("a.mr", text, Backend::Aot, Profile::dev())
        .unwrap();
    assert!(
        output
            .stderr
            .starts_with("panic at src/Program.mr:3:11: arithmetic overflow"),
        "{}",
        output.stderr
    );
    assert_eq!(output.exit, 101);
}

#[test]
fn an_aot_build_with_errors_returns_them() {
    let dir = run_dir("aot-errors");
    let front_end = with_aot(&dir);
    let checked = front_end
        .run("a.mr", "let x = y;\n", Backend::Aot, Profile::dev())
        .unwrap_err();
    assert_eq!(checked.diagnostics.len(), 1);
    // An error only code generation finds comes back as its diagnostic too.
    let checked = front_end
        .run("a.mr", &tuple_too_large(), Backend::Aot, Profile::dev())
        .unwrap_err();
    let codes: Vec<String> = checked
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.to_string())
        .collect();
    assert_eq!(codes, ["MR0156"]);
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0);
}

#[test]
#[should_panic(expected = "ran longer than")]
fn an_aot_build_that_runs_too_long_fails_its_case() {
    let dir = run_dir("aot-timeout");
    let _ = with_aot(&dir).with_timeout(Duration::from_millis(500)).run(
        "a.mr",
        "while (true) {}\n",
        Backend::Aot,
        Profile::dev(),
    );
}

/// A run killed before it cleaned up leaves its build folder; a later run,
/// or one beside it, builds in a folder of its own and leaves that one be.
#[test]
fn a_build_folder_left_by_another_run_is_not_in_the_way() {
    let dir = run_dir("aot-left");
    // This run's first build folder, without a process id and with another's.
    let left = [dir.join("build-0-dev"), dir.join("build-0-dev-1")];
    for folder in &left {
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join("kept"), "x").unwrap();
    }
    let output = with_aot(&dir)
        .run("a.mr", "return 4;\n", Backend::Aot, Profile::dev())
        .unwrap();
    assert_eq!(output.exit, 4);
    for folder in &left {
        assert!(folder.join("kept").is_file(), "{}", folder.display());
    }
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), left.len());
}

#[test]
#[should_panic(expected = "build-0-dev-")]
fn a_build_folder_of_this_run_that_exists_is_not_reused() {
    let dir = run_dir("aot-taken");
    // The folder of the first build of this run's front end.
    std::fs::create_dir(dir.join(format!("build-0-dev-{}", std::process::id()))).unwrap();
    let _ = with_aot(&dir).run("a.mr", "return 0;\n", Backend::Aot, Profile::dev());
}

#[test]
#[should_panic(expected = "this front end has no toolchain")]
fn an_aot_run_on_a_front_end_without_a_toolchain_is_a_bug() {
    let _ = front_end().run("a.mr", "return 0;\n", Backend::Aot, Profile::dev());
}

/// A link that fails is no error of the program: the case fails with it.
#[test]
#[should_panic(expected = "reinstall the toolchain")]
fn an_aot_build_whose_link_fails_fails_its_case() {
    let dir = run_dir("aot-no-toolchain");
    let aot = Aot::new(
        mora_link::Toolchain::at(dir.join("missing")),
        mora_target::Target::host().unwrap(),
        dir.to_path_buf(),
    );
    let _ = front_end()
        .with_aot(aot)
        .run("a.mr", "return 0;\n", Backend::Aot, Profile::dev());
}

#[test]
fn a_debug_runner_cargo_cannot_build_is_reported_with_what_cargo_printed() {
    let dir = run_dir("no-profile");
    // The release runner's folder names the profile to build in.
    let problem = Runners::build(dir.join("no-such-profile/jit-runner"), &dir).unwrap_err();
    assert!(
        problem.starts_with("cargo could not build jit-runner-debug:\n")
            && problem.contains("no-such-profile"),
        "{problem}"
    );
}
