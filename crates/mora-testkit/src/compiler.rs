//! The [`Compiler`] the harnesses drive: [`FrontEnd`], on the driver's
//! pipeline, and [`Unbuilt`], which the self-tests use.

use std::fmt::Write;
use std::sync::OnceLock;
use std::time::Duration;

use mora_diag::{Diagnostic, Files};
use mora_span::{Dependency, FileId, Project, SourceFile};

use crate::case;
use crate::{Aot, Profile, Runners};

/// What the harnesses need from a compiler. The driver implements it once it
/// can compile; the self-tests implement it with a fake.
///
/// A panic in any method fails only the case being run.
pub trait Compiler: Sync {
    /// Compiles `text` as the file `path` and returns what it reported.
    fn check(&self, path: &str, text: &str) -> Checked;

    /// The backends [`Compiler::run`] supports, empty until code generation
    /// exists. A run test goes through each of them.
    fn backends(&self) -> &[Backend];

    /// Builds the program in `profile` and runs it with `backend`, or
    /// returns the diagnostics that stopped the build.
    fn run(
        &self,
        path: &str,
        text: &str,
        backend: Backend,
        profile: Profile,
    ) -> Result<Output, Checked>;

    /// Compiles `text` as the file `path` and returns the text form of its
    /// HIR, or the diagnostics when it reports an error. A compiler that
    /// cannot compile panics, which fails only the case.
    fn hir(&self, _path: &str, _text: &str) -> Result<String, Checked> {
        unimplemented!("this compiler cannot compile");
    }

    /// Compiles `text` as the file `path` and returns the text form of its
    /// MIR, or the diagnostics when it reports an error. A compiler that
    /// cannot compile panics, which fails only the case.
    fn mir(&self, _path: &str, _text: &str) -> Result<String, Checked> {
        unimplemented!("this compiler cannot compile");
    }
}

/// The compiler of the UI suite: a [`FrontEnd`] with no runner, which checks
/// through [`mora_driver::check`]. The run suite and the spec-example check
/// make theirs with [`FrontEnd::with_runners`], which also runs programs built
/// by [`mora_driver::jit`].
pub fn compiler() -> &'static dyn Compiler {
    static FRONT_END: FrontEnd = FrontEnd::new();
    &FRONT_END
}

/// A compiler that can do nothing: it has no backend, so run cases fail
/// without calling it, and checking a file panics, which fails only that
/// case. The self-tests use it.
pub struct Unbuilt;

impl Compiler for Unbuilt {
    fn check(&self, _: &str, _: &str) -> Checked {
        unimplemented!("the driver cannot compile yet");
    }

    fn backends(&self) -> &[Backend] {
        &[]
    }

    fn run(&self, _: &str, _: &str, _: Backend, _: Profile) -> Result<Output, Checked> {
        unimplemented!("the driver cannot run programs yet");
    }
}

/// The test kit's compiler, on the driver's pipeline: checking a case loads
/// its files into a project and reports what [`mora_driver::check`] reports
/// for it. A case may describe several files (see [`crate::case`]). It
/// has no backend, unless it was given the runner of each profile with
/// [`FrontEnd::with_runners`], to run programs through the JIT in a child
/// process of the profile's runner, or a toolchain with
/// [`FrontEnd::with_aot`], to build them ahead of time and run the
/// executable.
pub struct FrontEnd {
    /// The runner of each profile, when the front end runs programs through
    /// the JIT.
    runners: Option<Runners>,
    /// What the AOT backend builds with, when the front end has it.
    aot: Option<Aot>,
    /// How long a program may run.
    timeout: Duration,
}

/// How long a program may run before its case fails.
pub const DEFAULT_RUN_TIMEOUT: Duration = Duration::from_secs(60);

/// The analysis database of one check.
///
/// Every case's database is a handle of one storage, where the embedded
/// standard library is loaded once: it is parsed and checked by the first
/// case that reads it, and the others read what that one computed, as salsa
/// computes a query once for every handle of one storage (results cannot be
/// copied from one storage into another). A case cannot tell: its files and
/// project are inputs of its own, and the standard library's files have the
/// same ids in its [`Files`]. No case changes an input, which would wait
/// until every other handle is gone.
#[salsa::db]
#[derive(Clone)]
pub(crate) struct Database {
    storage: salsa::Storage<Self>,
}

/// The storage the databases of the cases share, with the standard library
/// loaded: its dependency and its files, as project path and text, in the
/// order of their ids.
struct SharedStd {
    handle: salsa::StorageHandle<Database>,
    std: Dependency,
    files: Vec<(String, String)>,
}

impl Database {
    /// A database on the storage every case shares.
    fn shared() -> (Database, &'static SharedStd) {
        static SHARED: OnceLock<SharedStd> = OnceLock::new();
        let shared = SHARED.get_or_init(|| {
            // Changing an input waits for every other handle of the storage
            // to go, which on a storage the whole process holds is forever.
            let storage = salsa::Storage::new(Some(Box::new(|event: salsa::Event| {
                if let salsa::EventKind::DidSetCancellationFlag = event.kind {
                    panic!("a case changes an input of the database the cases share");
                }
            })));
            let db = Database { storage };
            let mut files = Vec::new();
            let std = mora_driver::std_dependency(&db, |path, text| {
                let Ok(id) = u32::try_from(files.len()) else {
                    panic!("too many files in the standard library");
                };
                files.push((path.to_owned(), text.to_owned()));
                SourceFile::new(&db, FileId::new(id), path.to_owned(), text.to_owned())
            });
            SharedStd {
                handle: db.storage.into_zalsa_handle(),
                std,
                files,
            }
        });
        let db = Database {
            storage: shared.handle.clone().into_storage(),
        };
        (db, shared)
    }
}

#[salsa::db]
impl salsa::Database for Database {}

#[salsa::db]
impl mora_span::Db for Database {}

/// One case, loaded into a database of the shared storage ([`Database`]).
pub(crate) struct Analysis {
    pub(crate) db: Database,
    pub(crate) project: Project,
    inputs: Vec<SourceFile>,
    /// The paths the files are shown under, in the order of the case.
    shown: Vec<String>,
    pub(crate) checked: Checked,
}

impl Default for FrontEnd {
    fn default() -> Self {
        Self::new()
    }
}

impl FrontEnd {
    /// A front end with no backend.
    pub const fn new() -> FrontEnd {
        FrontEnd {
            runners: None,
            aot: None,
            timeout: DEFAULT_RUN_TIMEOUT,
        }
    }

    /// A front end that runs programs through the JIT, each in a child
    /// process started from the runner of the profile it is built in.
    pub fn with_runners(runners: Runners) -> FrontEnd {
        FrontEnd {
            runners: Some(runners),
            aot: None,
            timeout: DEFAULT_RUN_TIMEOUT,
        }
    }

    /// The same front end with the AOT backend, which builds programs with
    /// `aot`'s toolchain and runs each executable in a process of its own.
    #[must_use]
    pub fn with_aot(self, aot: Aot) -> FrontEnd {
        FrontEnd {
            aot: Some(aot),
            ..self
        }
    }

    /// The same front end with another limit on how long a program runs.
    #[must_use]
    pub fn with_timeout(self, timeout: Duration) -> FrontEnd {
        FrontEnd { timeout, ..self }
    }

    /// Analyzes the case and gives the analysis to `read`, on a thread with
    /// the compiler's stack, where the analysis is dropped too: dropping a
    /// syntax tree recurses as deep as it nests.
    pub(crate) fn analyzed<T: Send>(
        &self,
        path: &str,
        text: &str,
        read: impl FnOnce(Analysis) -> T + Send,
    ) -> T {
        mora_driver::on_compiler_stack(|| read(self.analyze(path, text)))
            .expect("a thread for the compiler")
    }

    /// Analyzes the case on this thread, which must have the compiler's
    /// stack ([`mora_driver::COMPILER_STACK_SIZE`]).
    fn analyze(&self, path: &str, text: &str) -> Analysis {
        let case = case::split(path, text).unwrap_or_else(|problem| panic!("{problem}"));
        let namespace = case
            .namespace
            .or_else(|| mora_hir::pascal_case(&case.name))
            .unwrap_or_else(|| panic!("the project name `{}` gives no namespace", case.name));
        let (db, shared) = Database::shared();
        // The standard library's files take the ids they have in the shared
        // database, so they come first.
        let mut files = Files::new();
        for (path, text) in &shared.files {
            files.add(std_shown_path(path), text);
        }
        let mut sources = Vec::new();
        let mut inputs = Vec::new();
        let mut shown = Vec::new();
        for file in case.files {
            let id = files.add(&file.shown, &file.text);
            let input = SourceFile::new(&db, id, file.path, file.text);
            sources.push(id);
            inputs.push(input);
            shown.push(file.shown);
        }
        let std = shared.std.clone();
        let project = Project::new(
            &db,
            case.name,
            inputs.clone(),
            namespace,
            case.kind,
            case.entry,
            vec![std],
            false,
        );
        let diagnostics = mora_driver::check(&db, project);
        Analysis {
            shown,
            db,
            project,
            inputs,
            checked: Checked {
                files,
                sources,
                diagnostics,
            },
        }
    }
}

/// The path a label in the standard library shows for its file at `path`
/// in the project, `src/<file>`: `std/<file>`, where the repository holds
/// it.
fn std_shown_path(path: &str) -> String {
    format!("std/{}", path.strip_prefix("src/").unwrap_or(path))
}

impl Compiler for FrontEnd {
    fn check(&self, path: &str, text: &str) -> Checked {
        self.analyzed(path, text, |analysis| analysis.checked)
    }

    fn backends(&self) -> &[Backend] {
        match (self.runners.is_some(), self.aot.is_some()) {
            (true, true) => &[Backend::Jit, Backend::Aot],
            (true, false) => &[Backend::Jit],
            (false, true) => &[Backend::Aot],
            (false, false) => &[],
        }
    }

    /// Runs the program in a process of its profile's runner, or builds it
    /// ahead of time and runs the executable. Panics when the program runs
    /// longer than the limit, when a signal ends it, or when it cannot be
    /// built for a reason that is not the program's own, which fails only
    /// the case.
    fn run(
        &self,
        path: &str,
        text: &str,
        backend: Backend,
        profile: Profile,
    ) -> Result<Output, Checked> {
        match backend {
            Backend::Jit => self.run_jit(path, text, profile),
            Backend::Aot => self.run_aot(path, text, profile),
        }
    }

    /// The HIR of each file of the case. A case of several files shows each
    /// under a `//@ file` line with its path.
    fn hir(&self, path: &str, text: &str) -> Result<String, Checked> {
        self.dump(path, text, mora_hir::hir_dump)
    }

    /// The MIR of each file of the case, shown as [`Compiler::hir`] shows
    /// the HIR.
    fn mir(&self, path: &str, text: &str) -> Result<String, Checked> {
        self.dump(path, text, mora_mir::mir_dump)
    }
}

impl FrontEnd {
    /// Runs the program in a process of the runner of `profile`.
    fn run_jit(&self, path: &str, text: &str, profile: Profile) -> Result<Output, Checked> {
        let Some(runners) = &self.runners else {
            unimplemented!("this front end has no runner");
        };
        let checked = self.analyzed(path, text, |analysis| analysis.checked);
        if checked.diagnostics.iter().any(Diagnostic::is_error) {
            return Err(checked);
        }
        match crate::runner::run_child(runners.of(profile), path, text, profile, self.timeout) {
            Ok(output) => Ok(output),
            // The program has errors only code generation finds. The build
            // that finds them again here gives them as diagnostics.
            Err(shown) => match crate::runner::build(path, text, profile) {
                Err(crate::runner::BuildError::Program(checked)) => Err(checked),
                _ => panic!("the runner reported errors that a build here does not:\n{shown}"),
            },
        }
    }

    /// Builds the program ahead of time into a folder of its own, runs the
    /// executable and removes the folder.
    fn run_aot(&self, path: &str, text: &str, profile: Profile) -> Result<Output, Checked> {
        let Some(aot) = &self.aot else {
            unimplemented!("this front end has no toolchain");
        };
        let dir = aot.build_dir(profile);
        match crate::runner::build_executable(path, text, profile, aot, dir.path()) {
            Ok(executable) => {
                let command = crate::runner::program_command(&executable);
                // The program's standard input is empty, as under the JIT,
                // where the runner has read the case from it.
                Ok(crate::runner::finished(crate::runner::spawn(
                    command,
                    "",
                    self.timeout,
                )))
            }
            Err(crate::runner::BuildError::Program(checked)) => Err(checked),
            Err(crate::runner::BuildError::Internal(reason)) => panic!("{reason}"),
        }
    }

    /// Analyzes the case and, when it reports no error, joins what `dump`
    /// writes for each of its files.
    fn dump(
        &self,
        path: &str,
        text: &str,
        dump: fn(&dyn mora_span::Db, Project, SourceFile) -> String,
    ) -> Result<String, Checked> {
        self.analyzed(path, text, |analysis| {
            if analysis
                .checked
                .diagnostics
                .iter()
                .any(Diagnostic::is_error)
            {
                return Err(analysis.checked);
            }
            let mut out = String::new();
            let several = analysis.inputs.len() > 1;
            for (file, shown) in analysis.inputs.iter().zip(&analysis.shown) {
                if several {
                    // Writing to a `String` cannot fail.
                    let _ = writeln!(out, "//@ file {shown}");
                }
                out.push_str(&dump(&analysis.db, analysis.project, *file));
            }
            Ok(out)
        })
    }
}

/// The diagnostics of one compilation and the files they point into.
#[derive(Debug)]
pub struct Checked {
    /// Every file the diagnostics point into.
    pub files: Files,
    /// The files compiled, in the order of the case; their diagnostics are
    /// matched against their annotations.
    pub sources: Vec<FileId>,
    /// What the compiler reported, in the order it reported it.
    pub diagnostics: Vec<Diagnostic>,
}

/// A way of building a program that a run test goes through (§20.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Compiled just in time, in memory, and run at once.
    Jit,
    /// Built ahead of time into an executable that runs as its own process.
    Aot,
}

/// The profiles a run test goes through, each with every backend (§20.1).
pub(crate) const PROFILES: [Profile; 2] = [Profile::Debug, Profile::Release];

/// The name of `profile`, as problems name it and as a run test marks a line
/// that holds only for it, as in `// exit[debug]: 101`.
pub(crate) fn profile_name(profile: Profile) -> &'static str {
    match profile {
        Profile::Debug => "debug",
        Profile::Release => "release",
    }
}

/// The profile [`profile_name`] names `name`; `None` for another name.
pub(crate) fn profile_named(name: &str) -> Option<Profile> {
    PROFILES
        .into_iter()
        .find(|&profile| profile_name(profile) == name)
}

impl Backend {
    /// The name problems are reported under.
    pub fn name(self) -> &'static str {
        match self {
            Self::Jit => "jit",
            Self::Aot => "aot",
        }
    }
}

/// What a program printed and how it exited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub exit: i32,
}

#[cfg(test)]
mod tests {
    use mora_link::Toolchain;
    use mora_target::Target;

    use super::*;

    fn runners() -> Runners {
        Runners {
            release: "r".into(),
            debug: "d".into(),
        }
    }

    #[test]
    fn only_a_front_end_with_a_runner_has_a_backend() {
        assert_eq!(FrontEnd::new().backends(), []);
        assert_eq!(FrontEnd::with_runners(runners()).backends(), [Backend::Jit]);
    }

    #[test]
    fn a_front_end_with_a_toolchain_also_builds_ahead_of_time() {
        let aot = || Aot::new(Toolchain::at("lib"), Target::host().unwrap(), "run".into());
        let both = FrontEnd::with_runners(runners()).with_aot(aot());
        assert_eq!(both.backends(), [Backend::Jit, Backend::Aot]);
        assert_eq!(FrontEnd::new().with_aot(aot()).backends(), [Backend::Aot]);
    }

    #[test]
    fn a_file_of_the_standard_library_is_shown_under_std() {
        assert_eq!(std_shown_path("src/Console.mr"), "std/Console.mr");
        assert_eq!(std_shown_path("src/Json/Macros.mr"), "std/Json/Macros.mr");
    }

    #[test]
    fn a_label_in_the_standard_library_shows_its_file_under_std() {
        let checked = FrontEnd::new().check("a.mr", "Console.WriteLine(1, 2);\n");
        let shown = crate::ui::rendered(&checked);
        assert!(shown.contains("::: std/Console.mr:"), "{shown}");
        assert!(!shown.contains("src/Console.mr"), "{shown}");
    }

    #[test]
    fn cases_read_one_standard_library() {
        use mora_diag::Sources;

        let front_end = FrontEnd::new();
        mora_driver::on_compiler_stack(|| {
            let a = front_end.analyze("a.mr", "let x = 1;\n");
            let b = front_end.analyze("b.mr", "let y = 2;\n");
            let std = |analysis: &Analysis| analysis.project.dependencies(&analysis.db)[0].project;
            assert_eq!(std(&a), std(&b));
            // The item tree the first case built is the one the second
            // reads: the standard library is parsed once.
            let file = std(&a).files(&a.db)[0];
            assert!(std::ptr::eq(
                mora_hir::item_tree(&a.db, file),
                mora_hir::item_tree(&b.db, file)
            ));
            // A label into the standard library still names its file.
            let id = file.id(&a.db);
            assert_eq!(b.checked.files.path(id), std_shown_path(file.path(&a.db)));
        })
        .unwrap();
    }

    #[test]
    fn the_default_front_end_has_no_backend() {
        assert_eq!(FrontEnd::default().backends(), []);
    }

    #[test]
    fn with_timeout_sets_the_limit() {
        let front_end = FrontEnd::new().with_timeout(Duration::from_secs(3));
        assert_eq!(front_end.timeout, Duration::from_secs(3));
        assert_eq!(FrontEnd::new().timeout, DEFAULT_RUN_TIMEOUT);
    }

    #[test]
    #[should_panic(expected = "no runner")]
    fn a_front_end_without_a_runner_cannot_run() {
        let _ = FrontEnd::new().run("a.mr", "let x = 1;\n", Backend::Jit, Profile::Debug);
    }

    #[test]
    #[should_panic(expected = "cannot compile")]
    fn the_unbuilt_compiler_has_no_hir() {
        let _ = Unbuilt.hir("a.mr", "let x = 1;\n");
    }

    #[test]
    fn a_program_with_an_error_has_no_hir() {
        let checked = FrontEnd::new().hir("a.mr", "let x = y;\n").unwrap_err();
        assert_eq!(checked.diagnostics.len(), 1);
    }

    #[test]
    fn the_hir_of_one_file_has_no_header() {
        let hir = FrontEnd::new().hir("a.mr", "let x = 1;\n").unwrap();
        assert_eq!(hir, "top-level {\n    let x#0: int = 1;\n}\n");
    }

    #[test]
    #[should_panic(expected = "cannot compile")]
    fn the_unbuilt_compiler_has_no_mir() {
        let _ = Unbuilt.mir("a.mr", "let x = 1;\n");
    }

    #[test]
    fn a_program_with_an_error_has_no_mir() {
        let checked = FrontEnd::new().mir("a.mr", "let x = y;\n").unwrap_err();
        assert_eq!(checked.diagnostics.len(), 1);
    }

    #[test]
    fn the_mir_of_several_files_names_each() {
        let text = "//@ file src/Program.mr\nlet x = 1;\n//@ file src/Util.mr\nF() {}\n";
        let mir = FrontEnd::new().mir("a.mr", text).unwrap();
        assert!(mir.starts_with("//@ file src/Program.mr\n"), "{mir}");
        assert!(
            mir.contains("//@ file src/Util.mr\nfn App.F() -> () {"),
            "{mir}"
        );
    }

    #[test]
    fn the_hir_of_several_files_names_each() {
        let text = "//@ file src/Program.mr\nlet x = 1;\n//@ file src/Util.mr\nF() {}\n";
        let hir = FrontEnd::new().hir("a.mr", text).unwrap();
        assert_eq!(
            hir,
            "//@ file src/Program.mr\ntop-level {\n    let x#0: int = 1;\n}\n//@ file src/Util.mr\nfn App.F() {}\n"
        );
    }
}
