//! A database and helpers for tests, shared with the crates above this one
//! through the `test-support` feature.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use mora_diag::Diagnostic;
use mora_span::{Dependency, FileId, LineIndex, Project, ProjectKind, SourceFile, SourceText};
use mora_std::SharedStd;

use crate::library::LibraryRowId;
use crate::{Construct, ItemId, Scope, Ty, Unsupported, item_tree, pascal_case};

/// A database for a test.
///
/// [`TestDb::new`] gives a database on the storage that every such
/// database of the process shares, a [`SharedStd`], where the embedded
/// standard library is loaded once: it is parsed and checked by the first
/// test that reads it, and every other test reads what that one computed.
/// A test on it cannot tell: the standard library's files are the first
/// files of the storage and a test's files come after them, as in a
/// database of its own, and its inputs are its own. What it cannot do is
/// change an input, which panics; nor count the queries a change runs,
/// which other tests run on the same storage. A test that does either
/// builds [`TestDb::isolated`].
#[salsa::db]
#[derive(Clone)]
pub struct TestDb {
    storage: salsa::Storage<Self>,
    /// The queries executed, recorded only by an isolated database.
    executed: Option<Arc<Mutex<Vec<String>>>>,
    next_file: Arc<Mutex<u32>>,
    /// The embedded standard library, built the first time [`app`] needs it.
    std: Arc<OnceLock<Project>>,
}

impl Default for TestDb {
    fn default() -> Self {
        Self::new()
    }
}

impl TestDb {
    /// An empty database on the storage that the databases of the process
    /// share, the embedded standard library loaded once (see [`TestDb`]).
    pub fn new() -> Self {
        static SHARED: OnceLock<SharedStd<TestDb>> = OnceLock::new();
        Self::on_shared(SHARED.get_or_init(Self::shared_std))
    }

    /// A storage with the embedded standard library and nothing else.
    fn shared_std() -> SharedStd<TestDb> {
        SharedStd::new(Self::on, |db, path, text| db.file(path, text))
    }

    /// A database on `shared`, with the standard library loaded.
    fn on_shared(shared: &SharedStd<TestDb>) -> Self {
        Self {
            next_file: Arc::new(Mutex::new(shared.files())),
            std: Arc::new(OnceLock::from(shared.std())),
            ..shared.db()
        }
    }

    /// An empty database around `storage`, recording no query.
    fn on(storage: salsa::Storage<Self>) -> Self {
        Self {
            storage,
            executed: None,
            next_file: Arc::default(),
            std: Arc::default(),
        }
    }

    /// An empty database with a storage of its own, which records every
    /// query execution, and whose inputs the test may change.
    pub fn isolated() -> Self {
        let executed = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&executed);
        let storage = salsa::Storage::new(Some(Box::new(move |event: salsa::Event| {
            if let salsa::EventKind::WillExecute { database_key } = event.kind {
                log.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(format!("{database_key:?}"));
            }
        })));
        Self {
            executed: Some(executed),
            ..Self::on(storage)
        }
    }

    /// The queries executed since the last call, as `name(id)`.
    ///
    /// # Panics
    ///
    /// On a shared database, where other tests run queries too.
    pub fn take_executed(&self) -> Vec<String> {
        let Some(executed) = &self.executed else {
            panic!("only an isolated database records executed queries: `TestDb::isolated()`");
        };
        std::mem::take(&mut *executed.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// A new file at `path` holding `text`.
    ///
    /// # Panics
    ///
    /// When `text` is 4 GiB or more, which no test text is.
    pub fn file(&self, path: &str, text: &str) -> SourceFile {
        let mut next = self
            .next_file
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let id = FileId::new(*next);
        *next += 1;
        SourceFile::new(self, id, path.into(), source_text(text))
    }

    /// A project named `name` of the files `files`, as path and text.
    ///
    /// # Panics
    ///
    /// When `name` is not a valid project name.
    pub fn project(
        &self,
        name: &str,
        kind: ProjectKind,
        files: &[(&str, &str)],
        dependencies: Vec<Dependency>,
    ) -> Project {
        self.new_project(name, kind, files, dependencies, false)
    }

    /// A standard library of the files `files`, as path and text: the
    /// project `std`, root namespace `Std`, that a test builds by hand in
    /// place of the embedded one.
    pub fn std_project(&self, files: &[(&str, &str)]) -> Project {
        self.new_project("std", ProjectKind::Lib, files, Vec::new(), true)
    }

    /// The standard library embedded in the toolchain, the same project each
    /// time it is asked for in this database.
    pub fn embedded_std(&self) -> Project {
        *self
            .std
            .get_or_init(|| mora_std::project(self, |path, text| self.file(path, text)))
    }

    fn new_project(
        &self,
        name: &str,
        kind: ProjectKind,
        files: &[(&str, &str)],
        dependencies: Vec<Dependency>,
        is_std: bool,
    ) -> Project {
        let Some(namespace) = pascal_case(name) else {
            panic!("not a project name: {name}");
        };
        let files = files
            .iter()
            .map(|(path, text)| self.file(path, text))
            .collect();
        Project::new(
            self,
            name.into(),
            files,
            namespace,
            kind,
            "src/Program.mr".into(),
            dependencies,
            is_std,
        )
    }
}

#[salsa::db]
impl salsa::Database for TestDb {}

#[salsa::db]
impl mora_span::Db for TestDb {}

/// An app of the files `files` whose dependency `Std` is the standard
/// library embedded in the toolchain, as every compilation has it. A test
/// that changes an input or counts the queries a change runs builds it in
/// [`TestDb::isolated`].
pub fn app(db: &TestDb, files: &[(&str, &str)]) -> Project {
    let std = Dependency {
        name: crate::STD.to_owned(),
        project: db.embedded_std(),
    };
    db.project("users-api", ProjectKind::App, files, vec![std])
}

/// The file of `project` at `path`.
///
/// # Panics
///
/// When the project has no such file.
pub fn file_named(db: &TestDb, project: Project, path: &str) -> SourceFile {
    match project.files(db).iter().find(|file| file.path(db) == path) {
        Some(file) => *file,
        None => panic!("no file at {path}"),
    }
}

/// The first item of `file` in `project` named `name`.
///
/// # Panics
///
/// When the file declares no item of that name.
pub fn item_named(db: &TestDb, project: Project, file: SourceFile, name: &str) -> ItemId {
    let (idx, _) = item_tree(db, file)
        .items()
        .find(|(_, item)| item.name == name)
        .unwrap_or_else(|| panic!("no item named {name}"));
    Scope::file(project, file).item(idx)
}

/// `Result<ok, error>` as the checker sees it until the standard library
/// declares it.
pub fn result_of(ok: Ty, error: Ty) -> Ty {
    Ty::external(library_row_id("Std.Result"), vec![ok, error])
}

/// The id of the row of [`LIBRARY`](crate::LIBRARY) of `path`.
///
/// # Panics
///
/// When the table lists no such path.
pub fn library_row_id(path: &str) -> LibraryRowId {
    LibraryRowId::named(path).unwrap_or_else(|| panic!("no row of LIBRARY at {path}"))
}

/// A type a later milestone gives meaning to, made with `construct` of
/// `parts` and naming no item.
pub fn unsupported_of(construct: Construct, parts: Vec<Ty>) -> Ty {
    Ty::Unsupported(Unsupported {
        construct,
        item: None,
        parts,
    })
}

/// The text of structs `S0` to `S{last}`: `S0` holds a `long`, and each
/// other `S{i}` two of the one before it in `A` and `B`, so `S{i}` takes
/// `8 << i` bytes.
pub fn doubling(last: usize) -> String {
    doubling_from("    public A: long;\n", last)
}

/// [`doubling`] with `fields`, whole lines, as the fields of `S0`: with none,
/// every struct is empty, and `S{last}` holds `2^last` of `S0` down its
/// fields.
pub fn doubling_from(fields: &str, last: usize) -> String {
    // Writing to a `String` cannot fail.
    let mut text = format!("struct S0 {{\n{fields}}}\n");
    for i in 1..=last {
        let before = i - 1;
        let _ = writeln!(
            text,
            "struct S{i} {{\n    public A: S{before};\n    public B: S{before};\n}}"
        );
    }
    text
}

/// Each struct after P0 holds two copies of the preceding constant.
pub fn doubling_constants(last: usize) -> String {
    let mut text = String::from(
        "struct P0 {\n    public A: int;\n    public B: int;\n}\n\
         const C0: P0 = new P0 { A = 1, B = 2 };\n",
    );
    for n in 1..=last {
        let prev = n - 1;
        let _ = writeln!(
            text,
            "struct P{n} {{\n    public A: P{prev};\n    public B: P{prev};\n}}\n\
             const C{n}: P{n} = new P{n} {{ A = C{prev}, B = C{prev} }};"
        );
    }
    text
}

/// The same values as [`doubling_constants`], built by leaving out fields.
pub fn doubling_initializers(last: usize) -> String {
    let mut text = String::from("struct P0 {\n    public A: int = 1;\n    public B: int = 2;\n}\n");
    for n in 1..=last {
        let prev = n - 1;
        let _ = writeln!(
            text,
            "struct P{n} {{\n    public A: P{prev} = new P{prev} {{}};\n    public B: P{prev} = new P{prev} {{}};\n}}"
        );
    }
    text
}

/// How many structs [`struct_chain`] declares in the tests that a walk
/// recursing into each field would overflow the stack of a test thread with.
pub const CHAIN: usize = 2_000;

/// Runs a test on a 256 KiB stack to catch recursive walks of long chains.
///
/// # Panics
///
/// If the thread cannot start or the test panics.
pub fn on_a_small_stack(test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(test)
        .unwrap_or_else(|error| panic!("could not start the test thread: {error}"))
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

/// A chain like [`struct_chain`] whose last field has type `last`.
pub fn struct_chain_ending(count: usize, last: &str) -> String {
    // Writing to a `String` cannot fail.
    let mut text = String::new();
    for n in 0..count {
        let _ = writeln!(text, "struct S{n} {{\n    public X: S{};\n}}", n + 1);
    }
    let _ = writeln!(text, "struct S{count} {{\n    public X: {last};\n}}");
    text
}

/// The text of `count` structs `S0` to `S{count - 1}`, each holding the
/// next in its one field `X`, and a last struct `S{count}` holding an `int`.
pub fn struct_chain(count: usize) -> String {
    struct_chain_ending(count, "int")
}

/// The text of `count` nested structs. Each omitted field constructs the
/// preceding struct, down to the unit value in `P0`.
pub fn struct_chain_with_initializers(count: usize) -> String {
    let mut text = String::new();
    for n in 0..count {
        if n == 0 {
            text.push_str("struct P0 {\n    public A: () = ();\n}\n");
        } else {
            let prev = n - 1;
            let _ = writeln!(
                text,
                "struct P{n} {{\n    public A: P{prev} = new P{prev} {{}};\n}}"
            );
        }
    }
    text
}

/// The chain of structs `S0` to `S{count}` with the last holding `S0`.
pub fn struct_ring(count: usize) -> String {
    struct_chain_ending(count, "S0")
}

/// The codes of `diagnostics`.
pub fn codes(diagnostics: &[Diagnostic]) -> Vec<String> {
    diagnostics.iter().map(|d| d.code.to_string()).collect()
}

/// The messages of `diagnostics`.
pub fn messages(diagnostics: &[Diagnostic]) -> Vec<String> {
    diagnostics.iter().map(|d| d.message.clone()).collect()
}

/// A text with the edits of every fix its diagnostics offer applied.
pub struct Fixed {
    /// The text after the edits.
    pub text: String,
    /// How many edits were applied.
    pub edits: usize,
    /// The lines a fix changed that still report a diagnostic, which must
    /// be none.
    pub remaining: Vec<String>,
}

/// `text` with every fix of the diagnostics `diagnostics_of` reports for it
/// applied. A fix adds no line, so a line has one number in both texts.
pub fn apply_fixes(text: &str, diagnostics_of: impl Fn(&str) -> Vec<Diagnostic>) -> Fixed {
    let mut edits: Vec<_> = diagnostics_of(text)
        .iter()
        .flat_map(|d| d.fixes.iter().flat_map(|fix| fix.edits.clone()))
        .collect();
    // Edits apply from the end of the text, so earlier offsets hold.
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.span.range.start()));
    let mut fixed = text.to_owned();
    for edit in &edits {
        fixed.replace_range(
            std::ops::Range::<usize>::from(edit.span.range),
            &edit.replacement,
        );
    }
    let line_of = |index: &LineIndex, offset| index.line_col(offset).map(|at| at.line);
    let before = line_index(text);
    let fixed_lines: BTreeSet<_> = edits
        .iter()
        .map(|edit| line_of(&before, edit.span.range.start()))
        .collect();
    let after = line_index(&fixed);
    let lines: Vec<_> = fixed.lines().collect();
    let remaining = diagnostics_of(&fixed)
        .iter()
        .map(|d| line_of(&after, d.primary.span.range.start()))
        .filter(|line| fixed_lines.contains(line))
        .map(|line| line.map_or("?", |line| lines[line as usize]).to_owned())
        .collect();
    Fixed {
        edits: edits.len(),
        text: fixed,
        remaining,
    }
}

/// `text` as the checked text of a file, for the tests that set one.
///
/// # Panics
///
/// When `text` is 4 GiB or more, which no test text is.
pub fn source_text(text: impl Into<String>) -> SourceText {
    SourceText::new(text.into()).unwrap_or_else(|_| panic!("a test text of 4 GiB or more"))
}

/// The line index of `text`.
///
/// # Panics
///
/// When `text` is 4 GiB or more, which no test text is.
fn line_index(text: &str) -> LineIndex {
    LineIndex::new(text).unwrap_or_else(|_| panic!("a test text of 4 GiB or more"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use salsa::Setter;

    use super::*;

    #[test]
    fn databases_read_one_standard_library() {
        let (a, b) = (TestDb::new(), TestDb::new());
        let std = a.embedded_std();
        assert_eq!(b.embedded_std(), std);
        let file = std.files(&a)[0];
        // The item tree the first database built is the one the second
        // reads: the standard library is parsed once.
        assert!(std::ptr::eq(item_tree(&a, file), item_tree(&b, file)));
        // A file of a test comes after the standard library's files, as
        // in a database of its own.
        let files = u32::try_from(std.files(&a).len()).unwrap();
        assert_eq!(a.file("src/A.mr", "").id(&a), FileId::new(files));
        assert_eq!(b.file("src/A.mr", "").id(&b), FileId::new(files));
    }

    #[test]
    fn an_isolated_database_has_a_standard_library_of_its_own() {
        let (a, b) = (TestDb::isolated(), TestDb::new());
        let std = a.embedded_std();
        let file = std.files(&a)[0];
        assert!(!std::ptr::eq(
            item_tree(&a, file),
            item_tree(&b, b.embedded_std().files(&b)[0])
        ));
        assert!(!a.take_executed().is_empty());
    }

    #[test]
    #[should_panic(expected = "only an isolated database records")]
    fn a_shared_database_records_no_queries() {
        TestDb::new().take_executed();
    }

    #[test]
    #[should_panic(expected = "an input changed on a shared database")]
    fn changing_an_input_of_a_shared_database_panics() {
        // A storage of its own, so the cancellation the change starts
        // reaches no other test.
        let mut db = TestDb::on_shared(&TestDb::shared_std());
        let file = db.file("src/A.mr", "");
        file.set_text(&mut db).to(source_text("let x = 1;\n"));
    }

    #[test]
    fn doubling_gives_each_struct_two_of_the_one_before() {
        assert_eq!(
            doubling(2),
            "struct S0 {\n    public A: long;\n}\n\
             struct S1 {\n    public A: S0;\n    public B: S0;\n}\n\
             struct S2 {\n    public A: S1;\n    public B: S1;\n}\n"
        );
        assert_eq!(
            doubling_from("", 1),
            "struct S0 {\n}\nstruct S1 {\n    public A: S0;\n    public B: S0;\n}\n"
        );
    }

    #[test]
    fn doubling_constants_writes_each_level_from_the_one_before() {
        assert_eq!(
            doubling_constants(1),
            "struct P0 {\n    public A: int;\n    public B: int;\n}\n\
             const C0: P0 = new P0 { A = 1, B = 2 };\n\
             struct P1 {\n    public A: P0;\n    public B: P0;\n}\n\
             const C1: P1 = new P1 { A = C0, B = C0 };\n"
        );
    }

    #[test]
    fn doubling_initializers_writes_each_level_from_the_one_before() {
        assert_eq!(
            doubling_initializers(1),
            "struct P0 {\n    public A: int = 1;\n    public B: int = 2;\n}\n\
             struct P1 {\n    public A: P0 = new P0 {};\n    public B: P0 = new P0 {};\n}\n"
        );
    }

    #[test]
    fn struct_chain_with_initializers_starts_at_unit_and_chains() {
        assert!(struct_chain_with_initializers(0).is_empty());
        assert_eq!(
            struct_chain_with_initializers(2),
            "struct P0 {\n    public A: () = ();\n}\n\
             struct P1 {\n    public A: P0 = new P0 {};\n}\n"
        );
    }

    #[test]
    fn on_a_small_stack_runs_the_test_once() {
        let caller = std::thread::current().id();
        let runs = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&runs);
        on_a_small_stack(move || {
            assert_ne!(std::thread::current().id(), caller);
            count.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(runs.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn on_a_small_stack_gives_its_test_256_kib() {
        on_a_small_stack(|| {
            let buffer = [0_u8; 192 * 1024];
            std::hint::black_box(&buffer);
        });
    }

    #[test]
    #[should_panic(expected = "the test's own message")]
    fn on_a_small_stack_passes_the_test_s_panic_on() {
        on_a_small_stack(|| panic!("the test's own message"));
    }

    #[test]
    fn struct_chain_holds_the_next_struct_and_ends_in_an_int() {
        assert_eq!(
            struct_chain(2),
            "struct S0 {\n    public X: S1;\n}\n\
             struct S1 {\n    public X: S2;\n}\n\
             struct S2 {\n    public X: int;\n}\n"
        );
    }

    #[test]
    fn struct_ring_closes_on_the_first_struct() {
        assert_eq!(
            struct_ring(1),
            "struct S0 {\n    public X: S1;\n}\n\
             struct S1 {\n    public X: S0;\n}\n"
        );
    }
}
