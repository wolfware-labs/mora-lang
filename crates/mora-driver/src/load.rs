//! Loading a project into the driver's database: the text of each of its
//! files, checked once before anything lexes it (§3.1), its root namespace
//! (§17.2, §4.4), and the standard library as its dependency `Std`.

use std::borrow::Cow;

use mora_diag::{Diagnostic, Label, codes};
use mora_pkg::Manifest;
use mora_span::{Project, ProjectKind, SourceFile, SourceText, Span};

use crate::Database;

/// A project as its manifest (§17.2) and its source tree (§17.3) give it,
/// before [`load()`] checks it.
#[derive(Clone, Debug)]
pub struct ProjectInput {
    /// The `[project] name`.
    pub name: String,
    /// The `[project] namespace`, `None` when the manifest leaves the root
    /// namespace to its default, the name in PascalCase.
    pub namespace: Option<String>,
    /// The `[project] kind`.
    pub kind: ProjectKind,
    /// The `[project] entry`, relative to the project folder.
    pub entry: String,
    /// The source files, in the order their ids follow.
    pub files: Vec<ProjectFile>,
    /// Where the manifest writes the name, which a diagnostic about the
    /// default namespace points at; `None` when no manifest was read.
    pub name_span: Option<Span>,
    /// Where the manifest writes the namespace; `None` when it does not.
    pub namespace_span: Option<Span>,
}

impl ProjectInput {
    /// The inputs of a project with a parsed manifest.
    pub fn from_manifest(manifest: &Manifest, files: Vec<ProjectFile>) -> Self {
        Self {
            name: manifest.name.clone(),
            namespace: manifest.namespace.clone(),
            kind: manifest.kind,
            entry: manifest.entry.clone(),
            files,
            name_span: Some(manifest.name_span),
            namespace_span: manifest.namespace_span,
        }
    }
}

/// A source file of a [`ProjectInput`], as read from disk.
#[derive(Clone, Debug)]
pub struct ProjectFile {
    /// The path relative to the project folder, such as `src/Program.mr`.
    pub path: String,
    /// The path its diagnostics show.
    pub shown: String,
    /// Its bytes, not checked yet.
    pub bytes: Vec<u8>,
}

/// A project [`load()`] loaded, and what it reported about it that does
/// not stop the passes after it.
#[derive(Debug)]
pub struct Loaded {
    project: Project,
    diagnostics: Vec<Diagnostic>,
}

impl Loaded {
    /// The project, with its files and its dependency `Std`.
    pub fn project(&self) -> Project {
        self.project
    }

    /// What loading reported, including `MR0503` for a root namespace
    /// at or under `Std`. The passes still check the project.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    #[cfg(test)]
    pub(crate) fn for_test(project: Project) -> Self {
        Self {
            project,
            diagnostics: Vec::new(),
        }
    }
}

/// Loads `input` into `db` as a project whose dependency `Std` is the
/// standard library of `db` (§4.4).
///
/// Each file takes the next id of `db`, in the order of `input.files`, so
/// a project's ids follow the standard library's. Its bytes become a
/// [`SourceText`] once, before anything lexes them (§3.1).
///
/// The root namespace is kept in Unicode normalization form C, as code
/// names compare (§3.1).
///
/// A root namespace that is `Std` or starts with `Std.` is `MR0503`, in
/// [`Loaded::diagnostics`]: the project still loads, so that the passes
/// after it check it with that namespace.
///
/// # Errors
///
/// Every problem of the project at once, when one leaves nothing to check:
/// first `MR0504` when the `namespace` is not identifiers joined by `.`, or
/// when it is not written and the name in PascalCase is not an identifier,
/// or else `MR0503` as above; then for each file whose bytes are not a
/// source text, `MR0001` or `MR0003` ([`mora_syntax::text_diagnostic`]),
/// shown under its path with no text. A diagnostic about the namespace
/// points at the `namespace` value, or at the `name` value when the
/// namespace is the default; without that span it points at the start of
/// the entry file, or of the first file when none is the entry. A project
/// with neither has nowhere to point, and its `Std` namespace is not
/// reported.
///
/// # Panics
///
/// As [`Database::file`]; and for a project with no file and no span whose
/// namespace, written or the default, is not one, which only a caller that
/// read no manifest can make.
pub fn load(db: &mut Database, input: ProjectInput) -> Result<Loaded, Vec<Diagnostic>> {
    let ProjectInput {
        name,
        namespace,
        kind,
        entry,
        files,
        name_span,
        namespace_span,
    } = input;
    let files = load_files(db, files, &entry);
    let written = match namespace {
        Some(value) => Some(Written {
            value,
            span: namespace_span,
        }),
        None => mora_hir::pascal_case(&name).map(|value| Written {
            value,
            span: name_span,
        }),
    };
    let mut diagnostics = Vec::new();
    // `None` when there is no namespace to check the project with.
    let namespace = match written {
        Some(written) => match not_a_namespace(&written, files.start) {
            Some(diagnostic) => {
                diagnostics.push(diagnostic);
                None
            }
            None => {
                diagnostics.extend(under_std(&written, files.start));
                Some(mora_syntax::lexer::ident_name(&written.value).into_owned())
            }
        },
        None => {
            diagnostics.push(no_default_namespace(&name, name_span, files.start));
            None
        }
    };
    let text_refused = !files.errors.is_empty();
    diagnostics.extend(files.errors);
    match namespace {
        Some(namespace) if !text_refused => Ok(Loaded {
            project: Project::new(
                db,
                name,
                files.inputs,
                namespace,
                kind,
                entry,
                db.unlisted().to_vec(),
                false,
            ),
            diagnostics,
        }),
        _ => Err(diagnostics),
    }
}

/// The files of a project, loaded into a database.
struct LoadedFiles {
    /// The inputs of the files whose bytes are a source text.
    inputs: Vec<SourceFile>,
    /// `MR0001` or `MR0003` for each file whose bytes are not.
    errors: Vec<Diagnostic>,
    /// The start of the entry file, or of the first file when none is the
    /// entry; `None` for a project with no file.
    start: Option<Span>,
}

/// Loads `files` into `db`, each under the next id, with `entry` the path
/// of the entry file.
fn load_files(db: &mut Database, files: Vec<ProjectFile>, entry: &str) -> LoadedFiles {
    let mut loaded = LoadedFiles {
        inputs: Vec::new(),
        errors: Vec::new(),
        start: None,
    };
    let mut first = None;
    let mut entry_id = None;
    for file in files {
        let is_entry = file.path == entry;
        let id = match SourceText::from_bytes(file.bytes) {
            Ok(text) => {
                let input = db.file(file.path, file.shown, text);
                loaded.inputs.push(input);
                input.id(db)
            }
            Err(error) => {
                let id = db.rejected_file(file.shown);
                loaded.errors.push(mora_syntax::text_diagnostic(id, error));
                id
            }
        };
        first.get_or_insert(id);
        if is_entry {
            entry_id.get_or_insert(id);
        }
    }
    loaded.start = entry_id.or(first).map(Span::file_start);
    loaded
}

/// A root namespace and where the manifest writes it: the `namespace`
/// value, or the `name` value for the default.
struct Written {
    value: String,
    span: Option<Span>,
}

/// `MR0504` when `written` is not identifiers joined by `.` (§17.2), at
/// `written`'s span, or else at `start`; `None` when it is.
///
/// # Panics
///
/// When it is not and there is nowhere to point, as [`load()`] says.
fn not_a_namespace(written: &Written, start: Option<Span>) -> Option<Diagnostic> {
    let namespace = &written.value;
    let part = namespace
        .split('.')
        .find(|part| !mora_hir::is_identifier(part))?;
    let label = if part.is_empty() {
        "an empty part between dots".to_owned()
    } else {
        format!("`{}` is not an identifier", shortened(part))
    };
    let Some(label) = place(written.span, label, start) else {
        panic!("`{namespace}` is not a namespace, and no file or span to say so");
    };
    Some(
        Diagnostic::error(
            codes::MR0504,
            format!("`{}` is not a namespace", shortened(namespace)),
            label,
        )
        .with_note("a namespace is identifiers joined by `.`, such as `Acme.Users`"),
    )
}

/// The most bytes of a manifest value a message quotes.
const QUOTED_MAX: usize = 64;

/// `value` as a message quotes it: whole when it is at most [`QUOTED_MAX`]
/// bytes, else its first bytes, cut on a character boundary, and `…`.
fn shortened(value: &str) -> Cow<'_, str> {
    if value.len() <= QUOTED_MAX {
        return Cow::Borrowed(value);
    }
    let end = value.floor_char_boundary(QUOTED_MAX);
    Cow::Owned(format!("{}\u{2026}", &value[..end]))
}

/// `MR0503` when the namespace `written` is `Std` or under it (§4.4), at
/// `written`'s span, or else at `start`; `None` when it is not, or when
/// there is nowhere to point.
fn under_std(written: &Written, start: Option<Span>) -> Option<Diagnostic> {
    let namespace = &written.value;
    if namespace.split('.').next() != Some(mora_hir::STD) {
        return None;
    }
    Some(
        Diagnostic::error(
            codes::MR0503,
            format!(
                "the root namespace `{}` belongs to the standard library",
                shortened(namespace)
            ),
            place(written.span, "reserved for the standard library", start)?,
        )
        .with_note(
            "rename the project or set `[project] namespace` to a name whose first segment is not `Std`",
        ),
    )
}

/// `MR0504` for the project name `name`, whose PascalCase form, the
/// default namespace, is not an identifier: at `span`, where the manifest
/// writes the name, or else at `start`.
///
/// # Panics
///
/// When there is neither, as [`load()`] says.
fn no_default_namespace(name: &str, span: Option<Span>, start: Option<Span>) -> Diagnostic {
    let Some(label) = place(span, "its PascalCase form is not an identifier", start) else {
        panic!("the project name `{name}` gives no namespace, and no file or span to say so");
    };
    Diagnostic::error(
        codes::MR0504,
        format!("the project name `{}` gives no namespace", shortened(name)),
        label,
    )
    .with_note("set `[project] namespace` to identifiers joined by `.`, such as `Acme.Users`")
}

/// The label of a diagnostic about the manifest: `text` at `span`, the
/// value the manifest writes, or without it at `start`, the start of the
/// project's entry file; `None` when there is neither.
fn place(span: Option<Span>, text: impl Into<String>, start: Option<Span>) -> Option<Label> {
    match span {
        Some(span) => Some(Label::new(span, text)),
        None => start.map(|start| Label::new(start, "in this project")),
    }
}

#[cfg(test)]
mod tests {
    use mora_diag::{Diagnostic, Sources};
    use mora_hir::test_support::{codes, messages};
    use mora_span::{FileId, Span, TextRange, TextSize};
    use mora_std::FILES;

    use super::*;
    use crate::check;

    /// The id of the first file a database adds after the standard
    /// library's.
    fn first_id() -> u32 {
        u32::try_from(FILES.len()).unwrap()
    }

    /// A span in `mora.toml`, which the manifest's values point at.
    fn at(start: u32, end: u32) -> Span {
        Span::new(
            FileId::new(9_999),
            TextRange::new(TextSize::new(start), TextSize::new(end)),
        )
    }

    /// The span of the `name` value.
    const NAME: (u32, u32) = (17, 28);

    /// The span of the `namespace` value.
    const NAMESPACE: (u32, u32) = (41, 50);

    /// An app named `name` with the namespace `namespace`, the spans of
    /// both, and `files` as path and bytes, shown under their path.
    fn input(name: &str, namespace: Option<&str>, files: &[(&str, &[u8])]) -> ProjectInput {
        ProjectInput {
            name: name.to_owned(),
            namespace: namespace.map(str::to_owned),
            kind: ProjectKind::App,
            entry: "src/Program.mr".to_owned(),
            files: files
                .iter()
                .map(|&(path, bytes)| ProjectFile {
                    path: path.to_owned(),
                    shown: path.to_owned(),
                    bytes: bytes.to_vec(),
                })
                .collect(),
            name_span: Some(at(NAME.0, NAME.1)),
            namespace_span: namespace.map(|_| at(NAMESPACE.0, NAMESPACE.1)),
        }
    }

    /// `input` with one entry file that returns 0.
    fn program(name: &str, namespace: Option<&str>) -> ProjectInput {
        input(name, namespace, &[("src/Program.mr", b"return 0;\n")])
    }

    /// What loading `input` into a fresh shared database reports when the
    /// project loads.
    fn loaded(input: ProjectInput) -> Vec<Diagnostic> {
        load(&mut Database::shared(), input)
            .expect("the project did not load")
            .diagnostics()
            .to_vec()
    }

    /// What loading `input` into a fresh shared database reports when the
    /// project does not load.
    fn refused(input: ProjectInput) -> Vec<Diagnostic> {
        load(&mut Database::shared(), input).expect_err("the project loaded")
    }

    #[test]
    fn load_binds_std_and_defaults_the_namespace() {
        for mut db in [Database::new(), Database::shared()] {
            let text = b"Console.WriteLine(1);\nreturn 0;\n";
            let found = input("users-api", None, &[("src/Program.mr", text)]);
            let loaded = load(&mut db, found).expect("the project loads");
            assert!(loaded.diagnostics().is_empty());
            let project = loaded.project();
            assert_eq!(project.name(&db), "users-api");
            assert_eq!(project.root_namespace(&db), "UsersApi");
            assert_eq!(project.kind(&db), ProjectKind::App);
            assert_eq!(project.entry(&db), "src/Program.mr");
            assert!(!project.is_std(&db));
            let dependencies = project.dependencies(&db);
            assert_eq!(dependencies.len(), 1);
            assert_eq!(dependencies[0].name, mora_hir::STD);
            assert!(dependencies[0].project.is_std(&db));
            let found = crate::on_compiler_stack(move || codes(&check(&db, project))).unwrap();
            assert_eq!(found, Vec::<String>::new());
        }
    }

    #[test]
    fn an_explicit_namespace_is_the_root_namespace() {
        for namespace in ["UsersApi", "Acme.Users", "A.B.C"] {
            let mut db = Database::shared();
            let project = load(&mut db, program("users-api", Some(namespace)))
                .unwrap()
                .project();
            assert_eq!(project.root_namespace(&db), namespace);
        }
    }

    #[test]
    fn a_namespace_not_in_nfc_is_the_root_namespace_in_nfc() {
        // `Cafe` and a combining acute accent, which code names as `Caf\u{e9}`.
        let mut db = Database::shared();
        let files: &[(&str, &[u8])] = &[
            (
                "src/Program.mr",
                "using Caf\u{e9}.Store;\nConsole.WriteLine(Caf\u{e9}.Store.One());\nreturn 0;\n"
                    .as_bytes(),
            ),
            ("src/Store/One.mr", b"public One(): int => 1;\n"),
        ];
        let found = input("users-api", Some("Cafe\u{301}"), files);
        let loaded = load(&mut db, found).expect("the project loads");
        let project = loaded.project();
        assert_eq!(project.root_namespace(&db), "Caf\u{e9}");
        let found = crate::on_compiler_stack(move || codes(&check(&db, project))).unwrap();
        assert_eq!(found, Vec::<String>::new());
    }

    #[test]
    fn a_name_without_a_namespace_is_mr0504() {
        for name in ["2d", "3-in-1"] {
            let found = refused(program(name, None));
            assert_eq!(codes(&found), ["MR0504"], "{name}");
            assert_eq!(
                messages(&found),
                [format!("the project name `{name}` gives no namespace")]
            );
            assert_eq!(found[0].primary.span, at(NAME.0, NAME.1));
            assert_eq!(
                found[0].primary.message.as_deref(),
                Some("its PascalCase form is not an identifier"),
                "{name}"
            );
            let note = found[0].note.as_deref().unwrap_or_default();
            assert!(note.contains("[project] namespace"), "{note}");
        }
    }

    #[test]
    fn canonically_equivalent_project_names_give_one_default_namespace_after_casing() {
        for name in ["\u{3b1}\u{345}", "\u{1fb3}"] {
            let mut db = Database::shared();
            let loaded = load(&mut db, program(name, None)).unwrap();
            assert!(loaded.diagnostics().is_empty());
            assert_eq!(loaded.project().name(&db), name);
            assert_eq!(loaded.project().root_namespace(&db), "\u{391}\u{399}");
        }
    }

    #[test]
    fn a_long_project_name_without_a_namespace_is_quoted_cut() {
        let kept = format!("2{}", "\u{e9}".repeat(31));
        let long = format!("{kept}{}", "\u{e9}".repeat(9));
        let found = refused(program(&long, None));
        assert_eq!(codes(&found), ["MR0504"]);
        assert_eq!(found[0].primary.span, at(NAME.0, NAME.1));
        assert_eq!(
            messages(&found),
            [format!(
                "the project name `{kept}\u{2026}` gives no namespace"
            )]
        );

        let edge = format!("{kept}a");
        let found = refused(program(&edge, None));
        assert_eq!(
            messages(&found),
            [format!("the project name `{edge}` gives no namespace")]
        );
    }

    #[test]
    fn a_namespace_that_is_not_identifiers_joined_by_dots_is_mr0504() {
        let empty = "an empty part between dots";
        for (namespace, label) in [
            ("", empty),
            ("a..b", empty),
            (".a", empty),
            ("a.", empty),
            ("class", "`class` is not an identifier"),
            ("Users Api", "`Users Api` is not an identifier"),
            ("2d", "`2d` is not an identifier"),
            ("Acme.class", "`class` is not an identifier"),
            ("Acme-Users", "`Acme-Users` is not an identifier"),
        ] {
            let found = refused(program("users-api", Some(namespace)));
            assert_eq!(codes(&found), ["MR0504"], "{namespace:?}");
            assert_eq!(
                messages(&found),
                [format!("`{namespace}` is not a namespace")],
            );
            assert_eq!(found[0].primary.span, at(NAMESPACE.0, NAMESPACE.1));
            assert_eq!(
                found[0].primary.message.as_deref(),
                Some(label),
                "{namespace:?}"
            );
        }
    }

    #[test]
    fn a_long_bad_namespace_is_quoted_cut() {
        // 83 bytes: offset 64 falls inside an `\u{e9}`, so the cut is at 63.
        let long = format!("a{}..", "\u{e9}".repeat(40));
        let found = refused(program("users-api", Some(&long)));
        let kept = format!("a{}", "\u{e9}".repeat(31));
        assert_eq!(
            messages(&found),
            [format!("`{kept}\u{2026}` is not a namespace")]
        );
        // A bad part is cut the same way in the label.
        let long = "\u{e9}".repeat(50) + " x";
        let found = refused(program("users-api", Some(&long)));
        let kept = "\u{e9}".repeat(32);
        assert_eq!(
            found[0].primary.message.as_deref(),
            Some(format!("`{kept}\u{2026}` is not an identifier").as_str())
        );
        // One of 64 bytes is quoted whole.
        let edge = format!("{}..", "a".repeat(62));
        let found = refused(program("users-api", Some(&edge)));
        assert_eq!(messages(&found), [format!("`{edge}` is not a namespace")]);
    }

    #[test]
    fn a_std_namespace_is_mr0503_at_the_namespace_span() {
        for namespace in ["Std", "Std.Collections", "Std.X.Y"] {
            let found = loaded(program("users-api", Some(namespace)));
            assert_eq!(codes(&found), ["MR0503"], "{namespace}");
            assert_eq!(
                messages(&found),
                [format!(
                    "the root namespace `{namespace}` belongs to the standard library"
                )],
            );
            assert_eq!(found[0].primary.span, at(NAMESPACE.0, NAMESPACE.1));
            assert_eq!(
                found[0].primary.message.as_deref(),
                Some("reserved for the standard library")
            );
        }
    }

    #[test]
    fn a_long_std_namespace_is_quoted_cut() {
        let long = format!("Std.{}", "A".repeat(80));
        let found = loaded(program("users-api", Some(&long)));
        assert_eq!(
            messages(&found),
            [format!(
                "the root namespace `{}\u{2026}` belongs to the standard library",
                &long[..64]
            )],
        );
    }

    #[test]
    fn a_std_default_namespace_is_mr0503_at_the_name_span() {
        let found = loaded(program("std", None));
        assert_eq!(codes(&found), ["MR0503"]);
        assert_eq!(
            messages(&found),
            ["the root namespace `Std` belongs to the standard library"]
        );
        assert_eq!(found[0].primary.span, at(NAME.0, NAME.1));
    }

    #[test]
    fn the_check_goes_on_after_mr0503() {
        let mut db = Database::shared();
        let text = b"let x: int = \"one\";\nreturn 0;\n";
        let found = input("users-api", Some("Std"), &[("src/Program.mr", text)]);
        let loaded = load(&mut db, found).expect("MR0503 does not stop loading");
        assert_eq!(codes(loaded.diagnostics()), ["MR0503"]);
        crate::on_compiler_stack(move || {
            assert_eq!(codes(&check(&db, loaded.project())), ["MR0203"]);
            let expected = ["MR0503", "MR0203"];
            assert_eq!(codes(&crate::check_loaded(&db, &loaded, None)), expected);
            let error = crate::jit(&db, &loaded, &crate::Profile::dev()).err();
            let Some(crate::BuildError::Program(diagnostics)) = error else {
                panic!("{error:?}");
            };
            assert_eq!(codes(&diagnostics), expected);
        })
        .unwrap();
    }

    #[test]
    fn std_like_namespaces_are_accepted() {
        for namespace in [
            "StdLib",
            "Standard",
            "STD",
            "Stdx",
            "MyApp.Std",
            "\u{405}td",
        ] {
            let found = loaded(program("users-api", Some(namespace)));
            assert_eq!(codes(&found), Vec::<String>::new(), "{namespace}");
        }
    }

    #[test]
    fn without_spans_mr0503_points_at_the_entry_file() {
        let mut found = input(
            "users-api",
            Some("Std"),
            &[("src/Other.mr", b""), ("src/Program.mr", b"return 0;\n")],
        );
        found.name_span = None;
        found.namespace_span = None;
        let found = loaded(found);
        assert_eq!(codes(&found), ["MR0503"]);
        let entry = FileId::new(first_id() + 1);
        assert_eq!(
            found[0].primary.span,
            Span::new(entry, TextRange::empty(TextSize::new(0)))
        );
    }

    #[test]
    fn without_spans_mr0504_points_at_the_first_file_when_no_file_is_the_entry() {
        let mut found = input("2d", None, &[("src/A.mr", b""), ("src/B.mr", b"")]);
        found.name_span = None;
        let found = refused(found);
        assert_eq!(codes(&found), ["MR0504"]);
        let first = FileId::new(first_id());
        assert_eq!(
            found[0].primary.span,
            Span::new(first, TextRange::empty(TextSize::new(0)))
        );
    }

    #[test]
    fn without_spans_or_files_a_std_namespace_has_nowhere_to_point() {
        let mut found = input("users-api", Some("Std"), &[]);
        found.kind = ProjectKind::Lib;
        found.name_span = None;
        found.namespace_span = None;
        assert_eq!(loaded(found), Vec::new());
    }

    #[test]
    #[should_panic(expected = "gives no namespace, and no file or span to say so")]
    fn a_name_without_a_namespace_and_nowhere_to_say_so_panics() {
        let mut found = input("2d", None, &[]);
        found.kind = ProjectKind::Lib;
        found.name_span = None;
        let _ = load(&mut Database::shared(), found);
    }

    #[test]
    #[should_panic(expected = "is not a namespace, and no file or span to say so")]
    fn a_bad_namespace_with_nowhere_to_say_so_panics_instead_of_loading() {
        let mut found = input("users-api", Some("Acme..Users"), &[]);
        found.kind = ProjectKind::Lib;
        found.namespace_span = None;
        let _ = load(&mut Database::shared(), found);
    }

    #[test]
    fn files_follow_std_ids() {
        let mut db = Database::shared();
        let mut found = input(
            "users-api",
            None,
            &[("src/Program.mr", b"return 0;\n"), ("src/Store/A.mr", b"")],
        );
        found.files[0].shown = "tests/ui/a.mr".to_owned();
        let project = load(&mut db, found).unwrap().project();
        let ids: Vec<FileId> = project.files(&db).iter().map(|file| file.id(&db)).collect();
        assert_eq!(ids, [FileId::new(first_id()), FileId::new(first_id() + 1)]);
        let paths: Vec<&str> = project
            .files(&db)
            .iter()
            .map(|f| f.path(&db).as_str())
            .collect();
        assert_eq!(paths, ["src/Program.mr", "src/Store/A.mr"]);
        assert_eq!(db.path(ids[0]), "tests/ui/a.mr");
        assert_eq!(db.text(ids[0]), "return 0;\n");
        assert_eq!(db.path(ids[1]), "src/Store/A.mr");
    }

    #[test]
    fn a_file_that_is_not_utf8_is_mr0001_before_lexing() {
        let mut db = Database::shared();
        let found = input(
            "users-api",
            None,
            &[
                ("src/Program.mr", b"return 0;\n"),
                ("src/Bad.mr", b"F() {}\n\xff\n"),
            ],
        );
        let found = load(&mut db, found).expect_err("a file that is not UTF-8 loaded");
        assert_eq!(codes(&found), ["MR0001"]);
        let bad = FileId::new(first_id() + 1);
        assert_eq!(
            found[0].primary.span,
            Span::new(bad, TextRange::empty(TextSize::new(0)))
        );
        let message = &found[0].message;
        assert!(message.contains("offset 7"), "{message}");
        // The file is shown under its path, with no source line.
        assert_eq!(db.path(bad), "src/Bad.mr");
        assert_eq!(db.text(bad), "");
    }

    #[test]
    fn every_problem_of_loading_is_reported_at_once() {
        let found = refused(input(
            "users-api",
            Some("Std"),
            &[("src/Program.mr", b"\xff"), ("src/Bad.mr", b"\xc3")],
        ));
        assert_eq!(codes(&found), ["MR0503", "MR0001", "MR0001"]);
    }
}
