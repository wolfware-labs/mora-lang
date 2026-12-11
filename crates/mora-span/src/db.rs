use std::collections::HashSet;

use crate::{FileId, LineIndex, SourceText};

/// The analysis database (§14.3). Later crates add their queries as tracked
/// functions over this trait; the driver and the LSP own the concrete
/// database type.
#[salsa::db]
pub trait Db: salsa::Database {}

/// One `.mr` file: its id, its path relative to the project root, and its
/// checked text (§3.1).
#[salsa::input(debug)]
pub struct SourceFile {
    #[returns(copy)]
    pub id: FileId,
    #[returns(ref)]
    pub path: String,
    #[returns(ref)]
    pub text: SourceText,
}

/// A project and the source files it compiles as one unit (§4.1).
#[salsa::input(debug)]
pub struct Project {
    /// The `[project] name` of the manifest.
    #[returns(ref)]
    pub name: String,
    /// The `.mr` files under `src/`.
    #[returns(ref)]
    pub files: Vec<SourceFile>,
    /// The root namespace: `[project] namespace`, or the name in PascalCase (§4.2).
    #[returns(ref)]
    pub root_namespace: String,
    /// Whether the project builds an executable or a library.
    #[returns(copy)]
    pub kind: ProjectKind,
    /// The path of the entry file, relative to the project root (§4.6).
    #[returns(ref)]
    pub entry: String,
    /// The projects this one depends on. The driver gives every project but
    /// the standard library itself the dependency `Std`, the standard
    /// library (§4.4).
    #[returns(ref)]
    pub dependencies: Vec<Dependency>,
    /// Whether this is the standard library, built from the source embedded
    /// in the toolchain (§14.15). Nothing in a manifest sets it: a project
    /// named `std` or with the root namespace `Std` is not the standard
    /// library.
    #[returns(copy)]
    pub is_std: bool,
}

/// What a project builds (§4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProjectKind {
    /// `kind = "app"`: an executable with one entry point.
    App,
    /// `kind = "lib"`: a library.
    Lib,
}

/// A dependency of a project and the name it is bound to in every file (§4.4).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Dependency {
    /// The name the project's code uses: the manifest key in PascalCase, or `Std`.
    pub name: String,
    /// The dependency itself.
    pub project: Project,
}

/// The projects that `project` depends on, directly or through others,
/// each once: depth first, each project's dependencies in their order
/// after it. `project` itself is never listed, also when a cycle leads back
/// to it.
pub fn transitive_dependencies(db: &dyn Db, project: Project) -> Vec<Project> {
    let mut found = Vec::new();
    let mut seen = HashSet::from([project]);
    let mut walk: Vec<Project> = project
        .dependencies(db)
        .iter()
        .rev()
        .map(|dependency| dependency.project)
        .collect();
    while let Some(next) = walk.pop() {
        if !seen.insert(next) {
            continue;
        }
        found.push(next);
        walk.extend(
            next.dependencies(db)
                .iter()
                .rev()
                .map(|dependency| dependency.project),
        );
    }
    found
}

/// The line index of a file, recomputed only when the file's text changes.
#[salsa::tracked(returns(ref))]
pub fn line_index(db: &dyn Db, file: SourceFile) -> LineIndex {
    LineIndex::of(file.text(db))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use salsa::Setter;

    use super::*;

    /// A database that records every query execution.
    #[salsa::db]
    #[derive(Clone)]
    struct TestDb {
        storage: salsa::Storage<Self>,
        executed: Arc<Mutex<Vec<String>>>,
    }

    impl TestDb {
        fn new() -> Self {
            let executed = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&executed);
            let storage = salsa::Storage::new(Some(Box::new(move |event: salsa::Event| {
                if let salsa::EventKind::WillExecute { database_key } = event.kind {
                    log.lock().unwrap().push(format!("{database_key:?}"));
                }
            })));
            Self { storage, executed }
        }

        fn take_executed(&self) -> Vec<String> {
            std::mem::take(&mut *self.executed.lock().unwrap())
        }
    }

    #[salsa::db]
    impl salsa::Database for TestDb {}

    #[salsa::db]
    impl Db for TestDb {}

    #[test]
    fn changing_one_file_recomputes_only_its_line_index() {
        let mut db = TestDb::new();
        let text = |text: &str| SourceText::new(text.to_owned()).unwrap();
        let a = SourceFile::new(&db, FileId::new(0), "src/A.mr".into(), text("one\ntwo\n"));
        let b = SourceFile::new(&db, FileId::new(1), "src/B.mr".into(), text("one\n"));
        let project = Project::new(
            &db,
            "demo".into(),
            vec![a, b],
            "Demo".into(),
            ProjectKind::App,
            "src/Program.mr".into(),
            Vec::new(),
            false,
        );
        let std = Project::new(
            &db,
            "std".into(),
            Vec::new(),
            "Std".into(),
            ProjectKind::Lib,
            "src/Program.mr".into(),
            Vec::new(),
            true,
        );
        assert!(!project.is_std(&db));
        assert!(std.is_std(&db));

        assert_eq!(line_index(&db, a).line_count(), 3);
        assert_eq!(line_index(&db, b).line_count(), 2);
        assert_eq!(db.take_executed().len(), 2);

        // Nothing changed: both answers come from the cache.
        line_index(&db, a);
        line_index(&db, b);
        assert_eq!(db.take_executed(), Vec::<String>::new());

        a.set_text(&mut db).to(text("one\ntwo\nthree\n"));
        assert_eq!(line_index(&db, a).line_count(), 4);
        assert_eq!(line_index(&db, b).line_count(), 2);
        let executed = db.take_executed();
        assert_eq!(executed.len(), 1, "{executed:?}");
        assert!(executed[0].contains("line_index"), "{executed:?}");

        assert_eq!(project.files(&db), &vec![a, b]);
        assert_eq!(a.path(&db), "src/A.mr");
        assert_eq!(b.id(&db), FileId::new(1));
    }

    /// A library named `name`, with no files, that depends on
    /// `dependencies`.
    fn library(db: &TestDb, name: &str, dependencies: &[Project]) -> Project {
        let dependencies = dependencies
            .iter()
            .map(|&project| dependency(db, project))
            .collect();
        Project::new(
            db,
            name.into(),
            Vec::new(),
            name.to_uppercase(),
            ProjectKind::Lib,
            "src/Program.mr".into(),
            dependencies,
            false,
        )
    }

    /// `project` as a dependency, bound to its root namespace.
    fn dependency(db: &TestDb, project: Project) -> Dependency {
        Dependency {
            name: project.root_namespace(db).clone(),
            project,
        }
    }

    #[test]
    fn transitive_dependencies_lists_each_project_once_in_pre_order() {
        let db = TestDb::new();
        let util = library(&db, "util", &[]);
        let base = library(&db, "base", &[]);
        let middle = library(&db, "middle", &[util, base]);
        let top = library(&db, "top", &[util]);
        let app = library(&db, "app", &[middle, top]);
        // Depth first, each project's dependencies in their order after
        // it: `util` is reached twice and listed once.
        assert_eq!(transitive_dependencies(&db, app), [middle, util, base, top]);
        assert_eq!(transitive_dependencies(&db, top), [util]);
    }

    #[test]
    fn transitive_dependencies_leaves_the_project_out_of_a_cycle() {
        // `load` cannot make a cycle: a project's dependencies are the ones
        // that exist when it is made. A database with inputs set by hand can.
        let mut db = TestDb::new();
        let a = library(&db, "a", &[]);
        let b = library(&db, "b", &[a]);
        let c = library(&db, "c", &[b]);
        let back = vec![dependency(&db, c)];
        a.set_dependencies(&mut db).to(back);

        assert_eq!(transitive_dependencies(&db, a), [c, b]);
        assert_eq!(transitive_dependencies(&db, c), [b, a]);
    }

    #[test]
    fn transitive_dependencies_leaves_the_project_out() {
        let db = TestDb::new();
        let util = library(&db, "util", &[]);
        assert_eq!(transitive_dependencies(&db, util), Vec::<Project>::new());
    }
}
