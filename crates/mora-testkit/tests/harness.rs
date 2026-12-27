#![allow(clippy::unwrap_used)]
// Helpers below unwrap too, and `allow-unwrap-in-tests` covers only test functions.

//! Self-tests of the harnesses, with a fake compiler.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use mora_diag::{Code, Diagnostic, Files, Label};
use mora_span::{FileId, Span, TextRange, TextSize};
use mora_test_support::Scratch;
use mora_testkit::harness::{Options, Report, run_suite, ui_suite};
use mora_testkit::{Backend, Checked, Compiler, Output, Profile};

/// Compiles a toy language, one statement per line, with `//` comments:
/// `fail MRnnnn` reports an error on the word `fail`, `warn MRnnnn` a
/// warning, `print text` prints a line, `jit-print text` prints it under the
/// JIT only, `aot-print text` under the AOT build only and `release-print
/// text` in the release profile only, `exit n` sets the exit code and
/// `aot-exit n` sets it under the AOT build only, `backtrace` writes a
/// backtrace to stderr whose frame names the backend, `aot-backtrace` one
/// under the AOT build only and `bare-backtrace` its `backtrace:` line with
/// no frame, `hir text` adds a line to the HIR,
/// `mir text` one to the MIR, `unlowered MRnnnn` reports an error only when
/// the program is lowered to MIR, and `panic` crashes the compiler.
struct Fake {
    backends: &'static [Backend],
}

const BOTH: Fake = Fake {
    backends: &[Backend::Jit, Backend::Aot],
};

fn statements(text: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    let mut offset = 0;
    text.split_inclusive('\n').filter_map(move |line| {
        let start = offset;
        offset += line.len();
        let code = line.split("//").next().unwrap_or("");
        let indent = code.len() - code.trim_start().len();
        let (word, rest) = code.trim().split_once(' ').unwrap_or((code.trim(), ""));
        (!word.is_empty()).then_some((start + indent, word, rest.trim()))
    })
}

/// The span of `word`, written at the offset `at` of `file`.
fn word_span(file: FileId, at: usize, word: &str) -> Span {
    Span::new(
        file,
        TextRange::at(TextSize::new(at as u32), TextSize::of(word)),
    )
}

impl Compiler for Fake {
    fn check(&self, path: &str, text: &str) -> Checked {
        let mut files = Files::new();
        let file = files.add(path, text);
        let mut diagnostics = Vec::new();
        for (at, word, rest) in statements(text) {
            let span = word_span(file, at, word);
            let code = || rest.parse::<Code>().unwrap();
            match word {
                "fail" => diagnostics.push(Diagnostic::error(
                    code(),
                    "fake failure",
                    Label::new(span, "here"),
                )),
                "warn" => diagnostics.push(Diagnostic::warning(
                    code(),
                    "fake warning",
                    Label::unlabeled(span),
                )),
                "panic" => panic!("the fake compiler crashed"),
                _ => {}
            }
        }
        Checked {
            files: Box::new(files),
            sources: vec![file],
            diagnostics,
        }
    }

    fn arch(&self, backend: Backend) -> Option<String> {
        let mut arches = mora_target::builtin_names()
            .map(|name| mora_target::Target::builtin(name).unwrap().arch);
        let jit = arches.next().unwrap();
        match backend {
            Backend::Jit => Some(jit),
            Backend::Aot => arches.find(|arch| arch != &jit),
        }
    }

    fn backends(&self) -> &[Backend] {
        self.backends
    }

    fn run(
        &self,
        path: &str,
        text: &str,
        backend: Backend,
        profile: Profile,
    ) -> Result<Output, Checked> {
        let checked = self.check(path, text);
        if !checked.diagnostics.is_empty() {
            return Err(checked);
        }
        let mut output = Output {
            stdout: String::new(),
            stderr: String::new(),
            exit: 0,
        };
        for (_, word, rest) in statements(text) {
            match word {
                "print" => {
                    output.stdout.push_str(rest);
                    output.stdout.push('\n');
                }
                "release-print" if profile == Profile::release() => {
                    output.stdout.push_str(rest);
                    output.stdout.push('\n');
                }
                "jit-print" if backend == Backend::Jit => {
                    output.stdout.push_str(rest);
                    output.stdout.push('\n');
                }
                "aot-print" if backend == Backend::Aot => {
                    output.stdout.push_str(rest);
                    output.stdout.push('\n');
                }
                "eprint" => {
                    output.stderr.push_str(rest);
                    output.stderr.push('\n');
                }
                "exit" => output.exit = rest.parse().unwrap(),
                "aot-exit" if backend == Backend::Aot => output.exit = rest.parse().unwrap(),
                "aot-backtrace" if backend == Backend::Aot => {
                    output
                        .stderr
                        .push_str("backtrace:\n   0: mora_rt::backtraces::print\n");
                }
                "backtrace" => {
                    // Writing to a `String` cannot fail.
                    let _ = write!(output.stderr, "backtrace:\n   0: {}\n", backend.name());
                }
                "bare-backtrace" => output.stderr.push_str("backtrace:\n"),
                _ => {}
            }
        }
        Ok(output)
    }

    fn hir(&self, path: &str, text: &str) -> Result<String, Checked> {
        let checked = self.check(path, text);
        if checked.diagnostics.iter().any(Diagnostic::is_error) {
            return Err(checked);
        }
        Ok(statements(text)
            .filter(|&(_, word, _)| word == "hir")
            .map(|(_, _, rest)| format!("{rest}\n"))
            .collect())
    }

    fn mir(&self, path: &str, text: &str) -> Result<String, Checked> {
        let mut checked = self.check(path, text);
        for (at, word, rest) in statements(text) {
            if word == "unlowered" {
                let span = word_span(checked.sources[0], at, word);
                checked.diagnostics.push(Diagnostic::error(
                    rest.parse::<Code>().unwrap(),
                    "fake lowering failure",
                    Label::new(span, "here"),
                ));
            }
        }
        if checked.diagnostics.iter().any(Diagnostic::is_error) {
            return Err(checked);
        }
        Ok(statements(text)
            .filter(|&(_, word, _)| word == "mir")
            .map(|(_, _, rest)| format!("{rest}\n"))
            .collect())
    }
}

/// A new folder of the test `name` with `files` written below
/// `tests/<suite>`, removed on drop.
fn suite_dir(name: &str, suite: &str, files: &[(&str, &str)]) -> Scratch {
    let root = Scratch::new(Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness"), name);
    let dir = root.join("tests").join(suite);
    fs::create_dir_all(&dir).unwrap();
    for (path, text) in files {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    root
}

fn ui(root: &Path, options: &Options) -> Report {
    ui_suite(&BOTH, root, "tests/ui", options).unwrap()
}

fn run(compiler: &Fake, root: &Path) -> Report {
    run_with(compiler, root, &Options::default())
}

fn run_with(compiler: &Fake, root: &Path, options: &Options) -> Report {
    run_suite(compiler, root, "tests/run", options).unwrap()
}

fn bless() -> Options {
    Options {
        bless: true,
        ..Options::default()
    }
}

/// The problems of the one failed case.
fn failure(report: &Report) -> &str {
    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
    &report.failures[0].1
}

const MOVED: &str = "\
print a
fail MR0300 //~ ERROR MR0300
warn MR2002 //~ WARNING MR2002
";

#[test]
fn ui_case_passes_once_blessed() {
    let root = suite_dir("ui-blessed", "ui", &[("moves/moved.mr", MOVED)]);
    let first = ui(&root, &Options::default());
    assert!(failure(&first).contains("no snapshot; run with --bless"));

    let blessed = ui(&root, &bless());
    assert_eq!((blessed.passed, blessed.failures.len()), (1, 0));
    let snapshot = fs::read_to_string(root.join("tests/ui/moves/moved.stderr")).unwrap();
    assert_eq!(
        snapshot,
        "\
error[MR0300]: fake failure
 --> tests/ui/moves/moved.mr:2:1
  |
2 | fail MR0300 //~ ERROR MR0300
  | ^^^^ here

warning[MR2002]: fake warning
 --> tests/ui/moves/moved.mr:3:1
  |
3 | warn MR2002 //~ WARNING MR2002
  | ^^^^
"
    );

    let after = ui(&root, &Options::default());
    assert_eq!((after.passed, after.failures.len()), (1, 0));
}

#[test]
fn ui_reports_a_diagnostic_without_an_annotation() {
    let text = "print a\nfail MR0300\n";
    let root = suite_dir("ui-unannotated", "ui", &[("a.mr", text)]);
    let report = ui(&root, &bless());
    assert_eq!(
        failure(&report),
        "line 2: unexpected error MR0300: fake failure"
    );
}

#[test]
fn ui_reports_an_annotation_nothing_matched() {
    let text = "print a //~ ERROR MR0300\nfail MR0301 //~ ERROR MR0300\n";
    let root = suite_dir("ui-unreported", "ui", &[("a.mr", text)]);
    let report = ui(&root, &bless());
    assert_eq!(
        failure(&report),
        "\
line 2: unexpected error MR0301: fake failure
line 1: expected error MR0300, not reported
line 2: expected error MR0300, not reported"
    );
}

#[test]
fn ui_reports_a_changed_snapshot_with_a_diff() {
    let root = suite_dir("ui-changed", "ui", &[("a.mr", MOVED)]);
    ui(&root, &bless());
    let snapshot = root.join("tests/ui/a.stderr");
    let old = fs::read_to_string(&snapshot).unwrap();
    fs::write(&snapshot, old.replace("^^^^ here", "^^^^ there")).unwrap();

    let report = ui(&root, &Options::default());
    let problems = failure(&report);
    assert!(problems.starts_with("the output differs from the snapshot"));
    assert!(problems.contains("\n-   | ^^^^ there\n"), "{problems}");
    assert!(problems.contains("\n+   | ^^^^ here\n"), "{problems}");
}

#[test]
fn ui_snapshots_ignore_a_missing_final_newline() {
    let root = suite_dir("ui-newline", "ui", &[("a.mr", MOVED)]);
    ui(&root, &bless());
    let snapshot = root.join("tests/ui/a.stderr");
    let old = fs::read_to_string(&snapshot).unwrap();
    fs::write(&snapshot, old.trim_end()).unwrap();
    assert_eq!(ui(&root, &Options::default()).failures, []);
}

#[test]
fn bless_removes_the_snapshot_of_a_case_that_became_clean() {
    let root = suite_dir(
        "ui-clean",
        "ui",
        &[("a.mr", "print a\n"), ("a.stderr", "old\n")],
    );
    let report = ui(&root, &bless());
    assert_eq!((report.passed, report.failures.len()), (1, 0));
    assert!(!root.join("tests/ui/a.stderr").exists());
}

#[test]
fn a_panic_fails_only_its_case() {
    let root = suite_dir(
        "ui-panic",
        "ui",
        &[
            ("a.mr", "print a\n"),
            ("b.mr", "panic\n"),
            ("c.mr", "print c\n"),
        ],
    );
    let report = ui(&root, &Options::default());
    assert_eq!(report.passed, 2);
    assert_eq!(report.failures[0].0, "tests/ui/b.mr");
    assert_eq!(failure(&report), "panicked: the fake compiler crashed");
}

#[test]
fn filters_select_cases_by_path() {
    let root = suite_dir(
        "ui-filter",
        "ui",
        &[("moves/a.mr", "panic\n"), ("views/b.mr", "print b\n")],
    );
    let options = Options::parse(["views".to_owned()]);
    let report = ui(&root, &options);
    assert_eq!((report.passed, report.failures.len()), (1, 0));
}

#[test]
fn a_missing_suite_directory_is_an_error() {
    let root = suite_dir("ui-missing", "run", &[]);
    assert!(ui_suite(&BOTH, &root, "tests/ui", &Options::default()).is_err());
}

#[test]
fn require_cases_fails_a_suite_that_ran_nothing() {
    let root = suite_dir("run-empty", "run", &[]);
    let mut report = run(&BOTH, &root);
    report.require_cases("tests/run");
    assert_eq!(
        report.failures,
        [("tests/run".to_owned(), "no case ran".to_owned())]
    );
    let root = suite_dir("run-one", "run", &[("a.mr", "// exit: 3\nexit 3\n")]);
    let mut report = run(&BOTH, &root);
    report.require_cases("tests/run");
    assert_eq!((report.passed, report.failures.len()), (1, 0));
    let root = suite_dir("run-one-failed", "run", &[("a.mr", "// exit: 3\nexit 4\n")]);
    let mut report = run(&BOTH, &root);
    report.require_cases("tests/run");
    assert_eq!(report.failures.len(), 1);
    assert!(report.failures[0].0.ends_with("a.mr"));
}

#[test]
fn an_empty_suite_passes() {
    let root = suite_dir("ui-empty", "ui", &[]);
    let report = ui(&root, &Options::default());
    assert_eq!((report.passed, report.failures.len()), (0, 0));
}

#[test]
fn disk_suites_report_invalid_utf8_on_the_fixture_path() {
    let root = suite_dir("disk-invalid-utf8", "ui", &[]);
    let cases = [
        (
            "multi.mr",
            b"//@ file src/Program.mr\nreturn 0;\n//@ file src/Other.mr\nlet ".as_slice(),
        ),
        ("plain.mr", b"// \xc3\xa9\nlet ".as_slice()),
    ];
    for suite in ["tests/ui", "tests/run"] {
        let dir = root.join(suite).join("nested");
        fs::create_dir_all(&dir).unwrap();
        for (name, prefix) in cases {
            let bytes = [prefix, b"\xff\xfe"].concat();
            fs::write(dir.join(name), bytes).unwrap();
        }
    }

    for (suite, report) in [
        ("tests/ui", ui(&root, &Options::default())),
        ("tests/run", run(&BOTH, &root)),
    ] {
        assert_eq!(report.passed, 0);
        assert_eq!(report.failures.len(), cases.len());
        for ((name, prefix), (path, problem)) in cases.into_iter().zip(report.failures) {
            assert_eq!(path, format!("{suite}/nested/{name}"));
            assert!(problem.starts_with("error[MR0001]:"), "{problem}");
            assert!(
                problem.contains(&format!("offset {}", prefix.len())),
                "{problem}"
            );
            assert!(problem.contains(&format!("--> {path}")), "{problem}");
        }
    }
}

#[test]
fn disk_suites_still_compile_a_valid_case_with_multiple_files() {
    let source = include_str!("../../../tests/run/constants_across_files.mr");
    let root = suite_dir("disk-multifile", "ui", &[("case.mr", source)]);
    let run_dir = root.join("tests/run");
    fs::create_dir(&run_dir).unwrap();
    fs::write(run_dir.join("case.mr"), source).unwrap();
    let compiler = mora_testkit::compiler();
    for report in [
        ui_suite(compiler, &root, "tests/ui", &Options::default()).unwrap(),
        run_suite(compiler, &root, "tests/run", &bless()).unwrap(),
    ] {
        assert_eq!(report.passed, 1, "{:?}", report.failures);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
    }
}

/// What `work` returns, with the wait bounded: a harness that opens a FIFO
/// or follows a link loop would hang, and the test fails instead.
#[cfg(unix)]
fn bounded<T: Send + 'static>(name: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    use std::sync::mpsc;
    use std::time::Duration;

    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(work());
    });
    receiver
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("{name} hangs"))
}

#[cfg(unix)]
#[test]
fn disk_case_io_errors_stay_distinct_from_source_diagnostics() {
    let root = suite_dir("disk-unreadable", "ui", &[]);
    for suite in ["tests/ui", "tests/run"] {
        let dir = root.join(suite);
        fs::create_dir_all(&dir).unwrap();
        // A FIFO is no regular file, so reading it fails before it is
        // opened; a link would be reported while the cases are collected.
        let made = std::process::Command::new("mkfifo")
            .arg(dir.join("unreadable.mr"))
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo failed: {made}");
    }
    let root = root.to_path_buf();
    let reports = bounded("a FIFO case", move || {
        [
            ("tests/ui/unreadable.mr", ui(&root, &Options::default())),
            ("tests/run/unreadable.mr", run(&BOTH, &root)),
        ]
    });
    for (path, report) in reports {
        let problem = failure(&report);
        assert_eq!(report.failures[0].0, path);
        assert_eq!(problem, "cannot read the case: it is not a regular file");
    }
}

/// An outside folder next to `root`, holding a case and its snapshot, and
/// the text of both, to see that a harness left them alone.
#[cfg(unix)]
fn outside_folder(name: &str) -> (Scratch, [(std::path::PathBuf, &'static str); 2]) {
    let outside = Scratch::new(Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness"), name);
    let files = [
        (outside.join("case.mr"), "print a\n"),
        (outside.join("case.stderr"), "stale\n"),
    ];
    for (file, text) in &files {
        fs::write(file, text).unwrap();
    }
    (outside, files)
}

#[cfg(unix)]
#[test]
fn a_link_on_the_way_to_a_suite_is_refused_and_blessing_changes_nothing_outside() {
    use std::os::unix::fs::symlink;

    // The link stands for the suite folder, and for the folder above it.
    for (name, link, suite) in [
        ("link-ui", "tests/ui", "tests/ui"),
        ("link-tests", "tests", "tests/ui"),
    ] {
        let root = suite_dir(&format!("{name}-root"), "ui", &[]);
        let (outside, files) = outside_folder(&format!("{name}-outside"));
        let target = if link == "tests" {
            let up = outside.join("up");
            fs::create_dir_all(up.join("ui")).unwrap();
            fs::write(up.join("ui/case.mr"), "print a\n").unwrap();
            // Stale, so a harness that followed the link and blessed would
            // remove it.
            fs::write(up.join("ui/case.stderr"), "stale\n").unwrap();
            up
        } else {
            outside.to_path_buf()
        };
        fs::remove_dir_all(root.join(link)).unwrap();
        symlink(&target, root.join(link)).unwrap();

        for options in [Options::default(), bless()] {
            let root = root.to_path_buf();
            let result = bounded(name, move || ui_suite(&BOTH, &root, suite, &options));
            let error = result.unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("{link}: it is a link; the harness follows no links"),
                "{name}"
            );
        }
        for (file, text) in files {
            assert_eq!(fs::read_to_string(file).unwrap(), text, "{name}");
        }
        if link == "tests" {
            let snapshot = target.join("ui/case.stderr");
            assert_eq!(fs::read_to_string(snapshot).unwrap(), "stale\n", "{name}");
        }
    }
}

#[cfg(windows)]
#[test]
fn a_junction_under_a_suite_is_reported_and_its_target_not_run() {
    let root = suite_dir("junction-root", "ui", &[("own.mr", "print a\n")]);
    let outside = Scratch::new(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("harness"),
        "junction-outside",
    );
    fs::write(outside.join("escaped.mr"), "fail MR0300 //~ ERROR MR0300\n").unwrap();
    // Native separators throughout, since `cmd` hands the path to `mklink`
    // as written.
    let junction = root.join("tests").join("ui").join("folder");
    let made = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&junction)
        .arg(&*outside)
        .status()
        .unwrap();
    assert!(made.success(), "mklink /J failed: {made}");

    let report = ui(&root, &Options::default());

    // Only `own.mr` ran: the case behind the junction was not entered.
    assert_eq!(report.passed, 1, "{:?}", report.failures);
    assert_eq!(
        report.failures,
        [(
            "tests/ui/folder".to_owned(),
            "it is a link; the harness follows no links".to_owned()
        )]
    );
}

#[test]
fn a_skip_needs_an_architecture_even_without_a_backend() {
    let root = suite_dir("skip-no-backend", "run", &[("bad.mr", "// skip: x\n")]);
    let report = run(&Fake { backends: &[] }, &root);
    assert_eq!(
        failure(&report),
        "line 1: `// skip` needs an architecture in brackets"
    );
}

#[test]
fn a_spec_example_with_a_skip_never_runs() {
    assert_eq!(
        mora_testkit::run::check(&BOTH, "a.mr", "// skip: x\npanic\n"),
        ["line 1: `// skip` applies to run cases only"]
    );
}

#[test]
fn a_skip_omits_only_the_matching_backend_in_both_profiles() {
    let arch = BOTH.arch(Backend::Aot).unwrap();
    let text = format!("// skip[{arch}]: unsupported\nhir tree\nmir body\nexit 2\n");
    let aot = Fake {
        backends: &[Backend::Aot],
    };
    let skipped = mora_testkit::run::check_case(&aot, "a.mr", &text);
    assert!(skipped.skipped);
    assert!(skipped.problems.is_empty());
    assert_eq!(skipped.hir.as_deref(), Some("tree\n"));
    assert_eq!(skipped.mir.as_deref(), Some("body\n"));

    let partial = mora_testkit::run::check_case(&BOTH, "a.mr", &text);
    assert!(!partial.skipped);
    assert_eq!(
        partial.problems,
        [
            "jit dev: exit code 2, expected 0",
            "jit release: exit code 2, expected 0",
        ]
    );
}

#[test]
fn a_skip_counts_separately_and_still_checks_snapshots() {
    let jit = BOTH.arch(Backend::Jit).unwrap();
    let aot = BOTH.arch(Backend::Aot).unwrap();
    let skipped = format!("// skip[{jit}]: unsupported\n// skip[{aot}]: unsupported\nexit 2\n");
    let root = suite_dir(
        "run-skip",
        "run",
        &[("skip.mr", &skipped), ("pass.mr", "exit 0\n")],
    );
    let report = run(&BOTH, &root);
    assert_eq!((report.passed, report.skipped), (1, 1));
    assert_eq!(
        report.summary("run"),
        "run result: ok. 1 passed; 0 failed; 1 skipped"
    );

    let one = suite_dir("run-all-skipped", "run", &[("skip.mr", &skipped)]);
    let mut report = run(&BOTH, &one);
    assert_eq!((report.passed, report.skipped), (0, 1));
    report.require_cases("tests/run");
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].1, "no case ran");

    let bad = suite_dir(
        "skip-snapshot",
        "run",
        &[
            ("skip.mr", &skipped),
            ("skip.hir", "wrong hir"),
            ("skip.mir", "wrong mir"),
        ],
    );
    let report = run(&BOTH, &bad);
    assert_eq!(
        (report.passed, report.skipped, report.failures.len()),
        (0, 0, 1)
    );
    assert!(failure(&report).contains("hir"));
    assert!(failure(&report).contains("mir"));
}

#[test]
fn run_case_passes_on_every_backend() {
    let text = "// expect: one\n// expect: two\n// exit: 3\nprint one\nprint two\nexit 3\n";
    let root = suite_dir("run-pass", "run", &[("a.mr", text)]);
    let report = run(&BOTH, &root);
    assert_eq!((report.passed, report.failures.len()), (1, 0));
}

#[test]
fn run_reports_a_stdout_mismatch_with_a_diff() {
    let text = "// expect: one\n// expect: two\nprint one\nprint 2\n";
    let root = suite_dir("run-stdout", "run", &[("a.mr", text)]);
    let report = run(&BOTH, &root);
    assert_eq!(
        failure(&report),
        "\
jit dev: stdout differs (- expected, + actual):
  one
- two
+ 2

jit release: stdout differs (- expected, + actual):
  one
- two
+ 2

aot dev: stdout differs (- expected, + actual):
  one
- two
+ 2

aot release: stdout differs (- expected, + actual):
  one
- two
+ 2
"
    );
}

#[test]
fn run_reports_a_stderr_mismatch_with_a_diff() {
    let text = "// stderr: one\n// stderr: two\neprint one\neprint 2\n";
    let root = suite_dir("run-stderr", "run", &[("a.mr", text)]);
    let report = run(&BOTH, &root);
    assert_eq!(
        failure(&report),
        "\
jit dev: stderr differs (- expected, + actual):
  one
- two
+ 2

jit release: stderr differs (- expected, + actual):
  one
- two
+ 2

aot dev: stderr differs (- expected, + actual):
  one
- two
+ 2

aot release: stderr differs (- expected, + actual):
  one
- two
+ 2
"
    );
}

#[test]
fn run_case_with_matching_stderr_passes() {
    let text = "// stderr: warn\n// exit: 101\neprint warn\nexit 101\n";
    let root = suite_dir("run-stderr-ok", "run", &[("a.mr", text)]);
    let report = run(&BOTH, &root);
    assert_eq!((report.passed, report.failures.len()), (1, 0));
}

#[test]
fn run_reports_unexpected_stderr() {
    let root = suite_dir("run-stderr-extra", "run", &[("a.mr", "eprint oops\n")]);
    let report = run(&BOTH, &root);
    assert!(
        failure(&report).contains("stderr differs"),
        "{:?}",
        report.failures
    );
}

#[test]
fn run_reports_an_exit_code_mismatch() {
    let text = "// expect: done\n// exit: 1\nprint done\nexit 2\n";
    let root = suite_dir("run-exit", "run", &[("a.mr", text)]);
    let report = run(&BOTH, &root);
    assert_eq!(
        failure(&report),
        "jit dev: exit code 2, expected 1\njit release: exit code 2, expected 1\n\
         aot dev: exit code 2, expected 1\naot release: exit code 2, expected 1"
    );
}

#[test]
fn run_names_the_backend_that_disagrees() {
    let text = "// expect: a\n// expect: b\nprint a\njit-print b\n";
    let root = suite_dir("run-differential", "run", &[("a.mr", text)]);
    let report = run(&BOTH, &root);
    let problems = failure(&report);
    assert!(
        problems.starts_with("aot dev: stdout differs"),
        "{problems}"
    );
    assert!(
        problems.contains("aot release: stdout differs"),
        "{problems}"
    );
    assert!(!problems.contains("jit "), "{problems}");
}

#[test]
fn run_compares_the_aot_build_with_the_jit() {
    // Both builds print what is not expected, each its own way: the AOT
    // build's line also names how it differs from the JIT's.
    let text = "// expect: a\nprint a\njit-print b\naot-print c\n";
    let root = suite_dir("run-aot-vs-jit", "run", &[("a.mr", text)]);
    let problems = failure(&run(&BOTH, &root)).to_owned();
    assert!(
        problems
            .contains("aot dev: stdout differs from the JIT's (- JIT, + AOT):\n  a\n- b\n+ c\n"),
        "{problems}"
    );
    assert!(
        problems.contains("aot release: stdout differs from the JIT's"),
        "{problems}"
    );
    // Wrong the same way in both: nothing between them to report.
    let text = "// expect: a\nprint b\n";
    let root = suite_dir("run-aot-like-jit", "run", &[("a.mr", text)]);
    let problems = failure(&run(&BOTH, &root)).to_owned();
    assert!(!problems.contains("the JIT's"), "{problems}");
}

#[test]
fn a_backtrace_after_the_panic_is_left_out() {
    // The debug runtime prints a backtrace after a panic's text (§11.4),
    // whose frames depend on the backend and the target.
    let text =
        "// stderr: panic at a: boom\n// exit: 101\neprint panic at a: boom\nbacktrace\nexit 101\n";
    let root = suite_dir("run-backtrace", "run", &[("a.mr", text)]);
    let report = run(&BOTH, &root);
    assert_eq!(
        (report.passed, report.failures.len()),
        (1, 0),
        "{:?}",
        report.failures
    );
}

#[test]
fn a_panic_in_a_debug_build_must_print_a_backtrace_with_frames() {
    // A debug build runs with the debug runtime, through the JIT as through
    // the AOT build, and that runtime prints a backtrace after a panic's
    // text (§11.4); left out of the comparison, it is still checked to be
    // there. The release builds owe none.
    let text = "// stderr: panic at a: boom\n// exit: 101\neprint panic at a: boom\nexit 101\n";
    let root = suite_dir("run-no-backtrace", "run", &[("a.mr", text)]);
    let problems = failure(&run(&BOTH, &root)).to_owned();
    for backend in ["jit", "aot"] {
        assert!(
            problems.contains(&format!("{backend} dev: no backtrace after the panic")),
            "{problems}"
        );
    }
    assert!(!problems.contains("release"), "{problems}");

    let text = "// stderr: panic at a: boom\n// exit: 101\neprint panic at a: boom\naot-backtrace\nexit 101\n";
    let root = suite_dir("run-jit-no-backtrace", "run", &[("a.mr", text)]);
    let problems = failure(&run(&BOTH, &root)).to_owned();
    assert!(
        problems.contains("jit dev: no backtrace after the panic"),
        "{problems}"
    );
    assert!(!problems.contains("aot"), "{problems}");

    let text =
        "// stderr: panic: boom\n// exit: 101\neprint panic: boom\nbare-backtrace\nexit 101\n";
    let root = suite_dir("run-bare-backtrace", "run", &[("a.mr", text)]);
    let problems = failure(&run(&BOTH, &root)).to_owned();
    for backend in ["jit", "aot"] {
        assert!(
            problems.contains(&format!("{backend} dev: a backtrace with no frames")),
            "{problems}"
        );
    }
}

#[test]
fn a_backtrace_line_the_program_prints_is_its_own_output() {
    // Only after a panic's text that owes one, with the panic's exit code,
    // does the runtime print a backtrace (§11.4): a `backtrace:` line
    // anywhere else is the program's own, compared in full.
    let own = "// stderr: note\n// stderr: backtrace:\n// stderr: more\n\
               eprint note\neprint backtrace:\neprint more\n";
    for (name, exit) in [("run-own-backtrace", 0), ("run-own-backtrace-101", 101)] {
        let text = format!("// exit: {exit}\n{own}exit {exit}\n");
        let root = suite_dir(name, "run", &[("a.mr", &text)]);
        let report = run(&BOTH, &root);
        assert_eq!(
            (report.passed, report.failures.len()),
            (1, 0),
            "exit {exit}: {:?}",
            report.failures
        );
    }
    // Printed before a panic, it is kept, and the runtime's backtrace after
    // the panic's text is still left out.
    let text = format!(
        "// exit: 101\n{own}// stderr: panic: boom\neprint panic: boom\nbacktrace\nexit 101\n"
    );
    let root = suite_dir("run-own-backtrace-then-panic", "run", &[("a.mr", &text)]);
    let report = run(&BOTH, &root);
    assert_eq!(
        (report.passed, report.failures.len()),
        (1, 0),
        "{:?}",
        report.failures
    );
}

#[test]
fn a_panic_that_prints_no_backtrace_in_any_build_needs_none() {
    // A stack overflow and running out of memory print no backtrace in any
    // runtime (§11.4, §13.10); other output on stderr with exit 101 is not
    // a panic.
    for (name, line) in [
        ("run-overflow", "panic: stack overflow"),
        ("run-oom", "panic: out of memory allocating 64 bytes"),
        ("run-not-a-panic", "warn"),
    ] {
        let text = format!("// stderr: {line}\n// exit: 101\neprint {line}\nexit 101\n");
        let root = suite_dir(name, "run", &[("a.mr", &text)]);
        let report = run(&BOTH, &root);
        assert_eq!(
            (report.passed, report.failures.len()),
            (1, 0),
            "{line}: {:?}",
            report.failures
        );
    }
}

#[test]
fn run_compares_the_exit_code_of_the_aot_build_with_the_jit() {
    let text = "exit 1\naot-exit 2\n";
    let root = suite_dir("run-aot-exit", "run", &[("a.mr", text)]);
    let problems = failure(&run(&BOTH, &root)).to_owned();
    assert!(
        problems.contains("aot dev: exit code 2, the JIT's 1"),
        "{problems}"
    );
}

#[test]
fn run_names_the_profile_that_disagrees() {
    let text = "// expect: a\nprint a\nrelease-print b\n";
    let root = suite_dir("run-profiles", "run", &[("a.mr", text)]);
    let problems = failure(&run(&BOTH, &root)).to_owned();
    assert!(
        problems.starts_with("jit release: stdout differs"),
        "{problems}"
    );
    assert!(
        problems.contains("aot release: stdout differs"),
        "{problems}"
    );
    assert!(!problems.contains("jit dev"), "{problems}");
    assert!(!problems.contains("aot dev"), "{problems}");
    // Marked for the release profile, the line holds there only.
    let text = "// expect: a\n// expect[release]: b\nprint a\nrelease-print b\n";
    let root = suite_dir("run-profiles-marked", "run", &[("a.mr", text)]);
    let report = run(&BOTH, &root);
    assert_eq!((report.passed, report.failures.len()), (1, 0));
}

#[test]
fn a_line_marked_dev_holds_in_the_dev_profile_and_debug_is_refused() {
    use mora_testkit::run::expected;

    let line = |name: &str| format!("// exit[{name}]: 101\n");
    assert_eq!(
        expected(&line("dev"), Profile::dev()).map(|e| e.exit),
        Ok(101)
    );
    assert_eq!(
        expected(&line("dev"), Profile::release()).map(|e| e.exit),
        Ok(0)
    );
    assert_eq!(
        expected(&line("debug"), Profile::dev()),
        Err("line 1: `debug` is not a profile; write `[dev]` or `[release]`".to_owned())
    );
}

#[test]
fn run_reports_a_line_marked_with_no_profile() {
    let root = suite_dir("run-bad-profile", "run", &[("a.mr", "// exit[fast]: 1\n")]);
    assert_eq!(
        failure(&run(&BOTH, &root)),
        "line 1: `fast` is not a profile; write `[dev]` or `[release]`"
    );
}

#[test]
fn run_reports_a_program_that_does_not_compile_once() {
    let root = suite_dir("run-build", "run", &[("a.mr", "fail MR0300\n")]);
    let report = run(&BOTH, &root);
    let problems = failure(&report);
    assert!(
        problems.starts_with("the program does not compile:\nerror[MR0300]: fake failure\n"),
        "{problems}"
    );
    assert!(!problems.contains("jit "), "{problems}");
}

#[test]
fn run_reports_a_program_that_compiles_but_does_not_lower() {
    let root = suite_dir(
        "run-lower",
        "run",
        &[(
            "a.mr",
            "hir one
unlowered MR0300
",
        )],
    );
    let none = Fake { backends: &[] };
    let report = run(&none, &root);
    let problems = failure(&report);
    assert!(
        problems.starts_with("the program does not lower:\nerror[MR0300]: fake lowering failure\n"),
        "{problems}"
    );
    // A program that reports an error has neither snapshot, so its HIR
    // is neither compared nor blessed.
    assert!(!problems.contains("snapshot"), "{problems}");
    let report = run_with(&none, &root, &bless());
    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
    assert!(!root.join("tests/run/a.hir").exists());
}

#[test]
fn run_without_a_backend_compiles_and_compares_the_hir() {
    let text = "// expect: a\nprint a\nhir one\n";
    let root = suite_dir("run-no-backend", "run", &[("a.mr", text)]);
    let none = Fake { backends: &[] };
    let problems = failure(&run(&none, &root)).to_owned();
    assert!(
        problems.contains("no snapshot; run with --bless"),
        "{problems}"
    );
    let report = run_with(&none, &root, &bless());
    assert_eq!((report.passed, report.failures.len()), (1, 0));
    let hir = root.join("tests/run/a.hir");
    assert_eq!(fs::read_to_string(&hir).unwrap(), "one\n");
    assert_eq!(run(&none, &root).failures.len(), 0);
    fs::write(&hir, "two\n").unwrap();
    let problems = failure(&run(&none, &root)).to_owned();
    assert!(problems.contains("- two\n+ one"), "{problems}");
}

#[test]
fn an_unreadable_snapshot_fails_its_case() {
    let root = suite_dir("ui-unreadable", "ui", &[("a.mr", "print a\n")]);
    fs::create_dir(root.join("tests/ui/a.stderr")).unwrap();
    let report = ui(&root, &Options::default());
    let problems = failure(&report);
    assert!(
        problems.starts_with("cannot read the snapshot: "),
        "{problems}"
    );
}

#[test]
fn finish_fails_only_when_a_case_failed() {
    let code = |report: &Report| format!("{:?}", report.finish("ui"));
    let passed = Report {
        skipped: 0,
        passed: 2,
        failures: Vec::new(),
    };
    assert_eq!(code(&passed), format!("{:?}", ExitCode::SUCCESS));
    assert_eq!(passed.summary("ui"), "ui result: ok. 2 passed; 0 failed");
    let failed = Report {
        skipped: 0,
        passed: 1,
        failures: vec![("tests/ui/a.mr".to_owned(), "broken".to_owned())],
    };
    assert_eq!(code(&failed), format!("{:?}", ExitCode::FAILURE));
    assert_eq!(
        failed.summary("run"),
        "run result: FAILED. 1 passed; 1 failed"
    );
}

#[test]
fn run_reports_a_bad_exit_line() {
    let root = suite_dir(
        "run-bad-exit",
        "run",
        &[("a.mr", "// exit: one\nprint a\n")],
    );
    let report = run(&Fake { backends: &[] }, &root);
    assert_eq!(failure(&report), "line 1: `one` is not an exit code");
}

#[test]
fn blessing_an_empty_hir_writes_no_snapshot() {
    let root = suite_dir("run-bless-empty", "run", &[("a.mr", "print a\n")]);
    let report = run_with(&Fake { backends: &[] }, &root, &bless());
    assert_eq!((report.passed, report.failures.len()), (1, 0));
    assert!(!root.join("tests/run/a.hir").exists());
}

#[test]
fn a_snapshot_that_cannot_be_written_fails_its_case() {
    let root = suite_dir("run-bless-dir", "run", &[("a.mr", "hir one\n")]);
    fs::create_dir(root.join("tests/run/a.hir")).unwrap();
    let report = run_with(&Fake { backends: &[] }, &root, &bless());
    assert!(
        failure(&report).starts_with("cannot "),
        "{:?}",
        report.failures
    );
}

#[test]
fn run_suite_reports_a_stale_mir_snapshot() {
    let text = "// expect: a\nprint a\nhir one\nmir body\n";
    let root = suite_dir("run-stale-mir", "run", &[("a.mr", text)]);
    let none = Fake { backends: &[] };
    fs::write(root.join("tests/run/a.hir"), "one\n").unwrap();
    let problems = failure(&run(&none, &root)).to_owned();
    assert!(
        problems.contains("no snapshot; run with --bless"),
        "{problems}"
    );
    fs::write(root.join("tests/run/a.mir"), "old\n").unwrap();
    let problems = failure(&run(&none, &root)).to_owned();
    assert!(problems.contains("- old\n+ body"), "{problems}");
    fs::write(root.join("tests/run/a.mir"), "body\n").unwrap();
    assert_eq!(run(&none, &root).failures.len(), 0);
}

#[test]
fn bless_writes_the_mir_snapshot() {
    let text = "// expect: a\nprint a\nhir one\nmir body\n";
    let root = suite_dir("run-bless-mir", "run", &[("a.mr", text)]);
    let none = Fake { backends: &[] };
    let report = run_with(&none, &root, &bless());
    assert_eq!((report.passed, report.failures.len()), (1, 0));
    assert_eq!(
        fs::read_to_string(root.join("tests/run/a.mir")).unwrap(),
        "body\n"
    );
    assert_eq!(run(&none, &root).failures.len(), 0);
}

#[test]
fn blessing_an_empty_mir_removes_the_snapshot() {
    let root = suite_dir("run-bless-empty-mir", "run", &[("a.mr", "print a\n")]);
    fs::write(root.join("tests/run/a.mir"), "old\n").unwrap();
    let report = run_with(&Fake { backends: &[] }, &root, &bless());
    assert_eq!((report.passed, report.failures.len()), (1, 0));
    assert!(!root.join("tests/run/a.mir").exists());
}
