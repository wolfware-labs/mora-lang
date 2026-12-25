//! Finding the cases of a suite, running them in parallel and reporting.
//!
//! The harness follows no links in the test tree. A link or a special file
//! (a FIFO, say) at the name of a case or a snapshot, and a link on the way
//! from the root to a suite, is refused when the harness looks at it, and a
//! link at a snapshot's name is never written through. A misplaced link
//! could send `--bless` outside the tree, and opening a FIFO could hang the
//! run. The test tree belongs to this repository and falls outside the
//! protections in §17.11. The harness does not guard against changes to the
//! tree while a suite runs, such as a folder swapped for a link after the
//! walk or a FIFO put at a case's name after its check.

use std::any::Any;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use mora_diag::{Files, render};
use mora_span::SourceText;
use mora_syntax::text_diagnostic;

use crate::compiler::Compiler;
use crate::{run, ui};

/// The arguments after `--` in `cargo test --test ui -- --bless`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Write the snapshots of UI cases instead of comparing them.
    pub bless: bool,
    /// Run only the cases whose path contains one of these; all when empty.
    pub filters: Vec<String>,
}

impl Options {
    /// Reads `--bless` and filters. Other flags are ignored, because
    /// `cargo test` passes the flags of the standard harness, such as
    /// `--nocapture`, to every test binary. The value after one of those
    /// flags that takes a value, as in `--test-threads 4`, is skipped too, so
    /// it does not become a filter.
    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if arg == "--bless" {
                options.bless = true;
            } else if TAKES_VALUE.contains(&arg.as_str()) {
                args.next();
            } else if !arg.starts_with('-') {
                options.filters.push(arg);
            }
        }
        options
    }

    fn selects(&self, path: &str) -> bool {
        self.filters.is_empty() || self.filters.iter().any(|f| path.contains(f.as_str()))
    }
}

/// The flags of the standard test harness that take their value as the next
/// argument.
const TAKES_VALUE: &[&str] = &[
    "--color",
    "--format",
    "--logfile",
    "--shuffle-seed",
    "--skip",
    "--test-threads",
    "-Z",
];

/// The outcome of a suite: how many cases passed and why the others failed.
#[derive(Debug, Default)]
pub struct Report {
    /// How many cases passed.
    pub passed: usize,
    /// How many cases skipped every backend and passed their snapshot checks.
    pub skipped: usize,
    /// The path of each failed case and what went wrong, in path order.
    pub failures: Vec<(String, String)>,
}

impl Report {
    /// Fails a suite that ran no case, even when the filter matched nothing.
    pub fn require_cases(&mut self, dir: &str) {
        if self.passed == 0 && self.failures.is_empty() {
            self.failures
                .push((dir.to_owned(), "no case ran".to_owned()));
        }
    }

    /// Prints the failures and a summary, and gives the exit code for them.
    pub fn finish(&self, suite: &str) -> ExitCode {
        for (path, problems) in &self.failures {
            println!("---- {path} ----\n{problems}");
        }
        println!("{}", self.summary(suite));
        if self.failures.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }

    /// The last line [`Report::finish`] prints, as the standard harness
    /// words it.
    pub fn summary(&self, suite: &str) -> String {
        let failed = self.failures.len();
        let result = if failed == 0 { "ok" } else { "FAILED" };
        let mut summary = format!(
            "{suite} result: {result}. {} passed; {failed} failed",
            self.passed
        );
        if self.skipped != 0 {
            // Writing to a `String` cannot fail.
            let _ = write!(summary, "; {} skipped", self.skipped);
        }
        summary
    }
}

/// Runs the UI cases in `root/dir`: every `.mr` file below it, with its
/// snapshot in the `.stderr` file beside it. With `--bless` the snapshots
/// are written (and removed for cases with no output) instead of compared;
/// the annotations are still checked.
pub fn ui_suite(
    compiler: &dyn Compiler,
    root: &Path,
    dir: &str,
    options: &Options,
) -> io::Result<Report> {
    suite(root, dir, options, |path, file, text| {
        let outcome = ui::check(compiler, path, text);
        let mut problems = outcome.problems;
        let snapshot_file = file.with_extension("stderr");
        problems.extend(snapshot(&snapshot_file, &outcome.rendered, options.bless));
        CaseResult {
            problems,
            skipped: false,
        }
    })
}

/// Compares `actual` with the snapshot in `file`, or with `bless` writes it
/// there; an empty `actual` means no snapshot file. Returns the problems.
///
/// A link or special file at `file` is refused when the snapshot is read
/// ([`check_regular`]), before any write or removal. The write
/// ([`write_snapshot`]) and the removal never go through a link at `file`.
/// The module doc says why.
fn snapshot(file: &Path, actual: &str, bless: bool) -> Vec<String> {
    let snapshot = match check_regular(file).and_then(|()| fs::read_to_string(file)) {
        Ok(snapshot) => Some(snapshot),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return vec![format!("cannot read the snapshot: {error}")],
    };
    if !bless {
        return ui::compare_snapshot(snapshot.as_deref(), actual)
            .into_iter()
            .collect();
    }
    let written = if actual.is_empty() {
        if snapshot.is_some() {
            fs::remove_file(file)
        } else {
            Ok(())
        }
    } else {
        write_snapshot(file, actual)
    };
    match written {
        Ok(()) => Vec::new(),
        Err(error) => vec![format!("cannot bless the snapshot: {error}")],
    }
}

/// Writes `actual` to a new sibling file, which `create_new` never opens
/// through a link, then renames it over `file`, so a link at a snapshot's
/// name is never written through. The sibling is removed when a step fails.
fn write_snapshot(file: &Path, actual: &str) -> io::Result<()> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let names = (0..100).map(|_| {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        file.with_file_name(format!("{name}.bless-{}-{n}", std::process::id()))
    });
    let (path, mut opened) = create_temp(names)?;
    let written = opened.write_all(actual.as_bytes());
    // Closed on both paths before the file is renamed or removed.
    drop(opened);
    let written = written.and_then(|()| fs::rename(&path, file));
    if written.is_err() {
        let _ = fs::remove_file(&path);
    }
    written
}

/// The first of `names` created as a new file, with the file. A name that
/// exists (one an earlier run left, its pid reused) is skipped; any other
/// error stops the search.
fn create_temp(names: impl IntoIterator<Item = PathBuf>) -> io::Result<(PathBuf, fs::File)> {
    for path in names {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(opened) => return Ok((path, opened)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free name for a temporary snapshot",
    ))
}

/// Runs the run cases in `root/dir`: every `.mr` file below it, with the
/// snapshots of its HIR and MIR in the `.hir` and `.mir` files beside it.
/// With `--bless` the snapshots are written (and removed when empty) instead
/// of compared.
pub fn run_suite(
    compiler: &dyn Compiler,
    root: &Path,
    dir: &str,
    options: &Options,
) -> io::Result<Report> {
    suite(root, dir, options, |path, file, text| {
        let outcome = run::check_case(compiler, path, text);
        let mut problems = outcome.problems;
        // A program that does not compile has no HIR or MIR to compare.
        if let Some(hir) = outcome.hir {
            let snapshot_file = file.with_extension("hir");
            problems.extend(snapshot(&snapshot_file, &hir, options.bless));
        }
        if let Some(mir) = outcome.mir {
            let snapshot_file = file.with_extension("mir");
            problems.extend(snapshot(&snapshot_file, &mir, options.bless));
        }
        CaseResult {
            problems,
            skipped: outcome.skipped,
        }
    })
}

/// The result of checking one UI or run case and its snapshots.
#[derive(Clone, Default)]
struct CaseResult {
    problems: Vec<String>,
    skipped: bool,
}

/// Finds the cases and runs `case` on each, on as many threads as there are
/// cores. A panic fails its case only. `dir` lies below `root`: a `..`, an
/// absolute path or a link on the way fails the whole run.
fn suite(
    root: &Path,
    dir: &str,
    options: &Options,
    case: impl Fn(&str, &Path, &str) -> CaseResult + Sync,
) -> io::Result<Report> {
    let mut cases = Vec::new();
    let mut links = Vec::new();
    refuse_links_on_the_way(root, dir)?;
    collect(&root.join(dir), &mut cases, &mut links)?;
    cases.sort();
    let cases: Vec<(String, PathBuf)> = cases
        .into_iter()
        .map(|file| (shown(root, &file), file))
        .filter(|(path, _)| options.selects(path))
        .collect();

    let next = AtomicUsize::new(0);
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(cases.len());
    let mut results = vec![None; cases.len()];
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((path, file)) = cases.get(index) else {
                            break;
                        };
                        let result = read_case(path, file)
                            .and_then(|text| catch_case(|| case(path, file, &text)))
                            .unwrap_or_else(|problem| CaseResult {
                                problems: vec![problem],
                                skipped: false,
                            });
                        done.push((index, result));
                    }
                    done
                })
            })
            .collect();
        for handle in handles {
            for (index, result) in handle.join().unwrap() {
                results[index] = Some(result);
            }
        }
    });

    let mut report = Report::default();
    for ((path, _), result) in cases.into_iter().zip(results) {
        let CaseResult { problems, skipped } = result.unwrap_or_default();
        if !problems.is_empty() {
            report.failures.push((path, problems.join("\n")));
        } else if skipped {
            report.skipped += 1;
        } else {
            report.passed += 1;
        }
    }
    // A link fails the suite under its own path, so a misplaced one is seen
    // and not silently left out of the run.
    for link in links {
        let path = shown(root, &link);
        if options.selects(&path) {
            report.failures.push((path, LINK_PROBLEM.to_owned()));
        }
    }
    report.failures.sort();
    Ok(report)
}

/// Reads the fixture as source before the harness interprets its directives.
fn read_case(path: &str, file: &Path) -> Result<SourceText, String> {
    check_regular(file).map_err(io_problem)?;
    let file = fs::File::open(file).map_err(io_problem)?;
    let len = file.metadata().map_err(io_problem)?.len();
    read_text(path, file, len)
}

/// Reads the case at `path` from `reader`, whose size its metadata gave as
/// `len`. A reader that holds more (a file that grew after its size was
/// read) is refused, not read in part, so the bytes read are never more
/// than the checked length.
fn read_text(path: &str, reader: impl Read, len: u64) -> Result<SourceText, String> {
    let text_problem = |error| {
        let mut files = Files::new();
        let file = files.add(path, "");
        render(&text_diagnostic(file, error), &files, false)
    };
    SourceText::check_len(len).map_err(text_problem)?;

    let mut bytes = Vec::new();
    let mut reader = reader.take(len);
    reader.read_to_end(&mut bytes).map_err(io_problem)?;
    reader.set_limit(1);
    if reader.read_to_end(&mut bytes).map_err(io_problem)? != 0 {
        return Err(format!(
            "cannot read the case: it holds more than the {len} bytes its size gave"
        ));
    }
    SourceText::from_bytes(bytes).map_err(text_problem)
}

/// What a link under a suite, or one standing for a case or snapshot, is
/// told.
const LINK_PROBLEM: &str = "it is a link; the harness follows no links";

/// Fails unless the entry at `file` is a regular file when this looks at it
/// (`symlink_metadata`, which does not follow a link at `file` itself; the
/// folders above it are left to [`refuse_links_on_the_way`] and the walk in
/// [`collect`]); callers run it before they open, write or remove the file.
/// Opening a FIFO blocks until the other end comes, and a link, dangling or
/// not, may lead outside the tree, where `--bless` would write. A missing
/// file keeps its `NotFound`. An entry swapped after this check is not
/// guarded (module doc).
fn check_regular(file: &Path) -> io::Result<()> {
    let kind = fs::symlink_metadata(file)?.file_type();
    let problem = if kind.is_symlink() {
        LINK_PROBLEM
    } else if kind.is_file() {
        return Ok(());
    } else {
        "it is not a regular file"
    };
    Err(io::Error::new(io::ErrorKind::InvalidInput, problem))
}

/// Why a case could not be read.
fn io_problem(error: io::Error) -> String {
    format!("cannot read the case: {error}")
}

/// The problems `case` returns, or the message of its panic as the only one.
pub fn guarded(case: impl FnOnce() -> Vec<String>) -> Vec<String> {
    catch_case(case).unwrap_or_else(|problem| vec![problem])
}

fn catch_case<T>(case: impl FnOnce() -> T) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(case)).map_err(|payload| {
        let message = panic_text(&*payload).unwrap_or_else(|| "a non-string payload".to_owned());
        format!("panicked: {message}")
    })
}

/// Fails when a folder of `dir` below `root` is a link (or a Windows
/// junction) when the suite starts, as a missing suite folder fails:
/// `read_dir` would follow it, and `--bless` would write in the folder it
/// leads to. The ancestors of `root` are not looked at, since a temp folder
/// may sit behind a link (a macOS one is under `/var`, a link to
/// `/private/var`). So `dir` must lie below `root`: an absolute path or a
/// `..` would reach past what is checked.
fn refuse_links_on_the_way(root: &Path, dir: &str) -> io::Result<()> {
    let mut folder = root.to_path_buf();
    let mut shown = String::new();
    for part in Path::new(dir).components() {
        let name = match part {
            Component::Normal(name) => name,
            Component::CurDir => continue,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{dir}: a suite folder is a path below the root, with no `..`"),
                ));
            }
        };
        folder.push(name);
        if !shown.is_empty() {
            shown.push('/');
        }
        shown.push_str(&name.to_string_lossy());
        // A missing folder is left to `read_dir`, which names it.
        if fs::symlink_metadata(&folder).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{shown}: {LINK_PROBLEM}"),
            ));
        }
    }
    Ok(())
}

/// Every `.mr` file below `dir` goes to `cases`, and every link to `links`.
/// The harness follows no links: the entry's own type, as the walk reads it,
/// decides, so only folders that are real then are entered and a link loop
/// cannot run the walk in circles. A link is
/// kept apart, to fail the suite under its path, since the repository tracks
/// none and a misplaced one should be seen. A missing directory is an error,
/// so a misspelled suite does not pass by running nothing.
fn collect(dir: &Path, cases: &mut Vec<PathBuf>, links: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            links.push(path);
        } else if kind.is_dir() {
            collect(&path, cases, links)?;
        } else if path.extension().is_some_and(|ext| ext == "mr") {
            cases.push(path);
        }
    }
    Ok(())
}

/// The path relative to `root` with `/` separators, as reports and rendered
/// diagnostics show it on every platform.
fn shown(root: &Path, file: &Path) -> String {
    let relative = file.strip_prefix(root).unwrap_or(file);
    let parts: Vec<_> = relative.iter().map(|part| part.to_string_lossy()).collect();
    parts.join("/")
}

/// The text of a panic's payload, when it is a string.
pub(crate) fn panic_text(payload: &(dyn Any + Send)) -> Option<String> {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
}

/// Runs `f` with a silent panic hook, and puts the hook back after, also
/// when `f` panics: a panic that `f` catches and reports itself is not
/// printed a second time by the default hook.
pub fn without_panic_output<T>(f: impl FnOnce() -> T) -> T {
    with_panic_hook(Box::new(|_| {}), f)
}

/// A panic hook, as [`panic::set_hook`] takes it.
pub type PanicHook = Box<dyn Fn(&panic::PanicHookInfo<'_>) + Sync + Send + 'static>;

/// Runs `f` with `hook` as the panic hook, and puts the hook it replaced
/// back after, also when `f` panics; the panic then continues.
pub fn with_panic_hook<T>(hook: PanicHook, f: impl FnOnce() -> T) -> T {
    let previous = panic::take_hook();
    panic::set_hook(hook);
    // The hook cannot be set while the thread unwinds, so the panic is
    // caught first and continued once the hook is back.
    let result = panic::catch_unwind(AssertUnwindSafe(f));
    panic::set_hook(previous);
    result.unwrap_or_else(|payload| panic::resume_unwind(payload))
}

/// The text the panics of [`assert_gives_the_hook_back`] carry, so that its
/// hook tells them from the panics of other tests.
#[cfg(test)]
pub(crate) const HOOK_MARK: &str = "hook-mark";

/// Runs `run` under a hook that records the panics whose message holds
/// [`HOOK_MARK`], on any thread, and checks that `run` lets none of them
/// reach that hook and puts it back: a panic after `run` does reach it.
/// `run` panics with the mark itself, so that a hook it fails to silence
/// would see it. Other panics go on to the hook that was set before, so a
/// failed check, or another test failing meanwhile, still prints why.
///
/// # Panics
///
/// When a check fails.
#[cfg(test)]
pub(crate) fn assert_gives_the_hook_back(run: impl FnOnce()) {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex, PoisonError};

    /// Held while the hook is set, which is global, so that one test does
    /// not take the hook another set as the one to put back.
    static HOOK_SET: Mutex<()> = Mutex::new(());
    // The hook runs on the thread that panics, which may be one `run`
    // starts, such as the compiler's; the mark keeps out the panics of
    // other tests.
    static CALLED: AtomicBool = AtomicBool::new(false);
    let _set = HOOK_SET.lock().unwrap_or_else(PoisonError::into_inner);
    CALLED.store(false, Ordering::SeqCst);
    let previous: Arc<PanicHook> = Arc::new(panic::take_hook());
    let forward = Arc::clone(&previous);
    let record = move |info: &panic::PanicHookInfo<'_>| {
        if info.to_string().contains(HOOK_MARK) {
            CALLED.store(true, Ordering::SeqCst);
        } else {
            forward(info);
        }
    };
    let checked = panic::catch_unwind(AssertUnwindSafe(|| {
        with_panic_hook(Box::new(record), || {
            run();
            assert!(
                !CALLED.load(Ordering::SeqCst),
                "a panic in the run reached the hook"
            );
            let _ = panic::catch_unwind(|| panic!("{HOOK_MARK}: after the run"));
        });
    }));
    panic::set_hook(Box::new(move |info| previous(info)));
    if let Err(payload) = checked {
        panic::resume_unwind(payload);
    }
    assert!(
        CALLED.load(Ordering::SeqCst),
        "the hook is not back after the run"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oversize_disk_case_reports_size_before_its_invalid_bytes() {
        let dir =
            mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-large-fixture");
        let file = dir.join("large.mr");
        let path = "tests/ui/large.mr";
        let bytes = b"\xff\xfe too long\n";
        fs::write(&file, bytes).unwrap();

        let problem = mora_span::with_text_limit(4, || read_case(path, &file).unwrap_err());

        assert!(problem.starts_with("error[MR0003]:"), "{problem}");
        assert!(
            problem.contains(&format!("{} bytes long", bytes.len())),
            "{problem}"
        );
        assert!(problem.contains(&format!("--> {path}")), "{problem}");
    }

    /// What `work` returns, with the wait bounded: a harness that follows a
    /// link loop, or opens a FIFO, would hang, and the test fails instead.
    #[cfg(unix)]
    fn bounded<T: Send + 'static>(name: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
        use std::sync::mpsc;
        use std::time::Duration;

        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(work());
        });
        receiver
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("{name} hangs"))
    }

    /// What `use_fifo` returns for a FIFO named `name` in a folder of its
    /// own. Opening a FIFO blocks until the other end comes, so a regression
    /// would hang: the wait is bounded.
    #[cfg(unix)]
    fn on_a_fifo<T: Send + 'static>(
        name: &str,
        use_fifo: impl FnOnce(&Path) -> T + Send + 'static,
    ) -> T {
        use std::process::Command;

        let folder = format!("mora-testkit-fifo-{name}");
        let dir = mora_test_support::Scratch::new(std::env::temp_dir(), &folder);
        let fifo = dir.join(name);
        let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
        assert!(made.success(), "mkfifo failed: {made}");

        bounded(name, move || use_fifo(&fifo))
    }

    /// The failures of a suite over `root/tests`, and the cases it ran.
    #[cfg(unix)]
    fn run_suite_over(root: &Path) -> (Vec<(String, String)>, Vec<String>) {
        use std::sync::Mutex;

        let ran = Mutex::new(Vec::new());
        let report = suite(root, "tests", &Options::default(), |path, _, _| {
            ran.lock().unwrap().push(path.to_owned());
            CaseResult::default()
        })
        .unwrap();
        let mut ran = ran.into_inner().unwrap();
        ran.sort();
        (report.failures, ran)
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_under_a_suite_is_reported_and_not_run() {
        use std::os::unix::fs::symlink;

        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-file-link");
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::write(root.join("real.mr"), "").unwrap();
        fs::write(root.join("tests/own.mr"), "").unwrap();
        symlink(root.join("real.mr"), root.join("tests/linked.mr")).unwrap();
        symlink(root.join("gone.mr"), root.join("tests/dangling.mr")).unwrap();
        let root = root.to_path_buf();

        let (failures, ran) = bounded("a file link", move || run_suite_over(&root));

        assert_eq!(ran, ["tests/own.mr"]);
        let expected = |path: &str| {
            (
                path.to_owned(),
                "it is a link; the harness follows no links".to_owned(),
            )
        };
        assert_eq!(
            failures,
            [expected("tests/dangling.mr"), expected("tests/linked.mr")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_folder_under_a_suite_is_reported_and_not_entered() {
        use std::os::unix::fs::symlink;

        let root =
            mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-folder-link");
        fs::create_dir_all(root.join("tests")).unwrap();
        fs::create_dir_all(root.join("outside")).unwrap();
        fs::write(root.join("outside/escaped.mr"), "").unwrap();
        symlink(root.join("outside"), root.join("tests/folder")).unwrap();
        let root = root.to_path_buf();

        let (failures, ran) = bounded("a folder link", move || run_suite_over(&root));

        assert_eq!(ran, Vec::<String>::new());
        assert_eq!(
            failures,
            [(
                "tests/folder".to_owned(),
                "it is a link; the harness follows no links".to_owned()
            )]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_loop_under_a_suite_does_not_hang() {
        use std::os::unix::fs::symlink;

        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-link-loop");
        fs::create_dir_all(root.join("tests/inner")).unwrap();
        fs::write(root.join("tests/inner/case.mr"), "").unwrap();
        symlink(root.join("tests"), root.join("tests/inner/back")).unwrap();
        let root = root.to_path_buf();

        let (failures, ran) = bounded("a link loop", move || run_suite_over(&root));

        assert_eq!(ran, ["tests/inner/case.mr"]);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].0, "tests/inner/back");
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_snapshot_link_is_refused_and_blessing_writes_nothing_through_it() {
        use std::os::unix::fs::symlink;

        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-dangling");
        let outside = root.join("outside.stderr");
        let snapshot_link = root.join("case.stderr");
        symlink(&outside, &snapshot_link).unwrap();

        for bless in [false, true] {
            let link = snapshot_link.clone();
            let problems = bounded("a dangling snapshot", move || {
                snapshot(&link, "text", bless)
            });
            assert_eq!(
                problems,
                ["cannot read the snapshot: it is a link; the harness follows no links"],
                "bless: {bless}"
            );
            assert!(!outside.exists(), "bless: {bless}: wrote through the link");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_snapshot_link_to_a_file_is_refused_and_blessing_leaves_its_target_alone() {
        use std::os::unix::fs::symlink;

        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-snap-link");
        let target = root.join("target.stderr");
        fs::write(&target, "kept").unwrap();
        let link = root.join("case.stderr");
        symlink(&target, &link).unwrap();

        for (actual, bless) in [("text", true), ("", true), ("kept", false)] {
            assert_eq!(
                snapshot(&link, actual, bless),
                ["cannot read the snapshot: it is a link; the harness follows no links"]
            );
            assert_eq!(fs::read_to_string(&target).unwrap(), "kept");
        }
    }

    #[test]
    fn a_suite_folder_must_lie_below_the_root() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-suite-dir");
        fs::create_dir_all(root.join("tests/ui")).unwrap();
        let absolute = root.join("tests").to_string_lossy().into_owned();

        for dir in ["../tests", "tests/../../tests", absolute.as_str()] {
            let error = refuse_links_on_the_way(&root, dir).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{dir}");
            assert_eq!(
                error.to_string(),
                format!("{dir}: a suite folder is a path below the root, with no `..`")
            );
        }
        for dir in ["tests/ui", "./tests/ui", "tests/missing"] {
            assert!(refuse_links_on_the_way(&root, dir).is_ok(), "{dir}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_snapshot_swapped_for_a_link_before_the_write_is_replaced_not_written_through() {
        use std::os::unix::fs::symlink;

        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-swapped");
        let outside = root.join("outside.stderr");
        fs::write(&outside, "kept").unwrap();
        let file = root.join("case.stderr");
        // The state after the check saw a regular file, and before the write.
        symlink(&outside, &file).unwrap();

        write_snapshot(&file, "text").unwrap();

        assert_eq!(fs::read_to_string(&outside).unwrap(), "kept");
        assert!(
            !fs::symlink_metadata(&file)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "text");
        // The outside file and the snapshot, no temp file.
        assert_eq!(fs::read_dir(&*root).unwrap().count(), 2);
    }

    #[test]
    fn a_temporary_snapshot_skips_a_name_that_is_taken() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-taken");
        let taken = root.join("case.stderr.bless-0");
        fs::write(&taken, "old").unwrap();
        let free = root.join("case.stderr.bless-1");

        let (path, _) = create_temp([taken.clone(), free.clone()]).unwrap();

        assert_eq!(path, free);
        assert!(free.is_file());
        assert_eq!(fs::read_to_string(&taken).unwrap(), "old");
    }

    #[test]
    fn a_temporary_snapshot_stops_at_an_error_other_than_a_taken_name() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-stops");
        let unreachable = root.join("missing/case.stderr.bless-0");
        let next = root.join("case.stderr.bless-1");

        let error = create_temp([unreachable, next.clone()]).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!next.exists(), "a name after the error was tried");
    }

    #[test]
    fn a_temporary_snapshot_with_every_name_taken_fails() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-all-taken");
        let taken = root.join("case.stderr.bless-0");
        fs::write(&taken, "old").unwrap();

        let error = create_temp([taken]).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(error.to_string(), "no free name for a temporary snapshot");
    }

    #[test]
    fn a_failed_snapshot_write_leaves_no_temp_file() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-failed");
        let file = root.join("case.stderr");
        // A folder with something in it cannot be replaced by a file.
        fs::create_dir_all(file.join("inner")).unwrap();

        assert!(write_snapshot(&file, "text").is_err());

        let names: Vec<_> = fs::read_dir(&*root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["case.stderr"]);
    }

    #[test]
    fn a_missing_snapshot_is_created_by_bless_and_absent_without_it() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-testkit-missing");
        let file = root.join("case.stderr");

        assert_eq!(snapshot(&file, "", true), Vec::<String>::new());
        assert!(!file.exists());
        assert_eq!(snapshot(&file, "text", true), Vec::<String>::new());
        assert_eq!(fs::read_to_string(&file).unwrap(), "text");
        assert_eq!(snapshot(&file, "", true), Vec::<String>::new());
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_fixture_that_is_not_a_regular_file_is_refused_before_it_is_opened() {
        let problem = on_a_fifo("pipe.mr", |fifo| read_case("tests/ui/pipe.mr", fifo).err());

        assert_eq!(
            problem.as_deref(),
            Some("cannot read the case: it is not a regular file")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_snapshot_that_is_not_a_regular_file_is_refused_before_it_is_opened() {
        for bless in [false, true] {
            let problems = on_a_fifo("pipe.stderr", move |fifo| snapshot(fifo, "text", bless));

            assert_eq!(
                problems,
                ["cannot read the snapshot: it is not a regular file"],
                "bless: {bless}"
            );
        }
    }

    #[test]
    fn a_case_longer_than_its_size_is_not_read_in_part() {
        // A file that grows after its size is read, from empty too, holds
        // more than its metadata says.
        for len in [0, 2] {
            assert_eq!(
                read_text("tests/ui/grown.mr", &b"abcd"[..], len),
                Err(format!(
                    "cannot read the case: it holds more than the {len} bytes its size gave"
                ))
            );
        }
        assert_eq!(
            read_text("tests/ui/whole.mr", &b"abcd"[..], 4).as_deref(),
            Ok("abcd")
        );
    }

    #[test]
    fn a_panic_in_a_quiet_run_gives_the_hook_back() {
        assert_gives_the_hook_back(|| {
            let quiet = panic::catch_unwind(|| without_panic_output(|| panic!("{HOOK_MARK}")));
            assert!(quiet.is_err());
        });
    }

    #[test]
    fn a_hook_comes_back_when_its_run_panics() {
        assert_gives_the_hook_back(|| {
            let run =
                panic::catch_unwind(|| with_panic_hook(Box::new(|_| {}), || panic!("{HOOK_MARK}")));
            let payload = run.err().and_then(|p| p.downcast::<String>().ok());
            assert_eq!(payload.as_deref().map(String::as_str), Some(HOOK_MARK));
        });
    }

    #[test]
    fn a_panic_without_the_mark_goes_to_the_earlier_hook() {
        // The earlier hook reports it, and it does not count as one that
        // reached the hook under test.
        assert_gives_the_hook_back(|| {
            let other = panic::catch_unwind(|| panic!("another test's panic"));
            assert!(other.is_err());
        });
    }

    #[test]
    fn the_text_of_a_panic_is_its_string_payload() {
        assert_eq!(panic_text(&"a"), Some("a".to_owned()));
        assert_eq!(panic_text(&String::from("b")), Some("b".to_owned()));
        assert_eq!(panic_text(&1), None);
        assert_eq!(
            guarded(|| std::panic::panic_any(1)),
            ["panicked: a non-string payload"]
        );
    }

    #[test]
    fn options_keep_bless_and_filters_and_skip_other_flags() {
        let args = [
            "--nocapture",
            "moves",
            "--test-threads",
            "4",
            "--bless",
            "--skip",
            "slow",
            "-q",
            "--format=terse",
            "views",
        ]
        .map(String::from);
        assert_eq!(
            Options::parse(args),
            Options {
                bless: true,
                filters: vec!["moves".to_owned(), "views".to_owned()],
            }
        );
    }
}
