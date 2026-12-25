use std::borrow::Cow;
use std::collections::BTreeMap;

use la_arena::{Arena, Idx};
use mora_span::{Db, Project, ProjectKind, SourceFile};
use mora_syntax::lexer::ident_name;

use crate::items::{ItemIdx, ItemKind, item_tree};
use crate::name::pascal_case;

/// An index into the namespaces of a [`DefMap`].
pub type NamespaceId = Idx<Namespace>;

/// An item of a project: its file and its index in the file's item tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ItemId {
    /// The project the file belongs to.
    pub project: Project,
    /// The file that declares it.
    pub file: SourceFile,
    /// Its index in [`crate::item_tree`] of the file.
    pub item: ItemIdx,
}

/// A namespace of a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NamespaceRef {
    /// The project whose [`DefMap`] holds it.
    pub project: Project,
    /// Its index there.
    pub id: NamespaceId,
}

/// The namespaces of a project and what each declares (§4.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefMap {
    /// Every namespace, the root namespace's enclosing ones first.
    namespaces: Arena<Namespace>,
    /// The first segment of the root namespace: the name the project's code
    /// reaches it by.
    outermost: NamespaceId,
    /// The root namespace, where the files directly under `src/` are.
    root: NamespaceId,
    /// Each file and its namespace, by path.
    files: Vec<(SourceFile, NamespaceId)>,
    /// Folders that give no namespace name, or the same one as a sibling.
    folder_problems: Vec<FolderProblem>,
    /// Every `Main` function, by file path and then in the order of the text.
    mains: Vec<ItemId>,
    /// The files with top-level statements, by path.
    statement_files: Vec<SourceFile>,
    /// Whether the project is an app or a library.
    kind: ProjectKind,
    /// The entry file, when the project has it.
    entry_file: Option<SourceFile>,
}

/// One namespace: a folder under `src/`, or a segment of the root namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Namespace {
    /// Its last segment.
    pub name: String,
    /// The namespace it is in; `None` for the first segment of the root namespace.
    pub parent: Option<NamespaceId>,
    /// The namespaces of its subfolders, by name. A subfolder that gives no
    /// name has a namespace that is not here, so nothing finds it (§4.2).
    pub children: BTreeMap<String, NamespaceId>,
    /// The items its files declare at namespace level, by name. Several
    /// items with one name are overloads or a conflict.
    pub items: BTreeMap<String, Vec<ItemId>>,
}

/// A folder `MR0121` reports (§4.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderProblem {
    /// The folder's name in PascalCase is not an identifier.
    Invalid {
        /// The folder, such as `src/2d`.
        folder: String,
        /// The first file in it, where the diagnostic points.
        file: SourceFile,
    },
    /// The folder gives the same namespace as a sibling that comes first.
    Clash {
        /// The folder, such as `src/http-client`.
        folder: String,
        /// The sibling, such as `src/HttpClient`.
        other: String,
        /// The namespace both give.
        namespace: String,
        /// The first file in `folder`.
        file: SourceFile,
        /// The first file in `other`.
        other_file: SourceFile,
        /// The first other folder of the same parent, in the order of the
        /// folders' paths, whose name differs from this folder's only in
        /// Unicode normalization, so the two read the same on screen (§3.1),
        /// such as `src/Café`. It need not be `other`.
        same_in_nfc: Option<String>,
    },
}

/// What a project starts from (§4.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryPoint {
    /// A library, or an app with neither top-level statements nor `Main`.
    None,
    /// The top-level statements of the entry file.
    Statements(SourceFile),
    /// The one `Main` function.
    Main(ItemId),
    /// More than one candidate: `MR0124`.
    Conflict,
}

impl DefMap {
    pub fn namespace(&self, id: NamespaceId) -> &Namespace {
        &self.namespaces[id]
    }

    /// The root namespace, where the files directly under `src/` are.
    pub fn root(&self) -> NamespaceId {
        self.root
    }

    /// The namespace named by the first segment of the root namespace.
    pub fn outermost(&self) -> NamespaceId {
        self.outermost
    }

    /// The namespace of a file of the project.
    pub fn file_namespace(&self, file: SourceFile) -> Option<NamespaceId> {
        self.files
            .iter()
            .find_map(|&(it, namespace)| (it == file).then_some(namespace))
    }

    /// The files of the project, by path.
    pub fn files(&self) -> impl Iterator<Item = SourceFile> + '_ {
        self.files.iter().map(|&(file, _)| file)
    }

    /// The full name of a namespace, such as `UsersApi.Store`.
    pub fn namespace_path(&self, id: NamespaceId) -> String {
        path_of(&self.namespaces, id)
    }

    /// `start` and the namespaces around it, from the innermost out.
    pub fn enclosing_namespaces(
        &self,
        start: Option<NamespaceId>,
    ) -> impl Iterator<Item = NamespaceId> + '_ {
        enclosing(&self.namespaces, start)
    }

    pub fn folder_problems(&self) -> &[FolderProblem] {
        &self.folder_problems
    }

    /// Every `Main` function: one at namespace level, or a `static` one in a
    /// type that is not an interface.
    pub fn mains(&self) -> &[ItemId] {
        &self.mains
    }

    /// The files with top-level statements, by path.
    pub fn statement_files(&self) -> &[SourceFile] {
        &self.statement_files
    }

    pub fn entry_file(&self) -> Option<SourceFile> {
        self.entry_file
    }

    /// The entry point, or why there is not exactly one.
    pub fn entry_point(&self) -> EntryPoint {
        if self.kind == ProjectKind::Lib {
            return EntryPoint::None;
        }
        let statements = self
            .entry_file
            .filter(|file| self.statement_files.contains(file));
        match (statements, self.mains.as_slice()) {
            (None, []) => EntryPoint::None,
            (Some(file), []) => EntryPoint::Statements(file),
            (None, [main]) => EntryPoint::Main(*main),
            _ => EntryPoint::Conflict,
        }
    }
}

/// All structs declared in `project`, including nested and generic structs,
/// in file path order and then in item tree order.
pub fn project_structs(db: &dyn Db, project: Project) -> impl Iterator<Item = ItemId> + '_ {
    def_map(db, project).files().flat_map(move |file| {
        item_tree(db, file)
            .items()
            .filter(|(_, data)| data.kind == ItemKind::Struct)
            .map(move |(item, _)| ItemId {
                project,
                file,
                item,
            })
    })
}

/// The def map of a project. It reads the files' paths and item trees,
/// never their text, so an edit that leaves every item tree equal does not
/// run it again.
#[salsa::tracked(returns(ref))]
pub fn def_map(db: &dyn Db, project: Project) -> DefMap {
    let mut namespaces = Arena::new();
    let mut segments = project.root_namespace(db).split('.');
    // `split` yields at least one segment.
    let first = segments.next().unwrap_or_default();
    let outermost = namespaces.alloc(Namespace::new(first.to_owned(), None));
    let mut root = outermost;
    for segment in segments {
        root = add_child(&mut namespaces, root, segment.to_owned());
    }

    let mut files: Vec<SourceFile> = project.files(db).clone();
    files.sort_by(|a, b| a.path(db).cmp(b.path(db)));
    let paths: Vec<(SourceFile, &str)> = files
        .iter()
        .map(|&file| (file, file.path(db).as_str()))
        .collect();
    let folders = place_folders(&mut namespaces, root, &paths);
    let mut map_files = Vec::new();
    let mut mains = Vec::new();
    let mut statement_files = Vec::new();
    for (file, namespace) in files.into_iter().zip(folders.files) {
        map_files.push((file, namespace));
        let tree = item_tree(db, file);
        for &idx in tree.top_level() {
            let item = tree.item(idx);
            namespaces[namespace]
                .items
                .entry(item.name.clone())
                .or_default()
                .push(ItemId {
                    project,
                    file,
                    item: idx,
                });
        }
        for (idx, item) in tree.items() {
            if item.kind != ItemKind::Function || item.name != "Main" {
                continue;
            }
            let counts = match item.parent {
                None => true,
                Some(parent) => item.is_static && tree.item(parent).kind != ItemKind::Interface,
            };
            if counts {
                mains.push(ItemId {
                    project,
                    file,
                    item: idx,
                });
            }
        }
        if tree.has_statements() {
            statement_files.push(file);
        }
    }
    let entry = project.entry(db);
    let entry_file = map_files
        .iter()
        .map(|&(file, _)| file)
        .find(|file| file.path(db) == entry);
    DefMap {
        namespaces,
        outermost,
        root,
        files: map_files,
        folder_problems: folders.problems,
        mains,
        statement_files,
        kind: project.kind(db),
        entry_file,
    }
}

/// The namespaces the folders of the files give, and the problems with them.
struct Folders {
    /// The namespace of each file, in the order of the files.
    files: Vec<NamespaceId>,
    /// The folders `MR0121` reports, in the order of the folders' paths.
    problems: Vec<FolderProblem>,
}

/// A folder under `src/`: its last segment, the name it gives and the first
/// file in it.
struct Folder<'a> {
    /// The folder's name.
    name: &'a str,
    /// The namespace name it gives, or `None` when it gives none.
    gives: Option<String>,
    /// The first file in it, where a diagnostic points.
    file: SourceFile,
}

/// A folder's path, split into segments under `src/`.
type FolderPath<'f, 'a> = &'f [&'a str];

/// Siblings that give the same namespace, in the order of their paths.
struct SiblingGroup<'f, 'a> {
    /// The folder that first gives the namespace.
    first: (FolderPath<'f, 'a>, &'f Folder<'a>),
    /// The first two paths for each raw name in NFC, indexed when a sibling clashes.
    by_nfc: BTreeMap<Cow<'a, str>, (FolderPath<'f, 'a>, Option<FolderPath<'f, 'a>>)>,
}

impl<'f, 'a> SiblingGroup<'f, 'a> {
    fn add(&mut self, path: FolderPath<'f, 'a>, name: &'a str) {
        if self.by_nfc.is_empty() {
            let (first, folder) = self.first;
            self.by_nfc.insert(ident_name(folder.name), (first, None));
        }
        self.by_nfc
            .entry(ident_name(name))
            .and_modify(|(_, second)| {
                second.get_or_insert(path);
            })
            .or_insert((path, None));
    }

    fn first_other_in_nfc(&self, path: &[&str], name: &str) -> Option<FolderPath<'f, 'a>> {
        let &(first, second) = self.by_nfc.get(ident_name(name).as_ref())?;
        if first == path { second } else { Some(first) }
    }
}

/// The folder at these segments, as a diagnostic names it: `src/http/v2`.
fn folder_path(segments: &[&str]) -> String {
    format!("src/{}", segments.join("/"))
}

/// The folders of the file at `path`, outermost first.
fn folders_of(path: &str) -> Vec<&str> {
    let relative = path.strip_prefix("src/").unwrap_or(path);
    let mut folders: Vec<&str> = relative.split('/').collect();
    folders.pop();
    folders
}

/// Gives every folder of `files`, which come by path, its namespace under
/// `root`, and reports the folders that give no name or the name of a
/// sibling (§4.2). Folders are taken in the order of their paths, segment by
/// segment, so a folder comes after its parent and `http` before `http-`.
/// Among the folders of one parent that give the same name, the first makes
/// the namespace and each later one is a clash naming it; they all share the
/// namespace. A folder that gives no name has a namespace nothing finds by
/// name, so its files are checked like any other, and it clashes with no
/// sibling.
///
/// # Panics
///
/// When a folder that gives a name is missing from its group: the groups
/// are built from the same folders and the same names.
fn place_folders(
    namespaces: &mut Arena<Namespace>,
    root: NamespaceId,
    files: &[(SourceFile, &str)],
) -> Folders {
    let file_folders: Vec<Vec<&str>> = files.iter().map(|&(_, path)| folders_of(path)).collect();
    // The first file of each folder: files come by path.
    let mut folders: BTreeMap<Vec<&str>, Folder<'_>> = BTreeMap::new();
    for (&(file, _), segments) in files.iter().zip(&file_folders) {
        for depth in 1..=segments.len() {
            let path = &segments[..depth];
            if !folders.contains_key(path) {
                let name = segments[depth - 1];
                let gives = folder_namespace_name(name);
                folders.insert(path.to_vec(), Folder { name, gives, file });
            }
        }
    }
    // The folders of each parent that give each name, in order.
    let mut groups: BTreeMap<(&[&str], &str), SiblingGroup<'_, '_>> = BTreeMap::new();
    for (path, folder) in &folders {
        if let Some(segment) = &folder.gives {
            groups
                .entry((&path[..path.len() - 1], segment))
                .and_modify(|group| group.add(path, folder.name))
                .or_insert_with(|| SiblingGroup {
                    first: (path, folder),
                    by_nfc: BTreeMap::new(),
                });
        }
    }
    let mut placed: BTreeMap<&[&str], NamespaceId> = BTreeMap::from([(&[][..], root)]);
    let mut problems = Vec::new();
    for (path, folder) in &folders {
        let parent = &path[..path.len() - 1];
        // A folder comes after its parent.
        let inside = placed.get(parent).copied().unwrap_or(root);
        let id = match &folder.gives {
            Some(segment) => {
                let id = match namespaces[inside].children.get(segment) {
                    Some(&id) => id,
                    None => add_child(namespaces, inside, segment.clone()),
                };
                let group = &groups[&(parent, segment.as_str())];
                let (first, first_folder) = group.first;
                if first != path.as_slice() {
                    problems.push(FolderProblem::Clash {
                        folder: folder_path(path),
                        other: folder_path(first),
                        namespace: path_of(namespaces, id),
                        file: folder.file,
                        other_file: first_folder.file,
                        same_in_nfc: group.first_other_in_nfc(path, folder.name).map(folder_path),
                    });
                }
                id
            }
            None => {
                problems.push(FolderProblem::Invalid {
                    folder: folder_path(path),
                    file: folder.file,
                });
                namespaces.alloc(Namespace::new(folder.name.to_owned(), Some(inside)))
            }
        };
        placed.insert(path, id);
    }
    // Every folder of a file is placed, and the empty one is the root.
    let files = file_folders
        .iter()
        .map(|segments| placed.get(segments.as_slice()).copied().unwrap_or(root))
        .collect();
    Folders { files, problems }
}

/// The name a folder gives its namespace. PascalCase uses the folder's
/// NFC spelling, and the resulting identifier is stored in NFC (§3.1).
/// A folder whose name gives no identifier (§4.2) gives `None`.
fn folder_namespace_name(name: &str) -> Option<String> {
    pascal_case(name).map(|pascal| ident_name(&pascal).into_owned())
}

impl Namespace {
    /// A namespace with nothing in it yet.
    fn new(name: String, parent: Option<NamespaceId>) -> Self {
        Self {
            name,
            parent,
            children: BTreeMap::new(),
            items: BTreeMap::new(),
        }
    }
}

/// Adds the namespace `name` inside `parent`.
fn add_child(namespaces: &mut Arena<Namespace>, parent: NamespaceId, name: String) -> NamespaceId {
    let id = namespaces.alloc(Namespace::new(name.clone(), Some(parent)));
    namespaces[parent].children.insert(name, id);
    id
}

/// `start` and the namespaces around it, from the innermost out.
fn enclosing(
    namespaces: &Arena<Namespace>,
    start: Option<NamespaceId>,
) -> impl Iterator<Item = NamespaceId> + '_ {
    std::iter::successors(start, |&id| namespaces[id].parent)
}

/// The full name of a namespace, its segments joined with `.`.
fn path_of(namespaces: &Arena<Namespace>, id: NamespaceId) -> String {
    let mut segments: Vec<&str> = enclosing(namespaces, Some(id))
        .map(|id| namespaces[id].name.as_str())
        .collect();
    segments.reverse();
    segments.join(".")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use mora_span::{Project, ProjectKind};
    use salsa::Setter;

    use crate::test_db::{TestDb, app, codes, file_named, resolve, source_text};
    use crate::*;

    #[test]
    fn an_edit_inside_a_body_does_not_rebuild_the_def_map() {
        let mut db = TestDb::isolated();
        let project = app(
            &db,
            &[
                ("src/Program.mr", "using UsersApi.Store;\nlet x = 1;\n"),
                (
                    "src/Store/UserStore.mr",
                    "internal class UserStore {\n    public Count(): int {\n        return 1;\n    }\n}\n",
                ),
            ],
        );
        assert_eq!(diagnostics(&db, project), &[]);
        db.take_executed();

        // The edit makes the file longer, so every range after it moves.
        let store = file_named(&db, project, "src/Store/UserStore.mr");
        let text = "internal class UserStore {\n    public Count(): int {\n        let n = 40 + 2;\n        \
                    return n;\n    }\n}\n";
        store.set_text(&mut db).to(source_text(text));
        assert_eq!(diagnostics(&db, project), &[]);
        let executed = db.take_executed();
        let ran = |query: &str| {
            executed
                .iter()
                .any(|key| key.starts_with(&format!("{query}(")))
        };
        assert!(ran("parse"), "{executed:?}");
        assert!(ran("lowered"), "{executed:?}");
        assert!(!ran("def_map"), "{executed:?}");
        assert!(!ran("imports"), "{executed:?}");

        // A new declaration changes the item tree, so the def map is rebuilt.
        store.set_text(&mut db).to(source_text(
            "internal class UserStore {}\ninternal class Cache {}\n",
        ));
        def_map(&db, project);
        let executed = db.take_executed();
        assert!(
            executed.iter().any(|key| key.starts_with("def_map(")),
            "{executed:?}"
        );
    }

    #[test]
    fn folders_give_namespaces() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/Program.mr", ""),
                ("src/Store/UserStore.mr", ""),
                ("src/http-client/Retry.mr", ""),
                ("src/http-client/auth/Token.mr", ""),
            ],
        );
        let map = def_map(&db, project);
        let namespace = |path: &str| {
            let file = file_named(&db, project, path);
            map.namespace_path(map.file_namespace(file).unwrap())
        };
        assert_eq!(namespace("src/Program.mr"), "UsersApi");
        assert_eq!(namespace("src/Store/UserStore.mr"), "UsersApi.Store");
        assert_eq!(namespace("src/http-client/Retry.mr"), "UsersApi.HttpClient");
        assert_eq!(
            namespace("src/http-client/auth/Token.mr"),
            "UsersApi.HttpClient.Auth"
        );
        assert_eq!(map.folder_problems(), &[]);
    }

    #[test]
    fn bad_and_clashing_folders_are_reported() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/2d/Shape.mr", ""),
                ("src/HttpClient/A.mr", ""),
                ("src/http-client/B.mr", ""),
            ],
        );
        let problems = def_map(&db, project).folder_problems();
        assert!(matches!(
            &problems[0],
            FolderProblem::Invalid { folder, .. } if folder == "src/2d"
        ));
        assert!(matches!(
            &problems[1],
            FolderProblem::Clash { folder, other, namespace, .. }
                if folder == "src/http-client"
                    && other == "src/HttpClient"
                    && namespace == "UsersApi.HttpClient"
        ));
        assert_eq!(codes(diagnostics(&db, project)), ["MR0121", "MR0121"]);
    }

    #[test]
    fn invalid_folders_that_differ_only_in_normalization_do_not_clash() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/my caf\u{e9}/A.mr", ""),
                ("src/my cafe\u{301}/B.mr", ""),
            ],
        );
        let problems = def_map(&db, project).folder_problems();
        assert!(
            problems
                .iter()
                .all(|problem| matches!(problem, FolderProblem::Invalid { .. })),
            "{problems:?}"
        );
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    /// A folder the oracle expects `MR0121` for: its kind, folder, the
    /// sibling it clashes with, and the sibling its note names, if any.
    type Expected = (&'static str, String, String, Option<String>);

    /// The problems the rule of §4.2 gives for these file paths, read from
    /// the paths alone, in the order of the folders' paths: folders are
    /// ordered by their segments and grouped by their parent folder and
    /// their name in PascalCase in NFC. A folder whose name gives no
    /// identifier is invalid; a later folder of a group clashes with the
    /// first, and its note names the first other folder of the group whose
    /// name is NFC-equal to its own. It uses the PascalCase conversion
    /// after independently normalizing the name.
    fn expected_problems(paths: &[String]) -> Vec<Expected> {
        use std::collections::BTreeSet;

        use unicode_normalization::UnicodeNormalization;

        let mut folders: BTreeSet<Vec<&str>> = BTreeSet::new();
        for path in paths {
            let mut parts: Vec<&str> = path.split('/').skip(1).collect();
            parts.pop();
            for depth in 1..=parts.len() {
                folders.insert(parts[..depth].to_vec());
            }
        }
        let join = |folder: &[&str]| format!("src/{}", folder.join("/"));
        let namespace = |name: &str| {
            pascal_case(&name.nfc().collect::<String>())
                .map(|value| value.nfc().collect::<String>())
        };
        let mut groups: BTreeMap<(Vec<&str>, String), Vec<&Vec<&str>>> = BTreeMap::new();
        for folder in &folders {
            let name = folder[folder.len() - 1];
            if let Some(name) = namespace(name) {
                let key = (folder[..folder.len() - 1].to_vec(), name);
                groups.entry(key).or_default().push(folder);
            }
        }
        let mut expected = Vec::new();
        for folder in &folders {
            let name = folder[folder.len() - 1];
            let Some(namespace) = namespace(name) else {
                expected.push(("invalid", join(folder), String::new(), None));
                continue;
            };
            let group = &groups[&(folder[..folder.len() - 1].to_vec(), namespace)];
            if group[0] != folder {
                let same_in_nfc = group
                    .iter()
                    .find(|other| **other != folder && other[other.len() - 1].nfc().eq(name.nfc()))
                    .map(|other| join(other));
                expected.push(("clash", join(folder), join(group[0]), same_in_nfc));
            }
        }
        expected
    }

    fn found_problems(map: &DefMap) -> Vec<Expected> {
        map.folder_problems()
            .iter()
            .map(|problem| match problem {
                FolderProblem::Invalid { folder, .. } => {
                    ("invalid", folder.clone(), String::new(), None)
                }
                FolderProblem::Clash {
                    folder,
                    other,
                    same_in_nfc,
                    ..
                } => ("clash", folder.clone(), other.clone(), same_in_nfc.clone()),
            })
            .collect()
    }

    /// Folder names that differ in case, separators or normalization, so
    /// one parent's folders form groups of up to four, and an NFC-equal
    /// pair can leave out the group's first folder (`cafe\u{301}` and
    /// `caf\u{e9}` after `Cafe\u{301}`).
    const FOLDER_POOL: [&str; 16] = [
        "HttpClient",
        "http-client",
        "http",
        "http-",
        "Sub",
        "sub",
        "sub-",
        "Caf\u{e9}",
        "Cafe\u{301}",
        "caf\u{e9}",
        "cafe\u{301}",
        "\u{3b1}\u{345}",
        "\u{1fb3}",
        "2d",
        "my caf\u{e9}",
        "my cafe\u{301}",
    ];

    /// Projects whose files sit up to four folders under `src/`, drawn
    /// from a fixed seed, and the cascade shapes (`src/<a>/Sub/X.mr` with
    /// `src/<b>/Sub/Y.mr`) for every pair of names, each checked against
    /// the rule read from the paths alone (§4.2): a folder that gives the
    /// name of an earlier sibling is reported once, naming the first, the
    /// problems come in the order of the folders' paths, and a subfolder of
    /// one never clashes with a subfolder of the other.
    #[test]
    fn folder_problems_follow_the_paths_alone() {
        let db = TestDb::new();
        let mut shapes: Vec<Vec<String>> = Vec::new();
        for a in FOLDER_POOL {
            for b in FOLDER_POOL {
                if a != b {
                    shapes.push(vec![
                        format!("src/{a}/Sub/X.mr"),
                        format!("src/{b}/Sub/Y.mr"),
                    ]);
                    shapes.push(vec![format!("src/{a}/A.mr"), format!("src/{b}/B.mr")]);
                    shapes.push(vec![
                        format!("src/{a}/{b}/Sub/X.mr"),
                        format!("src/{b}/{a}/Sub/Y.mr"),
                        format!("src/{a}/{a}/Sub/Z.mr"),
                    ]);
                }
            }
        }
        let mut random = mora_test_support::Xorshift::new(0x9e37_79b9_7f4a_7c15);
        let mut next = |bound: usize| random.below(bound);
        for _ in 0..3000 {
            let files = 1 + next(5);
            let mut paths = Vec::new();
            for n in 0..files {
                let depth = next(5);
                let mut folders = String::new();
                for _ in 0..depth {
                    folders.push_str(FOLDER_POOL[next(FOLDER_POOL.len())]);
                    folders.push('/');
                }
                paths.push(format!("src/{folders}F{n}.mr"));
            }
            shapes.push(paths);
        }
        for paths in shapes {
            let files: Vec<(&str, &str)> = paths.iter().map(|path| (path.as_str(), "")).collect();
            let project = app(&db, &files);
            assert_eq!(
                found_problems(def_map(&db, project)),
                expected_problems(&paths),
                "{paths:?}"
            );
        }
    }

    /// The clashes of these files, as `(folder, other, same_in_nfc)`.
    fn clashes(files: &[(&str, &str)]) -> Vec<(String, String, Option<String>)> {
        let db = TestDb::new();
        let project = app(&db, files);
        def_map(&db, project)
            .folder_problems()
            .iter()
            .map(|problem| match problem {
                FolderProblem::Clash {
                    folder,
                    other,
                    same_in_nfc,
                    ..
                } => (folder.clone(), other.clone(), same_in_nfc.clone()),
                other => panic!("not a clash: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn the_folder_that_sorts_later_by_path_is_the_one_reported() {
        // `-` sorts before `/` in a file path, so `src/http-/B.mr` comes
        // before `src/http/A.mr`, but the folder `src/http` comes first.
        assert_eq!(
            clashes(&[("src/http/A.mr", ""), ("src/http-/B.mr", "")]),
            [("src/http-".to_owned(), "src/http".to_owned(), None)]
        );
        assert_eq!(
            clashes(&[("src/Store/sub/A.mr", ""), ("src/Store/sub-/B.mr", "")]),
            [(
                "src/Store/sub-".to_owned(),
                "src/Store/sub".to_owned(),
                None
            )]
        );
    }

    #[test]
    fn canonically_equivalent_folder_names_share_the_namespace_after_casing() {
        let db = TestDb::new();
        let decomposed = "src/\u{3b1}\u{345}/One.mr";
        let composed = "src/\u{1fb3}/Two.mr";
        let project = app(&db, &[(composed, ""), (decomposed, "")]);
        let map = def_map(&db, project);
        let root = map.namespace(map.root());
        let name = "\u{391}\u{399}";
        let namespace = root.children[name];
        assert_eq!(map.namespace_path(namespace), format!("UsersApi.{name}"));
        for path in [decomposed, composed] {
            assert_eq!(
                map.file_namespace(file_named(&db, project, path)),
                Some(namespace),
                "{path}"
            );
        }
        assert!(matches!(
            map.folder_problems(),
            [FolderProblem::Clash { folder, other, same_in_nfc, .. }]
                if folder == "src/\u{1fb3}"
                    && other == "src/\u{3b1}\u{345}"
                    && same_in_nfc.as_deref() == Some("src/\u{3b1}\u{345}")
        ));
    }

    #[test]
    fn every_clash_of_a_group_knows_the_other_names_in_it() {
        // `Café` is first, and neither accented spelling is NFC-equal to it
        // (the case differs); the two accented ones are NFC-equal to each
        // other, so each clash names the other one in its note, not `Café`
        // the message names.
        assert_eq!(
            clashes(&[
                ("src/Caf\u{e9}/A.mr", ""),
                ("src/cafe\u{301}/B.mr", ""),
                ("src/caf\u{e9}/C.mr", ""),
            ]),
            [
                (
                    "src/cafe\u{301}".to_owned(),
                    "src/Caf\u{e9}".to_owned(),
                    Some("src/caf\u{e9}".to_owned())
                ),
                (
                    "src/caf\u{e9}".to_owned(),
                    "src/Caf\u{e9}".to_owned(),
                    Some("src/cafe\u{301}".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn a_clash_names_the_first_other_folder_with_the_same_nfc_name() {
        assert_eq!(
            clashes(&[
                ("src/\u{212b}/D.mr", ""),
                ("src/\u{c5}/C.mr", ""),
                ("src/-\u{c5}/A.mr", ""),
                ("src/A\u{30a}/B.mr", ""),
            ]),
            [
                (
                    "src/A\u{30a}".to_owned(),
                    "src/-\u{c5}".to_owned(),
                    Some("src/\u{c5}".to_owned())
                ),
                (
                    "src/\u{c5}".to_owned(),
                    "src/-\u{c5}".to_owned(),
                    Some("src/A\u{30a}".to_owned())
                ),
                (
                    "src/\u{212b}".to_owned(),
                    "src/-\u{c5}".to_owned(),
                    Some("src/A\u{30a}".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn a_subfolder_both_clashing_folders_hold_is_not_reported() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/http-client/Sub/A.mr", ""),
                ("src/HttpClient/Sub/B.mr", ""),
            ],
        );
        let map = def_map(&db, project);
        assert!(
            matches!(
                map.folder_problems(),
                [FolderProblem::Clash { folder, .. }] if folder == "src/http-client"
            ),
            "{:?}",
            map.folder_problems()
        );
        // The two `Sub` folders have different parents, so they share the
        // merged namespace without a clash of their own.
        let namespace = |path: &str| {
            let file = file_named(&db, project, path);
            map.namespace_path(map.file_namespace(file).unwrap())
        };
        assert_eq!(
            namespace("src/http-client/Sub/A.mr"),
            "UsersApi.HttpClient.Sub"
        );
        assert_eq!(
            namespace("src/HttpClient/Sub/B.mr"),
            "UsersApi.HttpClient.Sub"
        );
    }

    #[test]
    fn an_invalid_folder_stays_out_of_its_parents_children() {
        let db = TestDb::new();
        let project = app(&db, &[("src/2d/Store/A.mr", "")]);
        let map = def_map(&db, project);
        let root = map.namespace(map.root());
        assert!(
            root.children.is_empty(),
            "an invalid folder is not found by name: {:?}",
            root.children
        );
        let file = file_named(&db, project, "src/2d/Store/A.mr");
        assert_eq!(
            map.namespace_path(map.file_namespace(file).unwrap()),
            "UsersApi.2d.Store"
        );
    }

    #[test]
    fn thousands_of_sibling_folders_giving_one_namespace_stay_fast() {
        // The folders `{-,_}^12 x`, 4,096 of them, each give the namespace `X`.
        // A scan of the earlier siblings for every folder takes about 20 s in
        // a debug build at this size; the linear pass well under a second.
        // The 5 s limit leaves a slow machine room and stays below the scan.
        // Under coverage instrumentation, which slows every step, the 30 s
        // limit only runs the test's lines: the debug build is the one that
        // tells the two passes apart.
        let limit = std::time::Duration::from_secs(if cfg!(coverage) { 30 } else { 5 });
        let files: Vec<(String, &str)> = (0..1u32 << 12)
            .map(|bits| {
                let separators: String = (0..12)
                    .map(|bit| if bits >> bit & 1 == 0 { '-' } else { '_' })
                    .collect();
                (format!("src/{separators}x/A.mr"), "")
            })
            .collect();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_str(), *text))
            .collect();
        let db = TestDb::new();
        let project = app(&db, &files);
        let started = std::time::Instant::now();
        let problems = def_map(&db, project).folder_problems().len();
        let took = started.elapsed();
        assert_eq!(problems, 4_095);
        assert!(took < limit, "took {took:?}");
    }

    #[test]
    fn entry_points() {
        let db = TestDb::new();
        let entry = |files: &[(&str, &str)]| {
            let project = app(&db, files);
            (
                def_map(&db, project).entry_point(),
                codes(diagnostics(&db, project)),
            )
        };
        let (point, reported) = entry(&[("src/Program.mr", "let x = 1;\nHelper() {}\n")]);
        assert!(matches!(point, EntryPoint::Statements(_)), "{point:?}");
        assert!(reported.is_empty());

        // Only a function counts, not a type named `Main`.
        let (point, _) = entry(&[("src/Program.mr", "let x = 1;\nclass Main {}\n")]);
        assert!(matches!(point, EntryPoint::Statements(_)), "{point:?}");

        let (point, reported) = entry(&[("src/App.mr", "class App {\n    static Main() {}\n}\n")]);
        assert!(matches!(point, EntryPoint::Main(_)), "{point:?}");
        assert!(reported.is_empty());

        // An instance method named `Main` is not an entry point.
        let (point, _) = entry(&[("src/App.mr", "class App {\n    Main() {}\n}\n")]);
        assert_eq!(point, EntryPoint::None);

        let (point, reported) = entry(&[("src/Program.mr", "let x = 1;\nMain() {}\n")]);
        assert_eq!(point, EntryPoint::Conflict);
        assert_eq!(reported, ["MR0124"]);

        let (_, reported) = entry(&[("src/A.mr", "Main() {}\n"), ("src/B.mr", "Main() {}\n")]);
        assert_eq!(reported, ["MR0124"]);

        let (_, reported) = entry(&[
            ("src/Program.mr", "let x = 1;\n"),
            ("src/Util.mr", "let y = 2;\n"),
        ]);
        assert_eq!(reported, ["MR0125"]);

        let lib = db.project(
            "lib",
            ProjectKind::Lib,
            &[("src/Lib.mr", "let x = 1;\n")],
            Vec::new(),
        );
        assert_eq!(def_map(&db, lib).entry_point(), EntryPoint::None);
        assert_eq!(codes(diagnostics(&db, lib)), ["MR0125"]);

        let lib = db.project(
            "lib-attributed",
            ProjectKind::Lib,
            &[("src/Lib.mr", "public struct S {}\n@Cfg(Debug = true) ;\n")],
            Vec::new(),
        );
        let (point, reported) = entry(&[
            ("src/Program.mr", "@Cfg(Debug = true) ;\n"),
            ("src/App.mr", "Main() {}\n"),
        ]);
        let library = codes(diagnostics(&db, lib));
        assert!(library.is_empty(), "{library:?}, {point:?}, {reported:?}");
        assert!(matches!(point, EntryPoint::Main(_)), "{point:?}");
        assert!(reported.is_empty());
    }

    #[test]
    fn a_dotted_root_namespace_is_a_chain() {
        let db = TestDb::new();
        let file = db.file("src/Store/A.mr", "internal class A {}\n");
        let project = Project::new(
            &db,
            "users".into(),
            vec![file],
            "Acme.Users".into(),
            ProjectKind::Lib,
            "src/Program.mr".into(),
            Vec::new(),
            false,
        );
        let map = def_map(&db, project);
        assert_eq!(map.namespace(map.outermost()).name, "Acme");
        assert_eq!(map.namespace_path(map.root()), "Acme.Users");
        assert_eq!(
            resolve(&db, project, "src/Store/A.mr", "Acme.Users.Store.A"),
            Ok("Acme.Users.Store.A".into())
        );
    }
}
