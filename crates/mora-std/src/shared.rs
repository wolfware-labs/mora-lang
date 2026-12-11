//! A storage with the standard library loaded, which the databases of one
//! process share.

use mora_span::{Db, Project, SourceFile};

use crate::project;

/// The panic of a change to an input of a shared database.
const CHANGED_SHARED: &str = "an input changed on a shared database, which would wait for every \
                              other handle; use a database with a storage of its own";

/// A salsa storage of databases of type `D` where the standard library is
/// loaded once ([`project`]): it is parsed and checked by the first
/// database that reads it, and every other database of the storage reads
/// what that one computed, as salsa computes a query once for every handle
/// of one storage. Salsa cannot copy computed results from one storage into
/// another, so sharing them means sharing the storage.
///
/// A database of it cannot tell: the standard library's files are the
/// first files of the storage and its own come after them, as in a database
/// with a storage of its own. What it cannot do is change an input, which
/// waits until every other handle of the storage is gone, so the change
/// panics instead.
pub struct SharedStd<D> {
    /// The handle that keeps the shared salsa storage alive.
    handle: salsa::StorageHandle<D>,
    /// How a database is made around a handle of the storage.
    make: fn(salsa::Storage<D>) -> D,
    /// The standard library loaded in the shared storage.
    std: Project,
    /// How many files the standard library has.
    files: u32,
}

impl<D: Db> SharedStd<D> {
    /// A storage with the standard library and nothing else, whose
    /// databases `make` builds around a handle of it, and whose standard
    /// library files `file` makes from their path and text, as [`project`]
    /// asks.
    pub fn new(
        make: fn(salsa::Storage<D>) -> D,
        mut file: impl FnMut(&D, &str, &str) -> SourceFile,
    ) -> Self {
        // Changing an input cancels the other handles and waits for them
        // to go, which on a storage the whole process holds is forever.
        let handle = salsa::StorageHandle::new(Some(Box::new(|event: salsa::Event| {
            if let salsa::EventKind::DidSetCancellationFlag = event.kind {
                panic!("{CHANGED_SHARED}");
            }
        })));
        let db = make(handle.clone().into_storage());
        let std = project(&db, |path, text| file(&db, path, text));
        // The standard library has a handful of files (`FILES`).
        let files = u32::try_from(std.files(&db).len()).unwrap_or(u32::MAX);
        Self {
            handle,
            make,
            std,
            files,
        }
    }

    /// A database on this storage, with the standard library loaded.
    pub fn db(&self) -> D {
        (self.make)(self.handle.clone().into_storage())
    }

    /// The standard library: the same project in every database of the
    /// storage.
    pub fn std(&self) -> Project {
        self.std
    }

    /// How many files the standard library has, the id of the first file
    /// a database of the storage adds when the standard library's are
    /// numbered from 0.
    pub fn files(&self) -> u32 {
        self.files
    }
}

#[cfg(test)]
mod tests {
    use mora_span::{FileId, SourceFile, SourceText, line_index};
    use salsa::Setter;

    use super::*;
    use crate::FILES;

    /// A database of these tests: a storage and nothing else.
    #[salsa::db]
    #[derive(Clone)]
    struct Db {
        storage: salsa::Storage<Self>,
    }

    #[salsa::db]
    impl salsa::Database for Db {}

    #[salsa::db]
    impl mora_span::Db for Db {}

    fn text(text: &str) -> SourceText {
        SourceText::new(text.to_owned()).unwrap()
    }

    /// A storage with the standard library loaded, its files numbered from
    /// 0 in the order they are made.
    fn shared() -> SharedStd<Db> {
        let mut next = 0;
        SharedStd::new(
            |storage| Db { storage },
            move |db, path, source| {
                let id = FileId::new(next);
                next += 1;
                SourceFile::new(db, id, path.to_owned(), text(source))
            },
        )
    }

    #[test]
    fn two_databases_read_one_std() {
        let shared = shared();
        let (a, b) = (shared.db(), shared.db());
        let std = shared.std();
        assert!(std.is_std(&a));
        assert_eq!(std.files(&b).len(), FILES.len());
        assert_eq!(shared.files() as usize, FILES.len());
        let file = std.files(&a)[0];
        assert_eq!(file.path(&b), "src/Console.mr");
        // The line index the first database built is the one the second
        // reads: the storage computes a query once for every handle.
        assert!(std::ptr::eq(line_index(&a, file), line_index(&b, file)));
    }

    #[test]
    #[should_panic(expected = "an input changed on a shared database")]
    fn changing_an_input_panics() {
        let shared = shared();
        let mut db = shared.db();
        let file = shared.std().files(&db)[0];
        file.set_text(&mut db).to(text("struct S {}\n"));
    }
}
