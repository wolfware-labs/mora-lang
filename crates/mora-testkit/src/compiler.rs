//! The [`Compiler`] the harnesses drive: [`FrontEnd`], on the driver's
//! pipeline, and [`Unbuilt`], which the self-tests use.

use std::fmt::{self, Write};
use std::time::Duration;

use mora_diag::{Diagnostic, Sources};
use mora_driver::{Database, Loaded, ProjectFile, ProjectInput};
use mora_pkg::Manifest;
use mora_span::{FileId, Project, ProjectKind, SourceFile, SourceText};
use mora_target::RuntimeBuild;

use crate::{Aot, Profile, Runners, case};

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

    /// The target architecture of this backend, when known.
    fn arch(&self, _backend: Backend) -> Option<String> {
        None
    }

    /// Builds the program in `profile` and runs it with `backend`, or
    /// returns the diagnostics that stopped the build.
    fn run(
        &self,
        path: &str,
        text: &str,
        backend: Backend,
        profile: Profile,
    ) -> Result<Output, Checked>;

    /// Runs the case and reports the runtime selected for it.
    fn run_with_runtime(
        &self,
        path: &str,
        text: &str,
        backend: Backend,
        profile: Profile,
    ) -> Result<(Output, RuntimeBuild), Checked> {
        self.run(path, text, backend, profile)
            .map(|output| (output, profile.runtime))
    }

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
/// its files into a project with [`mora_driver::load()`] and reports what
/// loading reported, then, when it loaded the project, what
/// [`mora_driver::check`] reports for it. A
/// case may describe several files (see [`crate::case`]). It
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

/// One case, loaded by the driver into a database on the storage every
/// case shares ([`Database::shared`]), where the standard library is loaded
/// and checked once. No case changes an input, which would wait until every
/// other handle of the storage is gone.
pub(crate) struct Analysis {
    pub(crate) db: Database,
    pub(crate) loaded: Loaded,
    pub(crate) checked: Checked,
    manifest: Option<Manifest>,
}

impl Analysis {
    pub(crate) fn profile(&self, profile: Profile) -> Profile {
        self.manifest
            .as_ref()
            .map_or(profile, |manifest| profile.with_manifest(manifest))
    }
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

    /// Analyzes the case and gives the analysis to `read`, or what loading
    /// the case reported when the driver did not load it, on a thread with
    /// the compiler's stack, where the analysis is dropped too: dropping a
    /// syntax tree recurses as deep as it nests.
    pub(crate) fn analyzed<T: Send>(
        &self,
        path: &str,
        text: &str,
        read: impl FnOnce(Result<Analysis, Checked>) -> T + Send,
    ) -> T {
        mora_driver::on_compiler_stack(|| read(self.analyze(path, text)))
            .expect("a thread for the compiler")
    }

    /// Analyzes the case on this thread, which must have the compiler's
    /// stack ([`mora_driver::COMPILER_STACK_SIZE`]): loads its files into a
    /// project with [`mora_driver::load()`] and checks it with
    /// [`mora_driver::check`].
    fn analyze(&self, path: &str, text: &str) -> Result<Analysis, Checked> {
        let case = case::split(path, text).unwrap_or_else(|problem| panic!("{problem}"));
        let mut db = Database::shared();
        let first = u32::try_from(mora_std::FILES.len()).expect("a few standard library files");
        let mut source_ids = Vec::new();
        let config = match case.manifest {
            Some(text) => {
                let (id, parsed) = mora_driver::parse_manifest(&mut db, SourceText::new(text));
                source_ids.push(id);
                match parsed {
                    Ok(manifest) => Some(manifest),
                    Err(diagnostics) => {
                        return Err(Checked {
                            files: Box::new(db),
                            sources: source_ids,
                            diagnostics,
                        });
                    }
                }
            }
            None => None,
        };
        let first_file = first + u32::from(!source_ids.is_empty());
        source_ids.extend((first_file..).take(case.files.len()).map(FileId::new));
        let entry = config
            .as_ref()
            .map_or("src/Program.mr", |manifest| manifest.entry.as_str());
        let files = case
            .files
            .into_iter()
            .map(|file| ProjectFile {
                path: file.path.unwrap_or_else(|| entry.to_owned()),
                shown: file.shown,
                bytes: file.text.into_bytes(),
            })
            .collect();
        let input = match &config {
            Some(manifest) => ProjectInput::from_manifest(manifest, files),
            None => ProjectInput {
                name: "app".to_owned(),
                namespace: None,
                kind: ProjectKind::App,
                entry: entry.to_owned(),
                files,
                name_span: None,
                namespace_span: None,
            },
        };
        let loaded = mora_driver::load(&mut db, input);
        let checked = |diagnostics| Checked {
            files: Box::new(db.clone()),
            sources: source_ids,
            diagnostics,
        };
        match loaded {
            Ok(loaded) => {
                let diagnostics = mora_driver::check_loaded(&db, &loaded, config.as_ref());
                let checked = checked(diagnostics);
                Ok(Analysis {
                    db,
                    loaded,
                    checked,
                    manifest: config,
                })
            }
            Err(diagnostics) => Err(checked(diagnostics)),
        }
    }
}

impl Compiler for FrontEnd {
    fn check(&self, path: &str, text: &str) -> Checked {
        self.analyzed(path, text, checked)
    }

    fn backends(&self) -> &[Backend] {
        match (self.runners.is_some(), self.aot.is_some()) {
            (true, true) => &[Backend::Jit, Backend::Aot],
            (true, false) => &[Backend::Jit],
            (false, true) => &[Backend::Aot],
            (false, false) => &[],
        }
    }

    fn arch(&self, backend: Backend) -> Option<String> {
        match backend {
            Backend::Jit => mora_target::Target::host().ok().map(|target| target.arch),
            Backend::Aot => self.aot.as_ref().map(|aot| aot.target.arch.clone()),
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
        self.run_with_runtime(path, text, backend, profile)
            .map(|(output, _)| output)
    }

    fn run_with_runtime(
        &self,
        path: &str,
        text: &str,
        backend: Backend,
        profile: Profile,
    ) -> Result<(Output, RuntimeBuild), Checked> {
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
    fn run_jit(
        &self,
        path: &str,
        text: &str,
        profile: Profile,
    ) -> Result<(Output, RuntimeBuild), Checked> {
        let Some(runners) = &self.runners else {
            unimplemented!("this front end has no runner");
        };
        // The analysis is dropped on the compiler's thread.
        let profile = self.analyzed(path, text, |analysis| {
            error_free(analysis).map(|analysis| analysis.profile(profile))
        })?;
        match crate::runner::run_child(runners.of(profile), path, text, profile, self.timeout) {
            Ok(output) => Ok((output, profile.runtime)),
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
    fn run_aot(
        &self,
        path: &str,
        text: &str,
        profile: Profile,
    ) -> Result<(Output, RuntimeBuild), Checked> {
        let Some(aot) = &self.aot else {
            unimplemented!("this front end has no toolchain");
        };
        let dir = aot.build_dir(profile);
        match crate::runner::build_executable(path, text, profile, aot, dir.path()) {
            Ok((executable, runtime)) => {
                let command = aot.command(&executable);
                // The program's standard input is empty, as under the JIT,
                // where the runner has read the case from it.
                let ended = crate::runner::spawn(command, "", self.timeout);
                Ok((crate::runner::finished(ended), runtime))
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
            let analysis = error_free(analysis)?;
            let db = &analysis.db;
            let project = analysis.loaded.project();
            let files = project.files(db);
            let mut out = String::new();
            for &file in files {
                if files.len() > 1 {
                    // Writing to a `String` cannot fail.
                    let _ = writeln!(out, "//@ file {}", db.path(file.id(db)));
                }
                out.push_str(&dump(db, project, file));
            }
            Ok(out)
        })
    }
}

/// The analysis, when neither loading nor checking the case reported an
/// error, or what they reported. Loading's errors, such as a root namespace
/// under `Std` (MR0503), are in [`Analysis::checked`] only: the driver's
/// [`mora_driver::jit`], [`mora_driver::object`] and [`mora_driver::build`]
/// never see them, so every build refuses through here first.
pub(crate) fn error_free(analysis: Result<Analysis, Checked>) -> Result<Analysis, Checked> {
    let analysis = analysis?;
    if analysis
        .checked
        .diagnostics
        .iter()
        .any(Diagnostic::is_error)
    {
        return Err(analysis.checked);
    }
    Ok(analysis)
}

/// What the case of `analysis` reported, whether or not it loaded.
fn checked(analysis: Result<Analysis, Checked>) -> Checked {
    match analysis {
        Ok(analysis) => analysis.checked,
        Err(checked) => checked,
    }
}

/// The diagnostics of one compilation and the files they point into.
pub struct Checked {
    /// Every file the diagnostics point into: the driver's database, or
    /// a `mora_diag::Files` of a fake compiler.
    pub files: Box<dyn Sources + Send>,
    /// The files compiled, in the order of the case; their diagnostics are
    /// matched against their annotations.
    pub sources: Vec<FileId>,
    /// What the compiler reported, in the order it reported it.
    pub diagnostics: Vec<Diagnostic>,
}

impl fmt::Debug for Checked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let shown: Vec<&str> = self.sources.iter().map(|&id| self.files.path(id)).collect();
        f.debug_struct("Checked")
            .field("sources", &shown)
            .field("diagnostics", &self.diagnostics)
            .finish_non_exhaustive()
    }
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
pub(crate) const PROFILES: [Profile; 2] = [Profile::dev(), Profile::release()];

/// The name of `profile`, as problems name it and as a run test marks a line
/// that holds only for it, as in `// exit[debug]: 101`.
pub(crate) fn profile_name(profile: Profile) -> &'static str {
    match profile.name {
        mora_driver::ProfileName::Dev => "debug",
        mora_driver::ProfileName::Release => "release",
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
    use super::*;
    use crate::aot::{aot_for, aot_in};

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
        let aot = || aot_in("run".into());
        let both = FrontEnd::with_runners(runners()).with_aot(aot());
        assert_eq!(both.backends(), [Backend::Jit, Backend::Aot]);
        assert_eq!(FrontEnd::new().with_aot(aot()).backends(), [Backend::Aot]);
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
        let front_end = FrontEnd::new();
        mora_driver::on_compiler_stack(|| {
            let a = front_end.analyze("a.mr", "let x = 1;\n").unwrap();
            let b = front_end.analyze("b.mr", "let y = 2;\n").unwrap();
            let std = |analysis: &Analysis| {
                analysis.loaded.project().dependencies(&analysis.db)[0].project
            };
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
            assert_eq!(
                b.checked.files.path(id),
                mora_std::repository_path(file.path(&a.db))
            );
        })
        .unwrap();
    }

    #[test]
    fn a_case_is_loaded_by_the_driver() {
        // The driver's loading checks the namespace a case's name gives.
        let checked = FrontEnd::new().check(
            "a.mr",
            "//@ manifest project = { name = '2d' }\nreturn 0;\n",
        );
        let codes: Vec<String> = checked
            .diagnostics
            .iter()
            .map(|d| d.code.to_string())
            .collect();
        assert_eq!(codes, ["MR0504"]);
        let span = checked.diagnostics[0].primary.span;
        assert_eq!(checked.files.path(span.file), "mora.toml");
        let text = checked.files.text(span.file);
        assert_eq!(
            &text[usize::from(span.range.start())..usize::from(span.range.end())],
            "'2d'"
        );
    }

    #[test]
    fn a_case_under_std_is_checked_after_mr0503() {
        let text = "//@ manifest project = { name = 'app', namespace = 'Std' }\nlet x: int = \"one\";\nreturn 0;\n";
        let checked = FrontEnd::new().check("a.mr", text);
        let codes: Vec<String> = checked
            .diagnostics
            .iter()
            .map(|d| d.code.to_string())
            .collect();
        assert_eq!(codes, ["MR0503", "MR0203"]);
    }

    #[test]
    fn the_test_kit_has_no_database_of_its_own() {
        // A case loads into the driver's database: the test kit names no
        // salsa, so it cannot grow a second one.
        let manifest = include_str!("../Cargo.toml");
        let keys: Vec<&str> = manifest
            .lines()
            .map(|line| line.split('#').next().unwrap_or_default())
            .map(|line| line.split('=').next().unwrap_or_default())
            .map(|key| key.trim().trim_matches(['[', ']']))
            .filter(|key| {
                key.split('.')
                    .any(|part| part.trim().trim_matches('"') == "salsa")
            })
            .collect();
        assert_eq!(keys, Vec::<&str>::new());
    }

    #[test]
    fn an_explicit_virtual_manifest_is_parsed_and_shown_separately() {
        let text = "//@ manifest [project]\r\n//@ manifest name = 'hello'\r\n\
                    //@ manifest versoin = '1.0.0'\r\nreturn 0;\n";
        let checked = FrontEnd::new().check("a.mr", text);
        assert_eq!(checked.diagnostics.len(), 1);
        let error = &checked.diagnostics[0];
        assert_eq!(error.code.to_string(), "MR0500");
        let span = error.primary.span;
        assert_eq!(checked.files.path(span.file), "mora.toml");
        let manifest = checked.files.text(span.file);
        assert_eq!(
            manifest,
            "[project]\r\nname = 'hello'\r\nversoin = '1.0.0'\r\n"
        );
        assert_eq!(
            &manifest[usize::from(span.range.start())..usize::from(span.range.end())],
            "versoin"
        );
    }

    #[test]
    fn a_virtual_manifest_can_select_the_implicit_source_file() {
        let text = "//@ manifest [project]\n//@ manifest name = 'hello'\n\
                    //@ manifest entry = 'src/Main.mr'\nreturn 0;\n";
        FrontEnd::new().analyzed("a.mr", text, |analysis| {
            let analysis = analysis.unwrap();
            assert!(analysis.checked.diagnostics.is_empty());
            let files = analysis.loaded.project().files(&analysis.db);
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].path(&analysis.db), "src/Main.mr");
        });
    }

    #[test]
    fn explicit_manifest_examples_check_the_application_entry_point() {
        let source = "Helper() {}\n";
        let text = format!("//@ manifest [project]\n//@ manifest name = 'app'\n{source}");
        let compiler = FrontEnd::new();
        let checked = compiler.check("a.mr", &text);
        let codes: Vec<_> = checked
            .diagnostics
            .iter()
            .map(|error| error.code.to_string())
            .collect();
        assert_eq!(codes, ["MR0511"]);
        assert!(compiler.check("a.mr", source).diagnostics.is_empty());
    }

    #[test]
    fn checked_shows_the_paths_of_its_sources_and_its_diagnostics() {
        let checked = FrontEnd::new().check("a.mr", "return 0;\n");
        assert_eq!(
            format!("{checked:?}"),
            "Checked { sources: [\"a.mr\"], diagnostics: [], .. }"
        );
    }

    #[test]
    fn the_front_end_reports_the_target_architecture_of_each_backend() {
        let host = mora_target::Target::host().unwrap();
        let target = mora_target::builtin_names()
            .map(|name| mora_target::Target::builtin(name).unwrap())
            .find(|target| target.arch != host.arch)
            .unwrap();
        let arch = target.arch.clone();
        let aot = aot_for(target, "run".into());
        let both = FrontEnd::with_runners(runners()).with_aot(aot);
        assert_eq!(both.arch(Backend::Jit), Some(host.arch));
        assert_eq!(both.arch(Backend::Aot), Some(arch));
        assert_eq!(FrontEnd::new().arch(Backend::Aot), None);
    }

    #[test]
    fn the_unbuilt_compiler_has_no_architecture() {
        assert_eq!(Unbuilt.arch(Backend::Jit), None);
        assert_eq!(Unbuilt.arch(Backend::Aot), None);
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
        let _ = FrontEnd::new().run("a.mr", "let x = 1;\n", Backend::Jit, Profile::dev());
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
