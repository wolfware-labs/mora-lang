//! Run tests: a `.mr` program with `// expect:` lines giving its standard
//! output, one line each, `// stderr:` lines giving its standard error the
//! same way (empty by default), and an optional `// exit:` line giving its
//! exit code (0 by default). The program runs in both profiles, and a line
//! written `// expect[debug]:`, `// stderr[release]:` and so on holds only
//! for that profile.

use std::collections::BTreeSet;

use mora_diag::expectations::{EXIT, EXPECT, SKIP, STDERR, split_marker};
use mora_rt::panic::PANIC_EXIT_CODE;
use mora_target::RuntimeBuild;

use crate::Profile;
use crate::compiler::{Backend, Compiler, Output, PROFILES, profile_name, profile_named};
use crate::diff::diff;
use crate::ui::rendered;

/// What a run test expects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    pub stdout: String,
    pub stderr: String,
    pub exit: i32,
}

/// Reads the `// expect:`, `// stderr:` and `// exit:` lines that hold for
/// `profile`: those without a profile and those marked with its name, as
/// `// exit[release]: 0`. The text after the marker, less one space, is a
/// line of output.
///
/// # Errors
///
/// A line marked with a name that is not a profile, an exit code that is
/// not a number, and a second exit code for one profile: two plain
/// `// exit:` lines, or a plain one and one marked for the profile. The
/// `// expect:` and `// stderr:` lines, plain or marked, add up in order.
pub fn expected(text: &str, profile: Profile) -> Result<Expected, String> {
    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut exit = None;
    for (number, line) in (1usize..).zip(text.lines()) {
        let line = line.trim_start();
        if let Some(rest) = marked(line, EXPECT, profile, number)? {
            push_line(&mut stdout, rest);
        } else if let Some(rest) = marked(line, STDERR, profile, number)? {
            push_line(&mut stderr, rest);
        } else if let Some(rest) = marked(line, EXIT, profile, number)? {
            if exit.is_some() {
                let written = &line[..line.len() - rest.len()];
                let profile = profile_name(profile);
                return Err(format!(
                    "line {number}: `{written}` gives the {profile} profile a second exit code"
                ));
            }
            let code = rest.trim();
            exit = Some(
                code.parse()
                    .map_err(|_| format!("line {number}: `{code}` is not an exit code"))?,
            );
        }
    }
    Ok(Expected {
        stdout,
        stderr,
        exit: exit.unwrap_or(0),
    })
}

/// The text after `marker:` on `line`, or after `marker[name]:` when `name`
/// is the name of `profile`; `None` for another line, and for a line marked
/// for the other profile.
///
/// # Errors
///
/// When `name` is not the name of a profile.
fn marked<'a>(
    line: &'a str,
    marker: &str,
    profile: Profile,
    number: usize,
) -> Result<Option<&'a str>, String> {
    let Some((name, rest)) = split_marker(line, marker) else {
        return Ok(None);
    };
    let Some(name) = name else {
        return Ok(Some(rest));
    };
    match profile_named(name) {
        Some(named) => Ok((named.name == profile.name).then_some(rest)),
        None => Err(format!("line {number}: `{name}` is not a profile")),
    }
}

/// Adds the line of output `rest`, the text after a marker, to `out`: less
/// the one space after the marker, and with its line ending.
fn push_line(out: &mut String, rest: &str) {
    out.push_str(rest.strip_prefix(' ').unwrap_or(rest));
    out.push('\n');
}

/// What `text` expects in each profile, in the order of [`PROFILES`].
///
/// # Errors
///
/// As [`expected`].
fn expectations(text: &str) -> Result<Vec<(Profile, Expected)>, String> {
    PROFILES
        .iter()
        .map(|&profile| Ok((profile, expected(text, profile)?)))
        .collect()
}

/// The architecture and reason of each skip in a run case.
fn skips(text: &str) -> Result<Vec<(&str, &str)>, String> {
    let mut skips = Vec::new();
    if !text.contains(SKIP) {
        return Ok(skips);
    }
    let arches: BTreeSet<_> = mora_target::builtin_names()
        .filter_map(|name| {
            mora_target::Target::builtin(name)
                .ok()
                .map(|target| target.arch)
        })
        .collect();
    for (number, line) in (1usize..).zip(text.lines()) {
        let line = line.trim_start();
        let Some((name, rest)) = split_marker(line, SKIP) else {
            if line
                .strip_prefix(SKIP)
                .is_some_and(|suffix| suffix.starts_with('['))
            {
                return Err(format!("line {number}: expected `// skip[arch]: reason`"));
            }
            continue;
        };
        let Some(name) = name else {
            return Err(format!(
                "line {number}: `// skip` needs an architecture in brackets"
            ));
        };
        if !arches.contains(name) {
            return Err(format!(
                "line {number}: no built-in target has architecture `{name}`"
            ));
        }
        let rest = rest.trim();
        if rest.is_empty() {
            return Err(format!("line {number}: `// skip[{name}]` needs a reason"));
        }
        if skips.iter().any(|&(arch, _)| arch == name) {
            return Err(format!("line {number}: a second `// skip` for `{name}`"));
        }
        skips.push((name, rest));
    }
    Ok(skips)
}

fn selected_backends(compiler: &dyn Compiler, text: &str) -> Result<Vec<Backend>, String> {
    let backends = compiler.backends();
    let skips = skips(text)?;
    if skips.is_empty() {
        return Ok(backends.to_vec());
    }
    Ok(backends
        .iter()
        .copied()
        .filter(|&backend| {
            let arch = compiler.arch(backend);
            !skips.iter().any(|&(name, _)| Some(name) == arch.as_deref())
        })
        .collect())
}

/// Builds and runs a spec example on every backend in each profile.
/// Rejects run-case skips and compares each run's output, error
/// output and exit code with the ones expected in that profile, and those
/// of the AOT build with the JIT's in the same profile, which must agree
/// (§20.1). A backtrace after a panic's text is left out of both
/// comparisons because its frames differ between backends and targets.
/// A run linked with the debug runtime must print a backtrace with frames
/// after a panic that owes one (§11.4).
/// Returns the problems, empty when the case passes.
pub fn check(compiler: &dyn Compiler, path: &str, text: &str) -> Vec<String> {
    for (number, line) in (1usize..).zip(text.lines()) {
        if line
            .trim()
            .strip_prefix(SKIP)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '[']))
        {
            return vec![format!(
                "line {number}: `// skip` applies to run cases only"
            )];
        }
    }
    let expectations = match expectations(text) {
        Ok(expectations) => expectations,
        Err(problem) => return vec![problem],
    };
    let backends = compiler.backends();
    if backends.is_empty() {
        return vec!["the compiler has no backend to run programs with".to_owned()];
    }
    run_backends(compiler, path, text, backends, &expectations)
}

fn run_backends(
    compiler: &dyn Compiler,
    path: &str,
    text: &str,
    backends: &[Backend],
    expectations: &[(Profile, Expected)],
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut outputs = Vec::new();
    for &backend in backends {
        for (profile, expected) in expectations {
            let name = format!("{} {}", backend.name(), profile_name(*profile));
            let (output, runtime) = match compiler.run_with_runtime(path, text, backend, *profile) {
                Ok(output) => output,
                Err(checked) => {
                    problems.push(format!("{name}: the build failed:\n{}", rendered(&checked)));
                    continue;
                }
            };
            // A program that prints with `\r\n` on Windows passes the same
            // test.
            let stdout = output.stdout.replace("\r\n", "\n");
            if stdout != expected.stdout {
                problems.push(format!(
                    "{name}: stdout differs (- expected, + actual):\n{}",
                    diff(&expected.stdout, &stdout)
                ));
            }
            let written = output.stderr.replace("\r\n", "\n");
            if runtime == RuntimeBuild::Debug {
                problems.extend(
                    backtrace_problem(&written, output.exit)
                        .map(|problem| format!("{name}: {problem}:\n{written}")),
                );
            }
            let stderr = without_backtrace(&written, output.exit);
            if stderr != expected.stderr {
                problems.push(format!(
                    "{name}: stderr differs (- expected, + actual):\n{}",
                    diff(&expected.stderr, stderr)
                ));
            }
            if output.exit != expected.exit {
                problems.push(format!(
                    "{name}: exit code {}, expected {}",
                    output.exit, expected.exit
                ));
            }
            let exit = output.exit;
            outputs.push((
                backend,
                *profile,
                Output {
                    stdout,
                    stderr: stderr.to_owned(),
                    exit,
                },
            ));
        }
    }
    let of = |backend: Backend| {
        outputs
            .iter()
            .filter(move |(which, _, _)| *which == backend)
    };
    for (_, profile, aot) in of(Backend::Aot) {
        if let Some((_, _, jit)) = of(Backend::Jit).find(|(_, same, _)| same == profile) {
            problems.extend(disagreement(*profile, jit, aot));
        }
    }
    problems
}

/// The line a backtrace starts with, after a panic's text (§11.4).
const BACKTRACE_LINE: &str = "\nbacktrace:\n";

/// Where the backtrace the debug runtime prints after a panic's text
/// (§11.4) starts in `stderr`, written by a program that exited with
/// `exit`: at the last [`BACKTRACE_LINE`], when the program exited with the
/// panic's code and the line before it is a panic's text that owes one. A
/// `backtrace:` line anywhere else is the program's own output.
fn backtrace_start(stderr: &str, exit: i32) -> Option<usize> {
    if exit != PANIC_EXIT_CODE {
        return None;
    }
    let at = stderr.rfind(BACKTRACE_LINE)?;
    stderr[..at]
        .lines()
        .last()
        .is_some_and(owes_backtrace)
        .then_some(at)
}

/// `stderr`, written by a program that exited with `exit`, up to the end
/// of a panic's text: the backtrace the debug runtime prints after it
/// (§11.4), whose frames depend on the backend and the target, is left out.
fn without_backtrace(stderr: &str, exit: i32) -> &str {
    match backtrace_start(stderr, exit) {
        // The panic's text keeps its newline.
        Some(at) => &stderr[..=at],
        None => stderr,
    }
}

/// The starts of the panic messages after which no runtime prints a
/// backtrace: a stack overflow's handler prints none (§13.10), and
/// symbolizing one needs the heap that has run out (§11.4).
const WITHOUT_BACKTRACE: [&str; 2] = ["stack overflow", "out of memory allocating "];

/// What is wrong with the backtrace in `stderr`, written by a program built
/// with the debug runtime that exited with `exit`: that runtime prints one
/// after a panic's text (§11.4), so a panic that owes one and prints none,
/// or a `backtrace:` line with no frame after it, is a problem.
fn backtrace_problem(stderr: &str, exit: i32) -> Option<&'static str> {
    match backtrace_start(stderr, exit) {
        Some(at) if !stderr[at + BACKTRACE_LINE.len()..].lines().any(is_frame) => {
            Some("a backtrace with no frames")
        }
        Some(_) => None,
        None if exit == PANIC_EXIT_CODE && stderr.lines().last().is_some_and(owes_backtrace) => {
            Some("no backtrace after the panic")
        }
        None => None,
    }
}

/// Whether `line` is a panic's text, `panic: <message>` or `panic at
/// <location>: <message>`, whose message is not one that prints no
/// backtrace.
fn owes_backtrace(line: &str) -> bool {
    let Some((head, message)) = line.split_once(": ") else {
        return false;
    };
    (head == "panic" || head.starts_with("panic at "))
        && !WITHOUT_BACKTRACE
            .iter()
            .any(|start| message.starts_with(start))
}

/// Whether `line` is a frame of a backtrace: its number, a `:`, then the
/// frame, as `   0: mora_rt::backtraces::print`.
fn is_frame(line: &str) -> bool {
    line.trim_start()
        .split_once(':')
        .is_some_and(|(number, _)| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// How the AOT build's output `aot` differs from the JIT's `jit` in
/// `profile`, one problem for each of stdout, stderr and the exit code.
fn disagreement(profile: Profile, jit: &Output, aot: &Output) -> Vec<String> {
    let name = format!("{} {}", Backend::Aot.name(), profile_name(profile));
    let mut problems = Vec::new();
    for (stream, jit, aot) in [
        ("stdout", &jit.stdout, &aot.stdout),
        ("stderr", &jit.stderr, &aot.stderr),
    ] {
        if jit != aot {
            problems.push(format!(
                "{name}: {stream} differs from the JIT's (- JIT, + AOT):\n{}",
                diff(jit, aot)
            ));
        }
    }
    if jit.exit != aot.exit {
        problems.push(format!(
            "{name}: exit code {}, the JIT's {}",
            aot.exit, jit.exit
        ));
    }
    problems
}

/// What one case of the run suite found.
#[derive(Debug, Default)]
pub struct Outcome {
    /// What is wrong, empty when the case passes.
    pub problems: Vec<String>,
    /// Whether the case skipped every available backend.
    pub skipped: bool,
    /// The HIR of the program, for its `.hir` snapshot; `None` when it does
    /// not compile or does not lower.
    pub hir: Option<String>,
    /// The MIR of the program, for its `.mir` snapshot; `None` when it does
    /// not compile or does not lower.
    pub mir: Option<String>,
}

/// Checks one case of the run suite: the program must compile without
/// errors, and its HIR and MIR are returned for the snapshots beside it.
/// It runs on each backend the case allows. With no backends, the case
/// still checks the markers and snapshots.
pub fn check_case(compiler: &dyn Compiler, path: &str, text: &str) -> Outcome {
    let invalid = |problem| Outcome {
        problems: vec![problem],
        ..Outcome::default()
    };
    let expectations = match expectations(text) {
        Ok(expectations) => expectations,
        Err(problem) => return invalid(problem),
    };
    let backends = match selected_backends(compiler, text) {
        Ok(backends) => backends,
        Err(problem) => return invalid(problem),
    };
    let hir = match compiler.hir(path, text) {
        Ok(hir) => hir,
        Err(checked) => {
            return Outcome {
                problems: vec![format!(
                    "the program does not compile:\n{}",
                    rendered(&checked)
                )],
                ..Outcome::default()
            };
        }
    };
    // The same program compiled for the HIR compiles for the MIR, so a
    // failure here is a bug in the compiler, not in the case.
    let mir = match compiler.mir(path, text) {
        Ok(mir) => mir,
        Err(checked) => {
            return Outcome {
                problems: vec![format!(
                    "the program does not lower:\n{}",
                    rendered(&checked)
                )],
                ..Outcome::default()
            };
        }
    };
    Outcome {
        skipped: backends.is_empty() && !compiler.backends().is_empty(),
        problems: run_backends(compiler, path, text, &backends, &expectations),
        hir: Some(hir),
        mir: Some(mir),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_architectures() -> (String, String) {
        let mut arches = mora_target::builtin_names()
            .map(|name| mora_target::Target::builtin(name).unwrap().arch);
        let first = arches.next().unwrap();
        let other = arches.find(|arch| arch != &first).unwrap();
        (first, other)
    }

    #[test]
    fn a_skip_names_one_architecture_and_a_reason() {
        let (arch, other) = two_architectures();
        let text = format!("  // skip[{arch}]: first reason  \n");
        assert_eq!(skips(&text).unwrap(), [(arch.as_str(), "first reason")]);
        let both = format!("{text}// skip[{other}]: another reason");
        assert_eq!(
            skips(&both).unwrap(),
            [
                (arch.as_str(), "first reason"),
                (other.as_str(), "another reason")
            ]
        );
        for bad in [
            "// skip: x".to_owned(),
            "// skip[debug]: x".to_owned(),
            "// skip[no-such-arch]: x".to_owned(),
            format!("// skip[{arch}]:  "),
            format!("// skip[{arch}] no colon"),
            format!("{text}// skip[{arch}]: again"),
        ] {
            assert!(skips(&bad).is_err(), "{bad}");
        }
    }

    struct PerBackend {
        backends: &'static [Backend],
        jit: String,
        aot: String,
        runs: std::sync::Mutex<Vec<Backend>>,
    }

    impl Compiler for PerBackend {
        fn check(&self, _: &str, _: &str) -> crate::Checked {
            unreachable!()
        }

        fn backends(&self) -> &[Backend] {
            self.backends
        }

        fn arch(&self, backend: Backend) -> Option<String> {
            Some(match backend {
                Backend::Jit => self.jit.clone(),
                Backend::Aot => self.aot.clone(),
            })
        }

        fn run(
            &self,
            _: &str,
            _: &str,
            backend: Backend,
            _: Profile,
        ) -> Result<Output, crate::Checked> {
            self.runs.lock().unwrap().push(backend);
            Ok(Output {
                stdout: String::new(),
                stderr: String::new(),
                exit: 0,
            })
        }

        fn hir(&self, _: &str, _: &str) -> Result<String, crate::Checked> {
            Ok("hir".to_owned())
        }

        fn mir(&self, _: &str, _: &str) -> Result<String, crate::Checked> {
            Ok("mir".to_owned())
        }
    }

    #[test]
    fn a_skip_omits_only_the_matching_backend_in_both_profiles() {
        let (jit, aot) = two_architectures();
        let text = format!("// skip[{aot}]: not supported");
        let mut compiler = PerBackend {
            backends: &[Backend::Aot],
            jit,
            aot,
            runs: std::sync::Mutex::new(Vec::new()),
        };
        let skipped = check_case(&compiler, "a.mr", &text);
        assert!(skipped.skipped);
        assert!(skipped.problems.is_empty());
        assert_eq!(skipped.hir.as_deref(), Some("hir"));
        assert_eq!(skipped.mir.as_deref(), Some("mir"));
        assert!(compiler.runs.lock().unwrap().is_empty());
        compiler.backends = &[Backend::Jit, Backend::Aot];
        let partial = check_case(&compiler, "a.mr", &text);
        assert!(!partial.skipped);
        assert!(partial.problems.is_empty());
        assert_eq!(*compiler.runs.lock().unwrap(), [Backend::Jit, Backend::Jit]);
        assert!(!check(&compiler, "a.mr", "// skip: x").is_empty());
        assert_eq!(compiler.runs.lock().unwrap().len(), 2);
    }

    #[test]
    fn expect_lines_build_stdout_in_order() {
        let text = "// expect: Hello\n// expect:\n//expect: not a marker\nf(); // exit: is not first\n    // expect:  two spaces\n// exit: 3\n";
        assert_eq!(
            expected(text, Profile::dev()),
            Ok(Expected {
                stdout: "Hello\n\n two spaces\n".to_owned(),
                stderr: String::new(),
                exit: 3,
            })
        );
    }

    #[test]
    fn a_frame_line_starts_with_its_number() {
        for line in ["   0: mora_rt::backtraces::print", "12: f", "3:"] {
            assert!(is_frame(line), "{line:?}");
        }
        for line in [
            "",
            "   : f",
            "             at src/pal.rs:384:9",
            "0x1f: f",
            "1 2: f",
        ] {
            assert!(!is_frame(line), "{line:?}");
        }
    }

    #[test]
    fn only_a_panic_that_prints_a_backtrace_owes_one() {
        for line in [
            "panic: boom",
            "panic at src/Program.mr:4:29: division by zero",
        ] {
            assert!(owes_backtrace(line), "{line:?}");
        }
        for line in [
            "panic: stack overflow",
            "panic at src/Program.mr:1:1: out of memory allocating 8 bytes",
            "panicked: boom",
            "panic",
            "warn: boom",
        ] {
            assert!(!owes_backtrace(line), "{line:?}");
        }
        // Only the panic's exit code makes the text a panic.
        assert_eq!(backtrace_problem("panic: boom\n", 1), None);
        assert_eq!(
            backtrace_problem("panic: boom\n", 101),
            Some("no backtrace after the panic")
        );
    }

    #[test]
    fn only_a_panic_with_the_panic_exit_code_is_followed_by_a_backtrace() {
        let written = "panic: boom\nbacktrace:\n   0: f\n";
        assert_eq!(without_backtrace(written, PANIC_EXIT_CODE), "panic: boom\n");
        // The same text from a program that did not panic is its own.
        assert_eq!(without_backtrace(written, 0), written);
        assert_eq!(backtrace_problem("panic: boom\nbacktrace:\n", 0), None);
        assert_eq!(
            backtrace_problem("panic: boom\nbacktrace:\n", PANIC_EXIT_CODE),
            Some("a backtrace with no frames")
        );
    }

    #[test]
    fn stderr_lines_build_expected_stderr() {
        assert_eq!(
            expected("// stderr: panic at a\n// stderr: b\n", Profile::release())
                .unwrap()
                .stderr,
            "panic at a\nb\n"
        );
    }

    #[test]
    fn exit_defaults_to_zero_and_must_be_a_number() {
        assert_eq!(expected("f();", Profile::dev()).map(|e| e.exit), Ok(0));
        assert_eq!(
            expected("// exit: one", Profile::dev()),
            Err("line 1: `one` is not an exit code".to_owned())
        );
        assert_eq!(
            expected("// exit: 1\n// exit: 2", Profile::dev()),
            Err("line 2: `// exit:` gives the debug profile a second exit code".to_owned())
        );
    }

    #[test]
    fn a_marked_line_holds_only_for_its_profile() {
        let text = "// expect: both\n// expect[debug]: debug\n// expect[release]: release\n\
                    // stderr[debug]: panic\n// exit[debug]: 101\n// expect: last\n";
        assert_eq!(
            expected(text, Profile::dev()),
            Ok(Expected {
                stdout: "both\ndebug\nlast\n".to_owned(),
                stderr: "panic\n".to_owned(),
                exit: 101,
            })
        );
        assert_eq!(
            expected(text, Profile::release()),
            Ok(Expected {
                stdout: "both\nrelease\nlast\n".to_owned(),
                stderr: String::new(),
                exit: 0,
            })
        );
        // Not markers: no colon after the name.
        let text = "// expect[debug] x\n// expected: y\n// expect[debug x\n";
        assert_eq!(expected(text, Profile::dev()).unwrap().stdout, "");
    }

    #[test]
    fn a_marked_line_names_the_profile_even_when_its_runtime_changes() {
        let release = Profile {
            runtime: RuntimeBuild::Debug,
            ..Profile::release()
        };
        let text = "// expect[debug]: dev\n// expect[release]: release\n";
        assert_eq!(expected(text, release).unwrap().stdout, "release\n");
    }

    #[test]
    fn a_marked_line_must_name_a_profile_and_one_exit_each() {
        assert_eq!(
            expected("// expect[fast]: x\n", Profile::release()),
            Err("line 1: `fast` is not a profile".to_owned())
        );
        let text = "// exit: 1\n// exit[release]: 2\n";
        assert_eq!(expected(text, Profile::dev()).map(|e| e.exit), Ok(1));
        assert_eq!(
            expected(text, Profile::release()),
            Err(
                "line 2: `// exit[release]:` gives the release profile a second exit code"
                    .to_owned()
            )
        );
        assert_eq!(
            expectations("// stderr[fast]: x\n"),
            Err("line 1: `fast` is not a profile".to_owned())
        );
    }
}
