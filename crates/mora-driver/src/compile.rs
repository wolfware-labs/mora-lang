//! The passes that check a project and compile it, in their order and with
//! the gates between them (§14.1, §14.2): parsing (§14.4), name resolution
//! and types (§14.5) and the HIR checks, then constant evaluation (§14.6)
//! and the sizes of the types (§13.5) only when no earlier pass reported an
//! error, then the bodies the entry point reaches, lowered to MIR (§14.7),
//! then code generation for the JIT (§14.13, §14.16), or an object file
//! linked into an executable (§14.14).

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use mora_codegen::{
    Backend, BodySource, CodegenError, CollectError, Cranelift, JitBackend, JitProgram, MirSource,
    Program,
};
use mora_diag::{Code, Diagnostic, Label, codes};
use mora_hir::EntryPoint;
use mora_link::{LinkError, LinkJob, Toolchain};
use mora_mir::Waiting;
use mora_pkg::{Manifest, is_project_name};
use mora_span::{Db, Dependency, Project, ProjectKind, SourceFile, Span};
use mora_target::{ObjectFormat, RuntimeBuild, Target};

use crate::{Artifact, Loaded, Profile};

/// The diagnostics of `project` and of the projects it depends on, directly
/// or not, but the standard library, in the order the passes report them.
///
/// Each project is checked on its own: the lexical and syntax errors of
/// each file come first, then the errors of name resolution, signatures,
/// types, control flow and entry points; when none of those is an error,
/// the errors of constant evaluation, and when there is still none, those
/// of the sizes of the types the project declares (`MR0156`). The project
/// comes first, then its dependencies depth first
/// ([`mora_span::transitive_dependencies`]), and a diagnostic equal to one
/// an earlier project reported is left out, so a field initializer of a
/// library that two projects run is reported once (§14.6). When none of
/// them is an error, an `MR0508` follows for each body the entry point
/// reaches that a later milestone of the roadmap lowers: the bodies a
/// build compiles, found without generating code. The project gets the
/// standard library through its dependency `Std` ([`std_dependency`]);
/// names under `Std`, the names of the prelude and names in a file with a
/// `using` directive of `Std` that the embedded library does not declare
/// yet are not checked when nothing else declares them.
///
/// The project's root namespace and the text of its files are checked
/// when it is loaded ([`crate::load()`]), before any of these passes.
/// Use [`check_loaded`] to include loading diagnostics.
///
/// The passes recurse as deep as the source nests: run it on the compiler's
/// stack ([`crate::on_compiler_stack`]).
///
/// # Panics
///
/// If the compiler finds no program and reports no error despite an
/// entry point other than [`EntryPoint::None`].
pub fn check(db: &dyn Db, project: Project) -> Vec<Diagnostic> {
    analyze(db, project, &MirSource).0
}

/// Reports loading diagnostics followed by those of [`check`]. With a
/// manifest, also checks that an app has an entry point.
///
/// # Panics
///
/// If the compiler finds no program and reports no error despite an
/// entry point other than [`EntryPoint::None`].
pub fn check_loaded(db: &dyn Db, loaded: &Loaded, manifest: Option<&Manifest>) -> Vec<Diagnostic> {
    analyze_loaded(db, loaded, manifest, &MirSource).0
}

/// Reports loading diagnostics first, then diagnostics from the passes
/// in the order [`check`] reports them, even after a loading error.
/// Appends `MR0511` when the manifest describes an application whose
/// entry point is [`EntryPoint::None`] and no earlier diagnostic is an
/// error. Returns a program only when the full list contains no errors.
pub(crate) fn analyze_loaded<'db>(
    db: &'db dyn Db,
    loaded: &Loaded,
    manifest: Option<&Manifest>,
    source: &'db dyn BodySource,
) -> (Vec<Diagnostic>, Option<Program<'db>>) {
    let (mut diagnostics, program) = analyze(db, loaded.project(), source);
    diagnostics.splice(0..0, loaded.diagnostics().iter().cloned());
    if diagnostics.iter().any(Diagnostic::is_error) {
        return (diagnostics, None);
    }
    if let Some(manifest) = manifest
        && manifest.kind == ProjectKind::App
        && mora_hir::entry_point(db, loaded.project()) == EntryPoint::None
    {
        diagnostics.push(
            Diagnostic::error(
                codes::MR0511,
                "the application has no entry point",
                Label::unlabeled(manifest.entry_span.unwrap_or(manifest.name_span)),
            )
            .with_note("add a `Main` function or top-level statements in the entry file"),
        );
    }
    (diagnostics, program)
}

/// The diagnostics of [`check`], and the program the entry point of
/// `project` reaches, with the MIR `source` gives, when none of them is an
/// error and the project has an entry point. The program is collected
/// once, and [`check`] drops it.
fn analyze<'db>(
    db: &'db dyn Db,
    project: Project,
    source: &'db dyn BodySource,
) -> (Vec<Diagnostic>, Option<Program<'db>>) {
    let dependencies = mora_span::transitive_dependencies(db, project)
        .into_iter()
        .filter(|dependency| !dependency.is_std(db));
    let mut diagnostics = merge_projects(
        std::iter::once(project)
            .chain(dependencies)
            .map(|checked| passes(db, checked)),
    );
    if diagnostics.iter().any(Diagnostic::is_error) {
        return (diagnostics, None);
    }
    match Program::collect(db, project, source) {
        Ok(program) => (diagnostics, Some(program)),
        Err(CollectError::NoEntryPoint) => {
            assert_no_entry_point(db, project);
            (diagnostics, None)
        }
        Err(CollectError::Waiting(waiting)) => {
            diagnostics.extend(waiting.iter().map(waiting_diagnostic));
            (diagnostics, None)
        }
    }
}

/// Only a missing entry point can leave [`analyze`] without a program or
/// an error. The front end reports every invalid or conflicting entry
/// point, and [`analyze`] returns before collection on any error.
///
/// # Panics
///
/// With an internal error if [`mora_hir::entry_point()`] returns anything
/// other than [`EntryPoint::None`], which indicates a front-end bug.
fn assert_no_entry_point(db: &dyn Db, project: Project) {
    let entry = mora_hir::entry_point(db, project);
    assert!(
        entry == EntryPoint::None,
        "internal error: no program and no error, for the entry point {entry:?}"
    );
}

/// The diagnostics of each project in turn, without the ones an earlier
/// project already reported (§14.6): a diagnostic equal to one kept from an
/// earlier project is left out, and the ones of a single project are all
/// kept, repeats included.
fn merge_projects(lists: impl IntoIterator<Item = Vec<Diagnostic>>) -> Vec<Diagnostic> {
    let mut merged: Vec<Diagnostic> = Vec::new();
    // The diagnostics kept so far, by code and primary span, so that a file
    // with many errors is not compared with every one of them.
    let mut kept: HashMap<(Code, Span), Vec<usize>> = HashMap::new();
    for list in lists {
        let earlier = merged.len();
        for diagnostic in list {
            let repeated = kept
                .get(&(diagnostic.code, diagnostic.primary.span))
                .is_some_and(|same| same.iter().any(|&index| merged[index] == diagnostic));
            if !repeated {
                merged.push(diagnostic);
            }
        }
        for (index, diagnostic) in merged.iter().enumerate().skip(earlier) {
            kept.entry((diagnostic.code, diagnostic.primary.span))
                .or_default()
                .push(index);
        }
    }
    merged
}

/// The diagnostics of `project` alone, in the order the passes report
/// them, each pass after the first only when no earlier one reported an
/// error ([`check`]).
pub(crate) fn passes(db: &dyn Db, project: Project) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for &file in project.files(db) {
        let id = file.id(db);
        let errors = mora_hir::parse(db, file).errors();
        diagnostics.extend(errors.iter().map(|error| error.to_diagnostic(id)));
    }
    diagnostics.extend(mora_hir::diagnostics(db, project).iter().cloned());
    diagnostics.extend(mora_check::diagnostics(db, project).iter().cloned());
    if !diagnostics.iter().any(Diagnostic::is_error) {
        diagnostics.extend(mora_mir::diagnostics(db, project).iter().cloned());
    }
    if !diagnostics.iter().any(Diagnostic::is_error)
        && let Err(error) = mora_codegen::check_sizes_on_host(db, project)
    {
        diagnostics.extend(error.diagnostic());
    }
    diagnostics
}

/// `MR0508` for `waiting`, a body the build reaches that a later milestone
/// of the roadmap lowers, naming that milestone.
fn waiting_diagnostic(waiting: &Waiting) -> Diagnostic {
    let milestone = waiting.milestone;
    Diagnostic::error(
        codes::MR0508,
        format!("{} is not lowered until {milestone}", waiting.what),
        Label::new(waiting.span, "the build reaches this code"),
    )
    .with_note(format!(
        "this toolchain does not compile it yet: milestone {milestone} of the roadmap brings it"
    ))
}

/// The standard library as the dependency `Std` of a project (§4.4), built
/// from the embedded source by [`mora_std::project`], which `file` gives
/// the inputs of its files.
pub fn std_dependency(db: &dyn Db, file: impl FnMut(&str, &str) -> SourceFile) -> Dependency {
    bound_as_std(mora_std::project(db, file))
}

/// `std`, the standard library, as the dependency `Std` of a project
/// (§4.4).
pub(crate) fn bound_as_std(std: Project) -> Dependency {
    Dependency {
        name: mora_hir::STD.to_owned(),
        project: std,
    }
}

/// Compiles `loaded` for this process in `profile`, ready to run.
/// Run it on the compiler's stack, as [`check`].
///
/// # Errors
///
/// [`BuildError::Program`] with loading diagnostics followed by those
/// of [`check`] when any is an error. A code generation error caused by
/// the program, such as a function whose frame is too large, follows
/// those diagnostics. Other code generation failures return
/// [`BuildError::Internal`]. An error-free project without an entry
/// point returns [`BuildError::NoEntryPoint`].
///
/// # Panics
///
/// If the compiler finds no program and reports no error despite an
/// entry point other than [`EntryPoint::None`].
pub fn jit(db: &dyn Db, loaded: &Loaded, profile: &Profile) -> Result<JitProgram, BuildError> {
    let (diagnostics, program) = collect(db, loaded)?;
    Cranelift
        .jit(&program, &profile.settings)
        .map_err(|error| BuildError::from_codegen(diagnostics, error))
}

/// The object file of `loaded` for `target` in `profile`.
/// Run it on the compiler's stack, as [`check`].
///
/// # Errors
///
/// As [`jit`], including loading diagnostics before those of [`check`]
/// and any code generation error for `target`. An error-free project
/// without an entry point returns [`BuildError::NoEntryPoint`].
///
/// # Panics
///
/// If the compiler finds no program and reports no error despite an
/// entry point other than [`EntryPoint::None`].
pub fn object(
    db: &dyn Db,
    loaded: &Loaded,
    target: &Target,
    profile: &Profile,
) -> Result<Vec<u8>, BuildError> {
    let (diagnostics, program) = collect(db, loaded)?;
    Cranelift
        .object(&program, target, &profile.settings)
        .map_err(|error| BuildError::from_codegen(diagnostics, error))
}

/// Builds `loaded` for `target` in `profile` into an executable in
/// `out_dir`, which must exist, and returns its path: writes the
/// [`object`] file as `<out_dir>/<name>.o`, `<name>` being the project's
/// name, and links it with `toolchain` into `<out_dir>/<name>`, with `.exe`
/// for a COFF target. The debug profile links the debug runtime and the
/// release profile the release runtime (§13.2). Run it on the compiler's
/// stack, as [`check`].
///
/// # Errors
///
/// Before anything else, an invalid project name ([`is_project_name`],
/// §17.2) returns [`BuildError::ProjectName`] so the files stay in
/// `out_dir`. Errors from [`object`] include loading diagnostics before
/// those of [`check`]. An error-free project without an entry point
/// returns [`BuildError::NoEntryPoint`]. Writing the object file can fail with
/// [`BuildError::Write`] and linking with [`BuildError::Link`].
///
/// # Panics
///
/// If the compiler finds no program and reports no error despite an
/// entry point other than [`EntryPoint::None`].
pub fn build(
    db: &dyn Db,
    loaded: &Loaded,
    target: &Target,
    profile: &Profile,
    toolchain: &Toolchain,
    out_dir: &Path,
) -> Result<PathBuf, BuildError> {
    let name = loaded.project().name(db);
    check_project_name(name)?;
    let bytes = object(db, loaded, target, profile)?;
    let bundle = debug_bundle(target.object_format, profile.settings.line_tables);
    link_object(
        name,
        target,
        profile.runtime,
        toolchain,
        out_dir,
        &bytes,
        bundle,
    )
}

/// The debug bundle a link writes: a macOS executable's debug information
/// stays in its object file, so a build with line tables collects it into a
/// `.dSYM` folder while the object exists (§14.14). Other formats keep it in
/// the executable.
pub(crate) fn debug_bundle(format: ObjectFormat, line_tables: bool) -> Option<Artifact> {
    (format == ObjectFormat::Macho && line_tables).then_some(Artifact::Debug)
}

/// Refuses a `name` that is not a project name ([`is_project_name`], §17.2)
/// with [`BuildError::ProjectName`]: a build joins the name into the paths
/// of the files it writes, so every function that does checks it first.
pub(crate) fn check_project_name(name: &str) -> Result<(), BuildError> {
    if is_project_name(name) {
        Ok(())
    } else {
        Err(BuildError::ProjectName(name.to_owned()))
    }
}

pub(crate) fn link_object(
    name: &str,
    target: &Target,
    runtime: RuntimeBuild,
    toolchain: &Toolchain,
    out_dir: &Path,
    bytes: &[u8],
    bundle: Option<Artifact>,
) -> Result<PathBuf, BuildError> {
    check_project_name(name)?;
    let object = out_dir.join(Artifact::Object.file_name(name));
    std::fs::write(&object, bytes).map_err(|source| BuildError::Write {
        path: object.clone(),
        source,
    })?;
    let executable = out_dir.join(Artifact::Executable(target.object_format).file_name(name));
    let dsym = bundle.map(|bundle| out_dir.join(bundle.file_name(name)));
    let job = LinkJob {
        target,
        objects: &[object],
        output: &executable,
        build: runtime,
        dsym: dsym.as_deref(),
    };
    mora_link::link(toolchain, &job).map_err(BuildError::Link)?;
    Ok(executable)
}

/// The diagnostics of [`check_loaded`] and the program to generate code for.
fn collect<'db>(
    db: &'db dyn Db,
    loaded: &Loaded,
) -> Result<(Vec<Diagnostic>, Program<'db>), BuildError> {
    let (diagnostics, program) = analyze_loaded(db, loaded, None, &MirSource);
    match program {
        Some(program) => Ok((diagnostics, program)),
        None if diagnostics.iter().any(Diagnostic::is_error) => {
            Err(BuildError::Program(diagnostics))
        }
        None => Err(BuildError::NoEntryPoint),
    }
}

/// An artifact a failed publication could not put back, beyond the first
/// that [`BuildError::Restore`] names.
#[derive(Debug)]
pub struct Unrestored {
    /// The artifact's place in the output folder.
    pub artifact: PathBuf,
    /// Why it could not be put back.
    pub source: io::Error,
    /// Where the artifact it replaced is kept, when there was one.
    pub backup: Option<PathBuf>,
}

/// Why [`jit`], [`object`] or [`build`] could not build a project.
#[derive(Debug)]
pub enum BuildError {
    /// The program's own errors, which the front end or code generation
    /// reported, with the other diagnostics of the project.
    Program(Vec<Diagnostic>),
    /// The project has no entry point (§4.6). It is a library or an app
    /// with neither top-level statements in its entry file nor `Main`.
    NoEntryPoint,
    /// A failure of the compiler.
    Internal(CodegenError),
    /// The backend does not support the selected target.
    UnsupportedTarget(CodegenError),
    /// The object file could not be written.
    Write {
        /// The object file.
        path: PathBuf,
        /// The I/O error.
        source: io::Error,
    },
    /// An earlier artifact could not be restored after publication failed.
    /// `artifact` is the first that could not be, in the order the restores
    /// run, and `also` are the others (§17.3).
    Restore {
        failed: Box<Self>,
        artifact: PathBuf,
        source: io::Error,
        backup: Option<PathBuf>,
        also: Vec<Unrestored>,
    },
    /// The executable could not be linked.
    Link(LinkError),
    /// The project's name, which names the files the build writes, is not
    /// lowercase ASCII letters, ASCII digits and `-` starting with a letter or
    /// a digit, is a device name Windows reserves or is longer than 64 bytes
    /// (§17.2).
    ProjectName(String),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Program(_) => f.write_str("the project reported diagnostics"),
            Self::NoEntryPoint => f.write_str("the project has no entry point"),
            Self::Internal(error) | Self::UnsupportedTarget(error) => error.fmt(f),
            Self::Write { path, source } => write!(f, "cannot write {}: {source}", path.display()),
            Self::Restore {
                failed,
                artifact,
                source,
                backup,
                also,
            } => {
                write!(f, "{failed}; ")?;
                restore_failure(f, artifact, source, backup.as_deref())?;
                for other in also {
                    f.write_str("\nnote: ")?;
                    restore_failure(f, &other.artifact, &other.source, other.backup.as_deref())?;
                }
                Ok(())
            }
            Self::Link(error) => error.fmt(f),
            Self::ProjectName(name) => write!(f, "invalid project name {name:?}"),
        }
    }
}

/// `cannot restore <artifact>: <why>`, and where its backup is, if it has one.
fn restore_failure(
    f: &mut std::fmt::Formatter<'_>,
    artifact: &Path,
    source: &io::Error,
    backup: Option<&Path>,
) -> std::fmt::Result {
    write!(f, "cannot restore {}: {source}", artifact.display())?;
    match backup {
        Some(backup) => write!(f, "; previous artifact is at {}", backup.display()),
        None => Ok(()),
    }
}

impl std::error::Error for BuildError {}

impl BuildError {
    /// The failure of code generation `error` in a project whose checks
    /// reported `diagnostics`: the program's own, after them, when it has a
    /// diagnostic; a failure of the compiler or of the target otherwise.
    pub(crate) fn from_codegen(mut diagnostics: Vec<Diagnostic>, error: CodegenError) -> Self {
        match error.diagnostic() {
            Some(diagnostic) => {
                diagnostics.push(diagnostic);
                BuildError::Program(diagnostics)
            }
            None if matches!(error, CodegenError::UnsupportedTarget { .. }) => {
                BuildError::UnsupportedTarget(error)
            }
            None => BuildError::Internal(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use mora_hir::test_support::{TestDb, app, codes, doubling, messages};

    use super::*;

    #[test]
    fn linking_refuses_a_name_that_is_not_a_plain_file_name_before_writing() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "link-bad-name");
        let out_dir = root.join("out");
        std::fs::create_dir(&out_dir).unwrap();
        let target = Target::host().unwrap();
        let toolchain = Toolchain::at(root.join("lib"));
        for name in ["../escape", "a/escape", "..", ""] {
            let error = link_object(
                name,
                &target,
                RuntimeBuild::Release,
                &toolchain,
                &out_dir,
                b"object",
                Some(Artifact::Debug),
            )
            .unwrap_err();
            assert!(
                matches!(&error, BuildError::ProjectName(refused) if refused == name),
                "{name}: {error:?}"
            );
        }
        let written = |dir: &Path| std::fs::read_dir(dir).unwrap().count();
        assert_eq!(written(&out_dir), 0);
        assert_eq!(written(&root), 1);
    }

    #[test]
    fn a_restore_failure_names_the_backup_only_when_there_is_one() {
        let failure = |backup: Option<&str>| BuildError::Restore {
            failed: Box::new(BuildError::ProjectName("x".to_owned())),
            artifact: PathBuf::from("out/app.o"),
            source: io::Error::other("no space"),
            backup: backup.map(PathBuf::from),
            also: Vec::new(),
        };
        assert_eq!(
            failure(None).to_string(),
            "invalid project name \"x\"; cannot restore out/app.o: no space"
        );
        assert_eq!(
            failure(Some("tmp/.previous/app.o")).to_string(),
            "invalid project name \"x\"; cannot restore out/app.o: no space; \
             previous artifact is at tmp/.previous/app.o"
        );
    }

    #[test]
    fn only_a_macos_build_with_line_tables_has_a_debug_bundle() {
        use mora_target::ObjectFormat;
        for (format, line_tables, bundle) in [
            (ObjectFormat::Macho, true, Some(Artifact::Debug)),
            (ObjectFormat::Macho, false, None),
            (ObjectFormat::Elf, true, None),
            (ObjectFormat::Coff, true, None),
        ] {
            assert_eq!(debug_bundle(format, line_tables), bundle, "{format:?}");
        }
    }

    #[test]
    fn unsupported_targets_are_not_internal_compiler_failures() {
        let error = BuildError::from_codegen(
            Vec::new(),
            CodegenError::UnsupportedTarget {
                target: "example".to_owned(),
                reason: "unsupported in the backend".to_owned(),
            },
        );
        assert!(!matches!(error, BuildError::Internal(_)), "{error}");
    }

    /// `text` as `src/Program.mr`, alone in an app.
    fn program(db: &TestDb, text: &str) -> mora_span::Project {
        app(db, &[("src/Program.mr", text)])
    }

    #[test]
    fn no_entry_point_in_a_library_or_an_app_without_main_or_statements() {
        let db = TestDb::new();
        let library = db.project(
            "lib",
            ProjectKind::Lib,
            &[("src/Lib.mr", "public Main() {}")],
            Vec::new(),
        );
        assert_no_entry_point(&db, library);
        assert_no_entry_point(&db, program(&db, "struct P {}"));
    }

    #[test]
    #[should_panic(expected = "internal error: no program and no error")]
    fn no_entry_point_does_not_cover_a_conflict() {
        let db = TestDb::new();
        assert_no_entry_point(&db, program(&db, "Main() {}\nMain() {}"));
    }

    #[test]
    #[should_panic(expected = "internal error: no program and no error")]
    fn no_entry_point_does_not_cover_an_invalid_main() {
        let db = TestDb::new();
        assert_no_entry_point(&db, program(&db, "Main(x: int) {}"));
    }

    /// An app named `name` whose root namespace is `namespace`, with `text`
    /// as its entry file and the standard library as its dependency `Std`.
    fn named(db: &TestDb, name: &str, namespace: &str, text: &str) -> Project {
        let file = db.file("src/Program.mr", text);
        Project::new(
            db,
            name.to_owned(),
            vec![file],
            namespace.to_owned(),
            ProjectKind::App,
            "src/Program.mr".to_owned(),
            vec![std(db)],
            false,
        )
    }

    /// The standard library as the dependency `Std`.
    fn std(db: &TestDb) -> Dependency {
        std_dependency(db, |path, text| db.file(path, text))
    }

    /// An error `MR0203` at the start of file `file`, saying `message`.
    fn error(file: u32, message: &str) -> Diagnostic {
        let span = Span::file_start(mora_span::FileId::new(file));
        Diagnostic::error(codes::MR0203, message, Label::new(span, "here"))
    }

    #[test]
    fn a_repeat_inside_one_project_is_kept_and_one_in_a_later_project_is_dropped() {
        let first = vec![error(1, "a"), error(1, "a"), error(2, "b")];
        let second = vec![error(1, "a"), error(2, "b"), error(3, "c"), error(3, "c")];
        let merged = merge_projects([first, second]);
        let messages: Vec<&str> = merged.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(messages, ["a", "a", "b", "c", "c"]);
    }

    #[test]
    fn a_program_resolves_console_in_std() {
        let db = TestDb::new();
        let project = program(&db, "Console.WriteLine(1);\nreturn 0;\n");
        assert_eq!(codes(&check(&db, project)), Vec::<String>::new());
        let dump = mora_hir::hir_dump(&db, project, project.files(&db)[0]);
        assert!(dump.contains("Console{struct Std.Console}"), "{dump}");
    }

    #[test]
    fn the_embedded_std_reports_nothing() {
        let db = TestDb::new();
        let std = db.embedded_std();
        assert!(std.is_std(&db));
        assert_eq!(std.root_namespace(&db), mora_hir::STD);
        assert_eq!(codes(&check(&db, std)), Vec::<String>::new());
    }

    #[test]
    fn every_std_body_lowers() {
        let db = TestDb::new();
        let std = db.embedded_std();
        // `mir_dump` lowers every body that has code, which leaves out an
        // interface member and an import, and panics on one that lowering
        // cannot handle.
        for &file in std.files(&db) {
            let dump = mora_mir::mir_dump(&db, std, file);
            let later: Vec<&str> = dump
                .lines()
                .filter(|line| line.contains("not lowered until"))
                .collect();
            assert_eq!(later, Vec::<&str>::new(), "{}", file.path(&db));
        }
    }

    #[test]
    fn finish_hands_the_runtime_an_empty_string_to_write_over() {
        // `mora_rt_format_end` writes its result over the place without
        // dropping the old value, so that value must own nothing: the
        // inline empty string.
        let db = TestDb::new();
        let std = db.embedded_std();
        let files = std.files(&db);
        let formatter = files
            .iter()
            .find(|file| file.path(&db) == "src/Formatter.mr");
        let dump = mora_mir::mir_dump(&db, std, *formatter.expect("std/Formatter.mr"));
        let finish = dump
            .split("\n\n")
            .skip_while(|part| !part.starts_with("fn Std.Formatter.Finish("))
            .take_while(|part| {
                !part.starts_with("fn ") || part.starts_with("fn Std.Formatter.Finish(")
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let code: Vec<&str> = finish
            .lines()
            .map(|line| line.split(" // ").next().unwrap_or(line).trim())
            .collect();
        let call = code
            .iter()
            .position(|line| line.contains("call Std.FormatEnd{"))
            .unwrap_or_else(|| panic!("no call of FormatEnd:\n{finish}"));
        // The place the call writes to is the local `text`, and the only
        // value stored in it before the call is `""`.
        let stored: Vec<&str> = code[..call]
            .iter()
            .copied()
            .filter(|line| line.starts_with("text#"))
            .collect();
        assert_eq!(stored.len(), 1, "{finish}");
        assert!(stored[0].ends_with(" = \"\";"), "{finish}");
        assert!(
            code[..call]
                .iter()
                .any(|line| line.contains("= &ref text#")),
            "{finish}"
        );
    }

    #[test]
    fn std_declares_its_rows() {
        let db = TestDb::new();
        let def_map = mora_hir::def_map(&db, db.embedded_std());
        let root = def_map.namespace(def_map.root());
        let rows: Vec<&str> = mora_hir::LIBRARY
            .iter()
            .filter(|row| row.milestone == mora_hir::Milestone::new(1, 15))
            .map(|row| row.path)
            .collect();
        assert_eq!(
            rows,
            [
                "Std.Console",
                "Std.IDisplay",
                "Std.Todo",
                "Std.Unreachable",
                "Std.panic"
            ]
        );
        for path in rows {
            let name = path.strip_prefix("Std.").unwrap_or(path);
            assert!(root.items.contains_key(name), "Std declares no `{path}`");
        }
        // A member row stands for a member Std does not declare yet; once
        // it does, the row goes.
        let members = mora_hir::LIBRARY
            .iter()
            .filter(|row| row.kind == mora_hir::LibraryKind::Member);
        for row in members {
            let path = row.path.strip_prefix("Std.");
            let (ty, member) = path.and_then(|p| p.rsplit_once('.')).unwrap();
            let types = root.items.get(ty).map(Vec::as_slice).unwrap_or_default();
            assert!(
                !types.is_empty(),
                "Std declares no `Std.{ty}` for `{}`",
                row.path
            );
            let declared = types.iter().any(|item| {
                mora_hir::item_tree(&db, item.file)
                    .items()
                    .any(|(_, it)| it.parent == Some(item.item) && it.name == member)
            });
            assert!(!declared, "Std declares `{}`: remove its row", row.path);
        }
    }

    #[test]
    fn check_leaves_the_root_namespace_to_load() {
        // `load` reports a root namespace under `Std`; a project made
        // without it is checked as it is.
        let db = TestDb::new();
        let project = named(&db, "users-api", "Std", "return 0;\n");
        assert_eq!(codes(&check(&db, project)), Vec::<String>::new());
    }

    #[test]
    fn the_std_dependency_is_the_embedded_std_bound_to_std() {
        let db = TestDb::new();
        let dependency = std(&db);
        assert_eq!(dependency.name, mora_hir::STD);
        assert!(dependency.project.is_std(&db));
        let project = db.project(
            "users-api",
            ProjectKind::App,
            &[("src/Program.mr", "F(a: Console, b: Consle) {}\nreturn 0;\n")],
            vec![dependency],
        );
        assert_eq!(messages(&check(&db, project)), ["cannot find `Consle`"]);
    }

    #[test]
    fn a_front_end_error_stops_the_check_before_constant_evaluation() {
        let db = TestDb::new();
        let project = program(
            &db,
            "const Zero: int = 0;\nconst Ratio: int = 1 / Zero;\nlet x: int = \"one\";\nreturn 0;\n",
        );
        assert_eq!(codes(&check(&db, project)), ["MR0203"]);
    }

    #[test]
    fn a_failing_constant_is_reported_when_the_front_end_accepts_the_program() {
        let db = TestDb::new();
        let project = program(
            &db,
            "const Zero: int = 0;\nconst Ratio: int = 1 / Zero;\nreturn 0;\n",
        );
        assert_eq!(codes(&check(&db, project)), ["MR0461"]);
    }

    #[test]
    fn a_type_too_large_is_reported_after_the_other_checks() {
        let db = TestDb::new();
        let project = program(&db, &format!("{}return 0;\n", doubling(29)));
        assert_eq!(codes(&check(&db, project)), ["MR0156"]);
    }

    #[test]
    fn an_earlier_error_stops_the_size_check() {
        let db = TestDb::new();
        let project = program(
            &db,
            &format!("{}const Ratio: int = 1 / 0;\nreturn 0;\n", doubling(29)),
        );
        assert_eq!(codes(&check(&db, project)), ["MR0461"]);
    }

    #[test]
    fn the_errors_of_parsing_come_first() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/Program.mr", "let x: int = \"one\";\nreturn 0;\n"),
                ("src/Other.mr", "Broken( {\n"),
            ],
        );
        let other = project.files(&db)[1];
        let parse_errors: Vec<String> = mora_hir::parse(&db, other)
            .errors()
            .iter()
            .map(|error| error.code.to_string())
            .collect();
        assert!(!parse_errors.is_empty());
        let found = codes(&check(&db, project));
        assert_eq!(found[..parse_errors.len()], parse_errors, "{found:?}");
        assert!(found.contains(&"MR0203".to_owned()), "{found:?}");
    }

    #[test]
    fn a_valid_program_runs_and_gives_its_exit_code() {
        let db = TestDb::new();
        let project = program(&db, "let x = 4;\nreturn x - 1;\n");
        let jit =
            jit(&db, &Loaded::for_test(project), &Profile::dev()).expect("the program builds");
        assert_eq!(jit.run_main(), 3);
    }

    #[test]
    fn a_program_with_an_error_does_not_build() {
        let db = TestDb::new();
        let project = program(&db, "let x: int = \"one\";\nreturn 0;\n");
        let error = jit(&db, &Loaded::for_test(project), &Profile::release()).err();
        assert!(
            matches!(&error, Some(BuildError::Program(d)) if codes(d) == ["MR0203"]),
            "{error:?}"
        );
    }

    #[test]
    fn a_hidden_method_beside_a_visible_static_one_is_reported_and_not_built() {
        // The call of the hidden instance method is the one mistake: the
        // static overload may be what it calls, so the call has no type and
        // nothing after it is reported, and the program is not lowered.
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "F(s: UsersApi.Store.S): int {\n    let p = s.N();\n    \
                     let q: string = p;\n    return 0;\n}\nreturn 0;\n",
                ),
                (
                    "src/Store/S.mr",
                    "public struct S {\n    public X: int;\n    private N(): int => 1;\n    \
                     public static N(t: string = \"\"): string => t;\n}\n",
                ),
            ],
        );
        assert_eq!(codes(&check(&db, project)), ["MR0129"]);
        let error = jit(&db, &Loaded::for_test(project), &Profile::dev()).err();
        assert!(
            matches!(&error, Some(BuildError::Program(d)) if codes(d) == ["MR0129"]),
            "{error:?}"
        );
    }

    /// P14 has 65,535 parts and takes 8 * 2^14 bytes. At one copy per
    /// call, floor((2^30 - 2^16) / 131,072) + 1 = 8,192 calls exceed
    /// the space for stack slots after reserving 64 KiB.
    #[test]
    fn aggregate_reads_that_overflow_the_frame_report_one_error_at_the_body() {
        let db = TestDb::new();
        let mut text = mora_hir::test_support::doubling_constants(14);
        text.push_str("F(p: P14): int => 1;\nMain(): int {\n");
        text.push_str(&"    F(C14);\n".repeat(8_192));
        text.push_str("    return 0;\n}\n");
        let project = program(&db, &text);
        assert_eq!(check(&db, project), []);
        let error = jit(&db, &Loaded::for_test(project), &Profile::dev()).err();
        let message = "the stack frame of `UsersApi.Main` would take more than 2^30 bytes";
        assert!(
            matches!(&error, Some(BuildError::Program(found))
                if codes(found) == ["MR0156"]
                    && found[0].message == message
                    && &text[std::ops::Range::<usize>::from(found[0].primary.span.range)] == "Main"),
            "{error:?}"
        );
    }

    #[test]
    fn a_frame_too_large_is_the_program_s_error() {
        let db = TestDb::new();
        let project = program(&db, &format!("{}var t: S28;\nreturn 0;\n", doubling(28)));
        let error = jit(&db, &Loaded::for_test(project), &Profile::dev()).err();
        assert!(
            matches!(&error, Some(BuildError::Program(d)) if codes(d) == ["MR0156"]),
            "{error:?}"
        );
    }

    #[test]
    fn a_coff_executable_ends_in_exe() {
        use mora_target::ObjectFormat;
        assert_eq!(
            Artifact::Executable(ObjectFormat::Coff).file_name("users-api"),
            "users-api.exe"
        );
        for format in [ObjectFormat::Elf, ObjectFormat::Macho, ObjectFormat::Wasm] {
            assert_eq!(
                Artifact::Executable(format).file_name("users-api"),
                "users-api",
                "{format:?}"
            );
        }
    }

    /// The messages of the `MR0508` diagnostics among `diagnostics`.
    fn waiting_messages(diagnostics: &[Diagnostic]) -> Vec<String> {
        diagnostics
            .iter()
            .filter(|d| d.code == mora_diag::codes::MR0508)
            .map(|d| d.message.clone())
            .collect()
    }

    /// A function whose array parameter waits for M2.3, called from the
    /// top-level statements.
    const ARRAY_PARAMETER: &str = "F(xs: int[]): int => 1;\nlet n = F(new int[2]);\nreturn 0;\n";

    #[test]
    fn an_array_parameter_names_m2_3() {
        let db = TestDb::new();
        let project = program(&db, ARRAY_PARAMETER);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            jit(&db, &Loaded::for_test(project), &Profile::dev()).err()
        }));
        assert!(
            matches!(&error, Ok(Some(BuildError::Program(d)))
                if codes(d) == ["MR0508"] && d[0].message.contains("not lowered until M2.3")),
            "not the program's error: {error:?}"
        );
    }

    #[test]
    fn check_reports_a_reached_waiting_body() {
        let db = TestDb::new();
        let project = program(&db, ARRAY_PARAMETER);
        let found = check(&db, project);
        assert_eq!(codes(&found), ["MR0508"]);
        assert!(waiting_messages(&found)[0].contains("M2.3"), "{found:?}");
    }

    #[test]
    fn each_reached_waiting_body_is_reported_once() {
        let db = TestDb::new();
        let project = program(
            &db,
            "A(): int {\n    let xs = new int[2];\n    return 1;\n}\n\
             B(): int {\n    let f = (x: int) => x;\n    return 2;\n}\n\
             let n = A() + A() + B();\nreturn 0;\n",
        );
        let found = check(&db, project);
        assert_eq!(codes(&found), ["MR0508", "MR0508"]);
        let messages = waiting_messages(&found);
        assert!(messages[0].contains("M2.3"), "{messages:?}");
        assert!(messages[1].contains("M2.11"), "{messages:?}");
    }

    #[test]
    fn waiting_top_level_statements_are_reported_at_the_first_statement() {
        let db = TestDb::new();
        let text = "// start\nlet first = 1;\nlet xs = new int[3];\nreturn 0;\n";
        let project = program(&db, text);
        let found = check(&db, project);
        assert_eq!(codes(&found), ["MR0508"]);
        let range = std::ops::Range::<usize>::from(found[0].primary.span.range);
        assert_eq!(&text[range], "let first = 1;");
    }

    #[test]
    fn an_unreached_waiting_body_builds() {
        let db = TestDb::new();
        let project = program(&db, "F(xs: int[]): int => 1;\nreturn 3;\n");
        assert_eq!(codes(&check(&db, project)), Vec::<String>::new());
        let jit =
            jit(&db, &Loaded::for_test(project), &Profile::dev()).expect("the program builds");
        assert_eq!(jit.run_main(), 3);
    }

    #[test]
    fn an_entry_point_with_arguments_names_m2_3() {
        let db = TestDb::new();
        let project = program(&db, "Main(args: string[]): int {\n    return 0;\n}\n");
        let found = check(&db, project);
        assert_eq!(codes(&found), ["MR0508"]);
        assert!(waiting_messages(&found)[0].contains("M2.3"), "{found:?}");
    }

    #[test]
    fn an_entry_point_returning_a_result_names_the_milestone_of_its_row() {
        let db = TestDb::new();
        let project = program(&db, "Main(): Result<(), int> {\n    return Ok(());\n}\n");
        let found = check(&db, project);
        assert_eq!(codes(&found), ["MR0508"]);
        let row = mora_hir::LIBRARY
            .iter()
            .find(|row| row.path == "Std.Result")
            .expect("a row for `Std.Result`");
        // Code generation's exit code of a `Result` comes with the same
        // milestone as the row.
        assert_eq!(row.milestone, mora_mir::RESULTS);
        let milestone = row.milestone.to_string();
        assert!(
            waiting_messages(&found)[0].contains(&milestone),
            "{milestone} in {found:?}"
        );
    }

    #[test]
    #[should_panic(expected = "invalid MIR: a read without a constant value")]
    fn a_read_without_a_constant_value_is_an_internal_error() {
        use mora_codegen::BodyKey;
        use mora_hir::BodyOwner;
        use mora_hir::test_support::source_text;
        use mora_mir::Mir;
        use salsa::Setter;

        struct Stale(Mir);

        impl BodySource for Stale {
            fn body<'a>(&'a self, _: &'a dyn Db, _: BodyKey) -> Result<&'a Mir, Waiting> {
                Ok(&self.0)
            }
        }

        let mut db = TestDb::isolated();
        let project = program(&db, "const P: (int, int) = (1, 2);\nlet p = P;\n");
        let file = project.files(&db)[0];
        let stale = Stale(mora_mir::mir(&db, project, file, BodyOwner::TopLevel).clone());
        file.set_text(&mut db).to(source_text("return 0;\n"));
        let program = Program::collect(&db, project, &stale).unwrap();
        Cranelift.jit(&program, &Profile::dev().settings).unwrap();
    }

    #[test]
    fn a_build_collects_the_program_once() {
        let db = TestDb::isolated();
        let project = program(&db, "F(): int => 1;\nreturn F();\n");
        db.take_executed();
        let jit =
            jit(&db, &Loaded::for_test(project), &Profile::dev()).expect("the program builds");
        assert_eq!(jit.run_main(), 1);
        let lowered: Vec<String> = db
            .take_executed()
            .into_iter()
            .filter(|query| query.starts_with("mir("))
            .collect();
        let mut distinct = lowered.clone();
        distinct.sort();
        distinct.dedup();
        assert!(lowered.len() >= 2, "{lowered:?}");
        assert_eq!(lowered.len(), distinct.len(), "{lowered:?}");
    }

    /// `name` bound to `project`, as a dependency.
    fn on(name: &str, project: Project) -> Dependency {
        Dependency {
            name: name.to_owned(),
            project,
        }
    }

    /// The library `util`, whose field initializer `P.X` calls a function,
    /// which constant evaluation cannot run (`MR0460`).
    fn util(db: &TestDb) -> Project {
        db.project(
            "util",
            ProjectKind::Lib,
            &[(
                "src/Lib.mr",
                "public Zero(): int => 0;\npublic struct P {\n    public X: int = Zero();\n}\n",
            )],
            Vec::new(),
        )
    }

    /// A library named `name` on `util` whose constant creates a `P` at
    /// compile time, which runs the initializer of `P.X`.
    fn runs_the_initializer(db: &TestDb, name: &str, util: Project) -> Project {
        let file = format!("src/{}.mr", name.to_uppercase());
        db.project(
            name,
            ProjectKind::Lib,
            &[(&file, "public const D: Util.P = new Util.P {};\n")],
            vec![on("Util", util)],
        )
    }

    /// An app of `text` that depends on `dependencies` and the standard
    /// library.
    fn app_on(db: &TestDb, text: &str, mut dependencies: Vec<Dependency>) -> Project {
        dependencies.push(std(db));
        db.project(
            "users-api",
            ProjectKind::App,
            &[("src/Program.mr", text)],
            dependencies,
        )
    }

    #[test]
    fn siblings_that_run_one_initializer_report_it_once() {
        // `middle` and `top` both run the initializer of `util`'s `P.X`,
        // and neither depends on the other, so each reports it; the app
        // that depends on both reports it once.
        let db = TestDb::new();
        let util = util(&db);
        let middle = runs_the_initializer(&db, "middle", util);
        let top = runs_the_initializer(&db, "top", util);
        assert_eq!(codes(&check(&db, middle)), ["MR0460"]);
        assert_eq!(check(&db, middle), check(&db, top));
        let app = app_on(
            &db,
            "return 0;\n",
            vec![on("Middle", middle), on("Top", top)],
        );
        let found = check(&db, app);
        assert_eq!(codes(&found), ["MR0460"]);
        let lib = util.files(&db)[0].id(&db);
        assert_eq!(found[0].primary.span.file, lib, "{found:?}");
        let error = jit(&db, &Loaded::for_test(app), &Profile::dev()).err();
        assert!(
            matches!(&error, Some(BuildError::Program(d)) if *d == found),
            "{error:?}"
        );
    }

    #[test]
    fn distinct_diagnostics_are_all_kept() {
        // One message at two places is two diagnostics.
        let db = TestDb::new();
        let broken = |name: &str| {
            let file = format!("src/{}.mr", name.to_uppercase());
            db.project(
                name,
                ProjectKind::Lib,
                &[(&file, "public F(a: Missing) {}\n")],
                Vec::new(),
            )
        };
        let middle = broken("middle");
        let top = broken("top");
        let app = app_on(
            &db,
            "let x: int = \"one\";\nreturn 0;\n",
            vec![on("Middle", middle), on("Top", top)],
        );
        let found = check(&db, app);
        assert_eq!(codes(&found), ["MR0203", "MR0127", "MR0127"], "{found:?}");
        assert_eq!(found[1].message, found[2].message);
        assert_ne!(found[1], found[2]);
    }

    #[test]
    fn order_is_first_report() {
        // The project first, then its dependencies depth first: `middle`,
        // `util`, `side`, `top`. The report of `top` that equals the one of
        // `middle` is dropped, and the one of `middle` keeps its place
        // before the error of `side`.
        let db = TestDb::new();
        let util = util(&db);
        let middle = runs_the_initializer(&db, "middle", util);
        let side = db.project(
            "side",
            ProjectKind::Lib,
            &[("src/Side.mr", "public F(a: Missing) {}\n")],
            Vec::new(),
        );
        let top = runs_the_initializer(&db, "top", util);
        let app = app_on(
            &db,
            "let x: int = \"one\";\nreturn 0;\n",
            vec![on("Middle", middle), on("Side", side), on("Top", top)],
        );
        let found = check(&db, app);
        assert_eq!(codes(&found), ["MR0203", "MR0460", "MR0127"], "{found:?}");
    }

    #[test]
    fn a_failure_of_code_generation_without_a_diagnostic_is_internal() {
        let error =
            BuildError::from_codegen(Vec::new(), CodegenError::Cranelift("backend fault".into()));
        assert!(
            matches!(
                &error,
                BuildError::Internal(CodegenError::Cranelift(message)) if message == "backend fault"
            ),
            "{error:?}"
        );
    }
}
