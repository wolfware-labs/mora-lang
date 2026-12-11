//! The analysis database the driver builds in, and the files its
//! diagnostics show.

use std::sync::OnceLock;

use mora_diag::Sources;
use mora_span::{Dependency, FileId, LineIndex, Project, SourceFile, SourceText, line_index};
use mora_std::{SharedStd, repository_path};

use crate::compile::bound_as_std;

/// The analysis database of a build (§14.3): a salsa storage where the
/// standard library embedded in the toolchain is loaded first, and every
/// file it holds by id, so that diagnostics show each file's path and text
/// ([`Sources`]).
#[salsa::db]
#[derive(Clone)]
pub struct Database {
    /// The salsa storage for the inputs and queries of the build.
    storage: salsa::Storage<Self>,
    /// Every file, at the index of its id: the standard library's first,
    /// then those added after it.
    files: Vec<FileEntry>,
    /// The dependencies every project has without listing them (§4.4): the
    /// standard library, as `Std`. Empty only while the standard library
    /// itself loads.
    unlisted: Vec<Dependency>,
}

/// A file of a [`Database`]: the path its diagnostics show, and its input,
/// which a file whose text was rejected (§3.1) has none of.
#[derive(Clone, Debug)]
struct FileEntry {
    shown: String,
    input: Option<SourceFile>,
}

impl Default for Database {
    fn default() -> Self {
        Self::new()
    }
}

impl Database {
    /// A database with a storage of its own, the standard library loaded.
    pub fn new() -> Self {
        Self::with_storage(salsa::Storage::default())
    }

    pub(crate) fn with_storage(storage: salsa::Storage<Self>) -> Self {
        let db = Self::on(storage);
        let mut file = std_files();
        let std = mora_std::project(&db, |path, text| file(&db, path, text));
        db.with_std(std)
    }

    /// A database on the storage that the databases of the process made by
    /// this function share ([`SharedStd`]), where the standard library is
    /// loaded and checked once, for a test kit that checks many projects.
    /// Changing one of its inputs panics.
    #[doc(hidden)]
    pub fn shared() -> Self {
        static SHARED: OnceLock<SharedStd<Database>> = OnceLock::new();
        let shared = SHARED.get_or_init(|| SharedStd::new(Self::on, std_files()));
        shared.db().with_std(shared.std())
    }

    /// A new file at `path` in its project, holding `text`, whose
    /// diagnostics show `shown`.
    ///
    /// # Panics
    ///
    /// When the database already holds more than `u32::MAX` files.
    pub fn file(
        &mut self,
        path: impl Into<String>,
        shown: impl Into<String>,
        text: SourceText,
    ) -> SourceFile {
        let input = SourceFile::new(self, self.next_id(), path.into(), text);
        self.files.push(FileEntry {
            shown: shown.into(),
            input: Some(input),
        });
        input
    }

    /// The id of a file whose text was rejected (§3.1), whose diagnostics
    /// show `shown` and no source line. It has no input, so nothing
    /// compiles it.
    ///
    /// # Panics
    ///
    /// As [`Database::file`].
    pub fn rejected_file(&mut self, shown: impl Into<String>) -> FileId {
        let id = self.next_id();
        self.files.push(FileEntry {
            shown: shown.into(),
            input: None,
        });
        id
    }

    /// The dependencies every project loaded into this database has
    /// without listing them (§4.4): the standard library, as `Std`.
    pub(crate) fn unlisted(&self) -> &[Dependency] {
        &self.unlisted
    }

    /// An empty database around `storage`.
    pub(crate) fn on(storage: salsa::Storage<Self>) -> Self {
        Self {
            storage,
            files: Vec::new(),
            unlisted: Vec::new(),
        }
    }

    /// This database with `std`, the standard library, as the dependency
    /// `Std` of every project, showing its files, which were made first and
    /// numbered from 0, under their paths in the repository.
    pub(crate) fn with_std(mut self, std: Project) -> Self {
        self.unlisted = vec![bound_as_std(std)];
        self.files = std
            .files(&self)
            .iter()
            .map(|&file| FileEntry {
                shown: repository_path(file.path(&self)),
                input: Some(file),
            })
            .collect();
        self
    }

    /// The id of the next file.
    fn next_id(&self) -> FileId {
        FileId::new(u32::try_from(self.files.len()).unwrap_or_else(|_| panic!("too many files")))
    }

    fn input(&self, file: FileId) -> Option<SourceFile> {
        self.files.get(file.raw() as usize)?.input
    }
}

/// The maker of the standard library's files that [`mora_std::project`]
/// asks for, which numbers them from 0 in the order it makes them.
fn std_files() -> impl FnMut(&Database, &str, &str) -> SourceFile {
    let mut next = 0;
    move |db, path, text| {
        let id = FileId::new(next);
        next += 1;
        // An embedded file is far under the 4 GiB a text may hold.
        let text = SourceText::new(text.to_owned()).unwrap_or_default();
        SourceFile::new(db, id, path.to_owned(), text)
    }
}

#[salsa::db]
impl salsa::Database for Database {}

#[salsa::db]
impl mora_span::Db for Database {}

impl Sources for Database {
    fn path(&self, file: FileId) -> &str {
        self.files
            .get(file.raw() as usize)
            .map_or("<unknown>", |entry| &entry.shown)
    }

    fn text(&self, file: FileId) -> &str {
        self.input(file)
            .map_or("", |input| input.text(self).as_str())
    }

    fn line_index(&self, file: FileId) -> &LineIndex {
        static EMPTY: OnceLock<LineIndex> = OnceLock::new();
        match self.input(file) {
            Some(input) => line_index(self, input),
            None => EMPTY.get_or_init(|| LineIndex::of(&SourceText::default())),
        }
    }
}

#[cfg(test)]
mod tests {
    use mora_diag::{Diagnostic, Label, Sources, codes, render};
    use mora_span::{FileId, SourceText, Span, TextRange, TextSize};
    use mora_std::FILES;

    use super::*;

    fn text(text: &str) -> SourceText {
        SourceText::new(text.to_owned()).unwrap()
    }

    /// The number of files of the standard library, the id of the first
    /// file a database adds.
    fn std_files() -> u32 {
        u32::try_from(FILES.len()).unwrap()
    }

    #[test]
    fn a_std_file_shows_its_repository_path() {
        for db in [Database::new(), Database::default(), Database::shared()] {
            for (id, (path, source)) in (0..).zip(FILES) {
                let id = FileId::new(id);
                assert_eq!(db.path(id), *path);
                assert_eq!(db.text(id), *source);
                assert_eq!(db.line_index(id).len(), TextSize::of(*source));
            }
        }
    }

    #[test]
    fn the_std_files_are_numbered_from_zero_in_the_order_they_are_made() {
        for db in [Database::new(), Database::shared()] {
            let std = db.unlisted()[0].project;
            let ids: Vec<u32> = std
                .files(&db)
                .iter()
                .map(|file| file.id(&db).raw())
                .collect();
            let expected: Vec<u32> = (0..std_files()).collect();
            assert_eq!(ids, expected);
        }
    }

    #[test]
    fn a_file_comes_after_std_and_shows_its_path() {
        for mut db in [Database::new(), Database::shared()] {
            let file = db.file("src/Program.mr", "tests/ui/a.mr", text("let x = 1;\n"));
            let id = file.id(&db);
            assert_eq!(id, FileId::new(std_files()));
            assert_eq!(file.path(&db), "src/Program.mr");
            assert_eq!(db.path(id), "tests/ui/a.mr");
            assert_eq!(db.text(id), "let x = 1;\n");
            assert_eq!(db.line_index(id).line_count(), 2);
        }
    }

    #[test]
    fn an_unknown_id_shows_a_placeholder() {
        let db = Database::new();
        let unknown = FileId::new(std_files() + 1);
        assert_eq!(db.path(unknown), "<unknown>");
        assert_eq!(db.text(unknown), "");
        assert!(db.line_index(unknown).is_empty());
    }

    #[test]
    fn a_rejected_file_has_a_path_and_no_text() {
        let mut db = Database::shared();
        let id = db.rejected_file("src/Bad.mr");
        assert_eq!(id, FileId::new(std_files()));
        assert_eq!(db.path(id), "src/Bad.mr");
        assert_eq!(db.text(id), "");
        assert!(db.line_index(id).is_empty());
        // A file added after it takes the next id.
        let next = db.file("src/A.mr", "src/A.mr", text("")).id(&db);
        assert_eq!(next, FileId::new(std_files() + 1));
    }

    #[test]
    fn shared_databases_read_one_std() {
        let (a, b) = (Database::shared(), Database::shared());
        let id = FileId::new(0);
        // The line index the first database built is the one the second
        // reads: the standard library is shared, not loaded again.
        assert!(std::ptr::eq(a.line_index(id), b.line_index(id)));
    }

    #[test]
    fn a_label_in_std_renders_under_std() {
        let db = Database::shared();
        let (path, _) = FILES[0];
        let start = Span::new(FileId::new(0), TextRange::empty(TextSize::new(0)));
        let diagnostic = Diagnostic::error(codes::MR0503, "here", Label::unlabeled(start));
        let shown = render(&diagnostic, &db, false);
        assert!(shown.contains(&format!("--> {path}:1:1")), "{shown}");
    }
}
