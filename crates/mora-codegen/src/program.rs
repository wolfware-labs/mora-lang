//! Every body reachable from the entry point, with its symbol.

use std::collections::{HashMap, HashSet};

use mora_hir::{
    BodyOwner, EntryPoint, ExtensionMemberId, FnSignature, ItemId, TOP_LEVEL, def_map, entry_point,
    extension_file_scope, extension_receiver, extension_signature, file_scope, instance_fields,
    item_tree, signature,
};
use mora_mir::{Body, Callee, Mir, TerminatorKind, Waiting, mir, waiting};
use mora_span::{Db, Project, SourceFile};

use crate::mangle::{mangle, parameter_segment};

/// A body: the owner it belongs to, and its index in the owner's `Mir::bodies`
/// (0 is the owner's own body).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BodyKey {
    /// The project of the file.
    pub project: Project,
    /// The file that holds the owner.
    pub file: SourceFile,
    /// What the body belongs to.
    pub owner: BodyOwner,
    /// The index in `Mir::bodies`.
    pub local: usize,
}

/// The position of a function in [`Program::functions`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FunctionId(pub u32);

impl FunctionId {
    /// The position as an index into [`Program::functions`].
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// One body to generate code for.
pub struct Function<'db> {
    /// Where the body comes from.
    pub key: BodyKey,
    /// The body.
    pub body: &'db Body,
    /// Its symbol.
    pub symbol: String,
}

/// Where [`Program::collect`] gets the MIR of each body it reaches.
pub trait BodySource {
    /// The MIR of the owner of `key`, whose bodies hold the one `key`
    /// names, or what that owner waits for when a later milestone of the
    /// roadmap lowers it.
    ///
    /// # Errors
    ///
    /// The [`Waiting`] of an owner that this toolchain does not lower yet.
    fn body<'a>(&'a self, db: &'a dyn Db, key: BodyKey) -> Result<&'a Mir, Waiting>;
}

/// The source that lowers each body ([`mir()`]) once [`waiting()`] says no
/// later milestone lowers it.
#[derive(Clone, Copy, Debug, Default)]
pub struct MirSource;

impl BodySource for MirSource {
    fn body<'a>(&'a self, db: &'a dyn Db, key: BodyKey) -> Result<&'a Mir, Waiting> {
        match waiting(db, key.project, key.file, key.owner) {
            Some(waiting) => Err(waiting.clone()),
            None => Ok(mir(db, key.project, key.file, key.owner)),
        }
    }
}

/// Why [`Program::collect`] has no program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CollectError {
    /// The project has no entry point to start from. [`entry_point()`] is
    /// `None`, `Invalid` or `Conflict`. The front end reports the last two.
    NoEntryPoint,
    /// The bodies the entry point reaches that a later milestone lowers,
    /// each once, in the order they are first met; never empty.
    Waiting(Vec<Waiting>),
}

/// The bodies a walk met that a later milestone lowers.
#[derive(Default)]
struct Waits {
    /// Their keys, so each is reported once.
    keys: HashSet<BodyKey>,
    /// What each waits for, in the order they are met.
    waiting: Vec<Waiting>,
}

/// A function a library imports that a program calls (§13.9).
pub struct ExternFunction<'db> {
    /// The `extern` function.
    pub item: ItemId,
    /// Its name in the library.
    pub name: String,
    /// Its signature.
    pub function: &'db FnSignature,
}

/// Every body reachable from the entry point, and every function a library
/// imports that those bodies call (§13.9).
pub struct Program<'db> {
    db: &'db dyn Db,
    functions: Vec<Function<'db>>,
    index: HashMap<BodyKey, FunctionId>,
    entry: FunctionId,
    imports: Vec<ExternFunction<'db>>,
    import_index: HashMap<ItemId, usize>,
}

impl<'db> Program<'db> {
    /// Collects the bodies reachable from the entry point of `project`, and
    /// the imports they call, each once, in the order they are first met,
    /// with the MIR `source` gives. The walk stops at a body that waits for
    /// a later milestone: it is recorded, and a body only it calls is not
    /// reached (§14.7), so that one is reported once the body no longer
    /// waits. Every waiting body a walk of non-waiting bodies reaches is met.
    ///
    /// # Errors
    ///
    /// [`CollectError::NoEntryPoint`] when [`entry_point()`] is `None`,
    /// `Invalid` or `Conflict`. The front end reports the last two.
    /// [`CollectError::Waiting`] with every body met that `source` says a
    /// later milestone lowers.
    pub fn collect(
        db: &'db dyn Db,
        project: Project,
        source: &'db dyn BodySource,
    ) -> Result<Self, CollectError> {
        let entry = match entry_point(db, project) {
            EntryPoint::Statements(file) => BodyKey {
                project,
                file,
                owner: BodyOwner::TopLevel,
                local: 0,
            },
            EntryPoint::Main(item) => item_key(item),
            EntryPoint::None | EntryPoint::Invalid(_) | EntryPoint::Conflict => {
                return Err(CollectError::NoEntryPoint);
            }
        };
        let root = project.root_namespace(db);
        let mut program = Self {
            db,
            functions: Vec::new(),
            index: HashMap::new(),
            entry: FunctionId(0),
            imports: Vec::new(),
            import_index: HashMap::new(),
        };
        let mut waits = Waits::default();
        let mut pending = Vec::new();
        if program.reach(source, entry, root, &mut waits) {
            pending.push(entry);
        }
        while let Some(key) = pending.pop() {
            let caller = program.function(program.index[&key]).body;
            for block in &caller.blocks {
                let TerminatorKind::Call { callee, .. } = &block.terminator.kind else {
                    continue;
                };
                match target_key(db, key, callee) {
                    Some(Target::Body(target))
                        if !program.index.contains_key(&target)
                            && program.reach(source, target, root, &mut waits) =>
                    {
                        pending.push(target);
                    }
                    Some(Target::Import(import)) => program.add_import(import),
                    // A body met before, one that waits, or nothing to
                    // reach.
                    Some(Target::Body(_)) | None => {}
                }
            }
        }
        if waits.waiting.is_empty() {
            unique_symbols(&program.functions);
            Ok(program)
        } else {
            Err(CollectError::Waiting(waits.waiting))
        }
    }

    /// Adds the body `key` with the MIR `source` gives, and returns `true`;
    /// or records what it waits for in `waits`, once, and returns `false`.
    fn reach(
        &mut self,
        source: &'db dyn BodySource,
        key: BodyKey,
        root: &str,
        waits: &mut Waits,
    ) -> bool {
        match source.body(self.db, key) {
            Ok(owner_mir) => {
                self.add(key, root, owner_mir);
                true
            }
            Err(waiting) => {
                if waits.keys.insert(key) {
                    waits.waiting.push(waiting);
                }
                false
            }
        }
    }

    /// A program of the single body `body`, which is also its entry.
    #[cfg(test)]
    pub(crate) fn from_body(
        db: &'db dyn Db,
        project: Project,
        file: SourceFile,
        body: &'db Body,
    ) -> Self {
        let key = BodyKey {
            project,
            file,
            owner: BodyOwner::TopLevel,
            local: 0,
        };
        let mut index = HashMap::new();
        index.insert(key, FunctionId(0));
        Self {
            db,
            functions: vec![Function {
                key,
                body,
                symbol: symbol_of(&body.name, project.root_namespace(db), None, None),
            }],
            index,
            entry: FunctionId(0),
            imports: Vec::new(),
            import_index: HashMap::new(),
        }
    }

    fn add_import(&mut self, import: ExternFunction<'db>) {
        if !self.import_index.contains_key(&import.item) {
            self.import_index.insert(import.item, self.imports.len());
            self.imports.push(import);
        }
    }

    /// Adds the body `key` of `owner_mir`, the MIR of its owner.
    fn add(&mut self, key: BodyKey, root: &str, owner_mir: &'db Mir) {
        let Some(body) = owner_mir.bodies.get(key.local) else {
            panic!("codegen: `{:?}` has no body {}", key.owner, key.local);
        };
        let id = function_id(self.functions.len());
        self.index.insert(key, id);
        let owner = &owner_mir.bodies[0].name;
        let symbol = match extension_segments(self.db, key) {
            // A local function's name follows its owner's.
            Some(mut segments) => {
                let local = body.name.strip_prefix(owner.as_str()).unwrap_or_default();
                segments.extend(local.split('.').skip(1).map(str::to_owned));
                mangle(segments.iter().map(String::as_str))
            }
            // A local function's name starts with its owner's, whose last
            // segment the function's parameter types follow.
            None => {
                let function = function_segment(self.db, key)
                    .map(|segment| (owner.split('.').count() - 1, segment));
                symbol_of(&body.name, root, function, file_segment(self.db, key))
            }
        };
        self.functions.push(Function { key, body, symbol });
    }

    /// The database the program was collected from.
    pub fn db(&self) -> &'db dyn Db {
        self.db
    }

    /// Every function; the entry first.
    pub fn functions(&self) -> &[Function<'db>] {
        &self.functions
    }

    /// The function `id`.
    ///
    /// # Panics
    ///
    /// When `id` is not a function of this program.
    pub fn function(&self, id: FunctionId) -> &Function<'db> {
        &self.functions[id.index()]
    }

    /// The entry point.
    pub fn entry(&self) -> FunctionId {
        self.entry
    }

    /// The function `caller` reaches through `callee`; `None` for an import.
    pub fn callee(&self, caller: FunctionId, callee: &Callee) -> Option<FunctionId> {
        let from = self.functions.get(caller.index())?.key;
        match target_key(self.db, from, callee)? {
            Target::Body(target) => self.index.get(&target).copied(),
            Target::Import(..) => None,
        }
    }

    /// The functions a library imports that the program calls (§13.9).
    pub fn imports(&self) -> &[ExternFunction<'db>] {
        &self.imports
    }

    /// The position in [`Program::imports`] of the import `callee` names;
    /// `None` for any other callee.
    pub fn import(&self, callee: &Callee) -> Option<usize> {
        match callee {
            Callee::Item(item) => self.import_index.get(item).copied(),
            Callee::Local(_) | Callee::Initializer(..) | Callee::Extension(_) => None,
        }
    }
}

/// The id of the function at position `position`.
///
/// # Panics
///
/// When there are more functions than ids.
fn function_id(position: usize) -> FunctionId {
    let Ok(id) = u32::try_from(position) else {
        panic!("codegen: a program cannot have {position} functions");
    };
    FunctionId(id)
}

fn item_key(item: ItemId) -> BodyKey {
    BodyKey {
        project: item.project,
        file: item.file,
        owner: BodyOwner::Item(item.item),
        local: 0,
    }
}

/// What a call reaches.
enum Target<'db> {
    /// A body of a project.
    Body(BodyKey),
    /// An `extern` function, which has no body (§13.9).
    Import(ExternFunction<'db>),
}

/// What `callee` names when called from `from`.
///
/// # Panics
///
/// With an internal error for an `extern` function without a recognized
/// `@Import`, which a checked program does not have: only `Std` declares
/// them, and one without is `MR0451` there.
fn target_key<'db>(db: &'db dyn Db, from: BodyKey, callee: &Callee) -> Option<Target<'db>> {
    let body = match callee {
        Callee::Item(item) => {
            let declared = item_tree(db, item.file).item(item.item);
            // Lowering calls an item only when it is a function.
            if declared.is_extern
                && let Some(function) = signature(db, *item).as_function()
            {
                let Some(import) = &declared.import else {
                    panic!(
                        "codegen: the extern function `{}` imports nothing",
                        declared.name
                    );
                };
                return Some(Target::Import(ExternFunction {
                    item: *item,
                    name: import.name.clone(),
                    function,
                }));
            }
            item_key(*item)
        }
        Callee::Local(local) => BodyKey {
            local: *local,
            ..from
        },
        Callee::Initializer(item, n) => {
            let (index, _) = instance_fields(db, *item).nth(*n as usize)?;
            BodyKey {
                project: item.project,
                file: item.file,
                owner: BodyOwner::Value(item.item, index),
                local: 0,
            }
        }
        Callee::Extension(member) => BodyKey {
            project: member.project,
            file: member.file,
            owner: member.owner(),
            local: 0,
        },
    };
    Some(Target::Body(body))
}

/// Checks that no two of `functions` share a symbol, which would make the
/// object hold two functions of one name (§13.7).
///
/// # Panics
///
/// With an internal error that names the symbol and both bodies, when two
/// functions share one.
fn unique_symbols(functions: &[Function<'_>]) {
    let mut seen: HashMap<&str, &Function<'_>> = HashMap::with_capacity(functions.len());
    for function in functions {
        if let Some(other) = seen.insert(function.symbol.as_str(), function) {
            panic!(
                "internal error collecting the program: {} names both {} and {}",
                function.symbol, other.body.name, function.body.name
            );
        }
    }
}

/// The symbol of a body named `name`. A body in the top-level statements is
/// named below `top-level`, which stands for the root namespace. `function`
/// replaces the segment at its position, that of a declared function, with
/// the one that holds its parameter types; `file` goes in at its position,
/// after the namespace, for a declaration visible only in its file.
fn symbol_of(
    name: &str,
    root: &str,
    function: Option<(usize, String)>,
    file: Option<(usize, String)>,
) -> String {
    let mut segments: Vec<&str> = name.split('.').collect();
    if let Some((index, segment)) = &function {
        segments[*index] = segment;
    }
    if let Some((index, segment)) = &file {
        segments.insert(*index, segment);
    }
    if segments.first() == Some(&TOP_LEVEL) {
        mangle(root.split('.').chain(segments))
    } else {
        mangle(segments)
    }
}

/// The segment of the declared function, member or namespace function, that
/// owns `key`: its name and its parameter types (§13.7), so that its
/// overloads, those it has and those added later, get symbols of their own;
/// `None` for the entry point `Main`, which keeps its bare name, and for any
/// other body.
fn function_segment(db: &dyn Db, key: BodyKey) -> Option<String> {
    let BodyOwner::Item(idx) = key.owner else {
        return None;
    };
    let id = ItemId {
        project: key.project,
        file: key.file,
        item: idx,
    };
    if entry_point(db, key.project) == EntryPoint::Main(id) {
        return None;
    }
    let function = signature(db, id).as_function()?;
    Some(parameter_segment(
        &item_tree(db, key.file).item(idx).name,
        function.params.iter().map(|param| &param.ty),
        db,
    ))
}

/// The segment `file(<path>)` that the symbol of a body of a declaration
/// visible only in its file holds (§13.7), so that two such declarations
/// of one name in two files of a namespace get symbols of their own, with
/// its position: after the segments of the namespace. `None` for a body of
/// any other declaration, and for an extension member, which
/// [`extension_segments`] names.
fn file_segment(db: &dyn Db, key: BodyKey) -> Option<(usize, String)> {
    let item = match key.owner {
        BodyOwner::Item(item) | BodyOwner::Value(item, _) | BodyOwner::Member(item, _) => item,
        BodyOwner::TopLevel | BodyOwner::Extension(..) => return None,
    };
    let file = file_scope(
        db,
        ItemId {
            project: key.project,
            file: key.file,
            item,
        },
    )?;
    let map = def_map(db, key.project);
    let namespace = map.namespace_path(map.file_namespace(file)?);
    Some((namespace.split('.').count(), file_text(db, file)))
}

/// The segment of `file` in a symbol: `file` and its path in its project
/// between parentheses, as in `file(src/Tools.mr)` (§13.7).
fn file_text(db: &dyn Db, file: SourceFile) -> String {
    format!("file({})", file.path(db))
}

/// The segments that name the extension member that owns `key` (§13.7):
/// those of its namespace, that of its file when it is visible only there
/// ([`file_text`]), the segment of its block, [`extension_segment`], and its
/// own, which adds its parameter types for a method, as a declared
/// function's does, and is its name for a getter; `None` for any other body.
fn extension_segments(db: &dyn Db, key: BodyKey) -> Option<Vec<String>> {
    let BodyOwner::Extension(block, index @ 1..) = key.owner else {
        return None;
    };
    let member = ExtensionMemberId {
        project: key.project,
        file: key.file,
        block,
        member: index,
    };
    let map = def_map(db, key.project);
    let namespace = map.namespace_path(map.file_namespace(key.file)?);
    let mut segments: Vec<String> = namespace.split('.').map(str::to_owned).collect();
    segments.extend(extension_file_scope(db, member).map(|file| file_text(db, file)));
    segments.push(extension_segment(db, member));
    let declared = item_tree(db, key.file)
        .extensions()
        .get(block as usize)?
        .members
        .get(index as usize - 1)?;
    segments.push(if declared.is_method {
        let function = extension_signature(db, member);
        parameter_segment(
            &declared.name,
            function.params.iter().map(|param| &param.ty),
            db,
        )
    } else {
        declared.name.clone()
    });
    Some(segments)
}

/// The segment of the block of `member`: `extension` and its receiver type
/// between parentheses, written as a parameter type is, as in
/// `extension(string)` (§13.7).
fn extension_segment(db: &dyn Db, member: ExtensionMemberId) -> String {
    parameter_segment("extension", extension_receiver(db, member).iter(), db)
}

#[cfg(test)]
mod tests {
    use mora_hir::test_support::TestDb;
    use mora_mir::Callee;
    use mora_span::ProjectKind;

    use super::*;
    use crate::test_util::{app_of, app_of_files, app_with_std, symbol};

    fn symbols(program: &Program<'_>) -> Vec<String> {
        program
            .functions()
            .iter()
            .map(|f| f.symbol.clone())
            .collect()
    }

    #[test]
    fn collect_starts_at_the_top_level_statements() {
        let db = TestDb::default();
        let project = app_of(&db, "F(): int => 1;\nF();\n");
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let entry = program.function(program.entry());
        assert_eq!(entry.symbol, mangle(["UsersApi", "top-level"]));
        assert!(symbols(&program).contains(&symbol("F()")));
    }

    #[test]
    fn collect_starts_at_main() {
        let db = TestDb::default();
        let project = app_of(&db, "Main(): int { return 7; }\n");
        let program = Program::collect(&db, project, &MirSource).unwrap();
        assert_eq!(program.functions().len(), 1);
        assert_eq!(program.functions()[0].symbol, symbol("Main"));
        assert_eq!(program.entry(), FunctionId(0));
    }

    #[test]
    fn collect_refuses_a_main_that_is_not_an_entry_point() {
        let db = TestDb::default();
        let project = mora_hir::test_support::app(&db, &[("src/Program.mr", "Main(x: int) { }\n")]);
        assert!(matches!(
            Program::collect(&db, project, &MirSource),
            Err(CollectError::NoEntryPoint)
        ));
    }

    #[test]
    fn a_library_has_no_entry_point() {
        let db = TestDb::default();
        let project = db.project(
            "lib",
            ProjectKind::Lib,
            &[("src/Lib.mr", "F(): int => 1;\n")],
            Vec::new(),
        );
        assert!(matches!(
            Program::collect(&db, project, &MirSource),
            Err(CollectError::NoEntryPoint)
        ));
    }

    #[test]
    fn collect_skips_bodies_nothing_calls() {
        let db = TestDb::default();
        let project = app_of(&db, "Unused() { let a = new int[3]; }\nlet x = 1;\n");
        let program = Program::collect(&db, project, &MirSource).unwrap();
        assert_eq!(program.functions().len(), 1);
    }

    #[test]
    fn collect_follows_local_functions_and_field_initializers() {
        let db = TestDb::default();
        let project = app_of(
            &db,
            "struct P { public X: int = 4; public Y: int; }\nOuter(y: int): int { Inner(): int => 3; let p = new P { Y = y }; return Inner() + p.X; }\nOuter(1);\n",
        );
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let symbols = symbols(&program);
        assert!(symbols.contains(&symbol("Outer(int)")), "{symbols:?}");
        assert!(
            symbols.contains(&mangle(["UsersApi", "Outer(int)", "Inner"])),
            "{symbols:?}"
        );
        assert!(
            symbols.contains(&mangle(["UsersApi", "P", "X"])),
            "{symbols:?}"
        );
    }

    #[test]
    fn a_local_function_of_the_top_level_statements_has_the_root_prefix() {
        let db = TestDb::default();
        let project = app_of(&db, "if true { Helper(): int => 2; let x = Helper(); }\n");
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let symbols = symbols(&program);
        assert!(
            symbols.contains(&mangle(["UsersApi", "top-level", "Helper"])),
            "{symbols:?}"
        );
    }

    #[test]
    fn an_extension_member_is_named_after_its_namespace_and_receiver_type() {
        let db = TestDb::default();
        let std = "public extension (s: string) {\n    public Length: int => 3;\n}\n\
                   public extension (v: int) {\n    public ToString(): string => \"1\";\n}\n";
        let text = "struct P {\n    public X: int;\n}\n\
                    extension (p: P) {\n    public Times(k: int): int {\n        \
                    L(): int => 2;\n        return p.X * k * L();\n    }\n}\n\
                    extension (t: (A: int, B: int)) {\n    public Sum: int => 3;\n}\n\
                    let n = \"ab\".Length;\nlet s = 1.ToString();\n\
                    let m = new P { X = 2 }.Times(3);\nlet u = (1, 2).Sum;\n";
        let project = app_with_std(&db, std, text);
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let symbols = symbols(&program);
        // The spec's examples (§13.7): a getter is its name, a method its
        // name and parameter types.
        for expected in [
            "_M3Std17extension(string)6LengthE",
            "_M3Std14extension(int)10ToString()E",
            "_M8UsersApi20extension((int,int))3SumE",
        ] {
            assert!(
                symbols.iter().any(|s| s == expected),
                "{expected} in {symbols:?}"
            );
        }
        // A struct is its full name; a local function follows its owner's
        // segments.
        for expected in [
            mangle(["UsersApi", "extension(UsersApi.P)", "Times(int)"]),
            mangle(["UsersApi", "extension(UsersApi.P)", "Times(int)", "L"]),
        ] {
            assert!(symbols.contains(&expected), "{expected} in {symbols:?}");
        }
    }

    #[test]
    fn a_file_declaration_has_its_file_in_its_symbol() {
        // Two files declare a `file` function, a member of a `file` block
        // and a `file` struct of one name each (§6.9, §13.7).
        let file = |name: &str| {
            format!(
                "file Helper(x: int): int => x;\nfile extension (v: int) {{\n    \
                 public Twice(): int => v;\n}}\nfile struct P {{\n    \
                 public M(): int => 1;\n}}\ninternal {name}(): int => \
                 Helper(1) + 6.Twice() + new P {{}}.M();\n"
            )
        };
        let (a, b) = (file("A"), file("B"));
        let db = TestDb::default();
        let project = app_of_files(
            &db,
            &[
                ("src/Program.mr", "let n = A() + B();\n"),
                ("src/A.mr", &a),
                ("src/B.mr", &b),
            ],
        );
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let both = symbols(&program);
        for path in ["src/A.mr", "src/B.mr"] {
            let file = format!("file({path})");
            for expected in [
                mangle(["UsersApi", &file, "Helper(int)"]),
                mangle(["UsersApi", &file, "extension(int)", "Twice()"]),
                mangle(["UsersApi", &file, "P", "M()"]),
            ] {
                assert!(both.contains(&expected), "{expected} in {both:?}");
            }
        }
        // The spec's example (§13.7).
        let db = TestDb::default();
        let project = app_of_files(
            &db,
            &[
                ("src/Program.mr", "let n = Tools();\n"),
                (
                    "src/Tools.mr",
                    "file Helper(x: int): int => x;\ninternal Tools(): int => Helper(1);\n",
                ),
            ],
        );
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let tools = symbols(&program);
        let expected = "_M8UsersApi18file(src/Tools.mr)11Helper(int)E";
        assert!(
            tools.iter().any(|s| s == expected),
            "{expected} in {tools:?}"
        );
    }

    #[test]
    fn the_members_of_two_blocks_of_one_type_get_symbols_of_their_own() {
        // Two blocks of `int` in one namespace: different members, and
        // overloads of one name across the blocks (§6.9, §13.7).
        let db = TestDb::default();
        let text = "extension (v: int) {\n    public Twice(): int => v * 2;\n    \
                    public F(): int => v;\n}\n\
                    extension (w: int) {\n    public Half: int => w / 2;\n    \
                    public F(s: string): int => w;\n}\n\
                    let a = 1.Twice();\nlet b = 1.Half;\nlet c = 1.F();\nlet d = 1.F(\"x\");\n";
        let project = app_of(&db, text);
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let symbols = symbols(&program);
        let members: Vec<&String> = symbols
            .iter()
            .filter(|symbol| symbol.contains("extension(int)"))
            .collect();
        for expected in [
            mangle(["UsersApi", "extension(int)", "Twice()"]),
            mangle(["UsersApi", "extension(int)", "Half"]),
            mangle(["UsersApi", "extension(int)", "F()"]),
            mangle(["UsersApi", "extension(int)", "F(string)"]),
        ] {
            assert!(members.contains(&&expected), "{expected} in {members:?}");
        }
        assert_eq!(members.len(), 4, "{members:?}");
    }

    #[test]
    fn callee_maps_calls_to_collected_functions() {
        let db = TestDb::default();
        let project = app_of(&db, "F(): int => 1;\nF();\n");
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let top = program.entry();
        let calls: Vec<&Callee> = program.functions()[0]
            .body
            .blocks
            .iter()
            .filter_map(|b| match &b.terminator.kind {
                TerminatorKind::Call { callee, .. } => Some(callee),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 1);
        let target = program.callee(top, calls[0]).unwrap();
        assert_eq!(program.function(target).symbol, symbol("F()"));
    }

    /// A standard library whose `Length` calls the runtime's
    /// `mora_rt_string_length` through an import, twice.
    const LENGTH_STD: &str = "@Import(Lib = \"mora_rt\", Name = \"mora_rt_string_length\")\n\
                              internal extern Len(s: string): int;\n\
                              public Length(s: string): int => Len(s) + Len(s) - Len(s);\n";

    #[test]
    fn collect_records_an_import_once_instead_of_a_body() {
        let db = TestDb::default();
        let project = app_with_std(&db, LENGTH_STD, "Main(): int => Std.Length(\"abc\");\n");
        let program = Program::collect(&db, project, &MirSource).unwrap();
        assert_eq!(
            symbols(&program),
            [symbol("Main"), mangle(["Std", "Length(string)"])]
        );
        let imports: Vec<&str> = program
            .imports()
            .iter()
            .map(|import| import.name.as_str())
            .collect();
        assert_eq!(imports, ["mora_rt_string_length"]);
        // Each call of the import reaches it, and no function.
        let length = FunctionId(1);
        let calls: Vec<&Callee> = program
            .function(length)
            .body
            .blocks
            .iter()
            .filter_map(|b| match &b.terminator.kind {
                TerminatorKind::Call { callee, .. } => Some(callee),
                _ => None,
            })
            .collect();
        assert_eq!(calls.len(), 3);
        for callee in calls {
            assert_eq!(program.callee(length, callee), None);
            assert_eq!(program.import(callee), Some(0));
        }
        // `Main` calls `Length`, a body, first.
        let main = program.function(program.entry()).body;
        let first = &main.blocks[0].terminator.kind;
        assert!(
            matches!(first, TerminatorKind::Call { callee, .. } if program.import(callee).is_none()),
            "{first:?}"
        );
    }

    #[test]
    fn from_body_makes_a_one_function_program() {
        let db = TestDb::default();
        let project = app_of(&db, "Main(): int { return 7; }\n");
        let full = Program::collect(&db, project, &MirSource).unwrap();
        let f = &full.functions()[0];
        let single = Program::from_body(&db, f.key.project, f.key.file, f.body);
        assert_eq!(single.functions()[0].symbol, symbol("Main"));
        assert_eq!(single.entry(), FunctionId(0));
    }

    #[test]
    fn callee_resolves_local_functions_and_initializers() {
        let db = TestDb::default();
        let project = app_of(
            &db,
            "struct P { public X: int = 4; public Y: int; }\nOuter(y: int): int { Inner(): int => 3; let p = new P { Y = y }; return Inner() + p.X; }\nOuter(1);\n",
        );
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let outer = program
            .functions()
            .iter()
            .position(|f| f.symbol == symbol("Outer(int)"))
            .unwrap();
        let outer_id = FunctionId(u32::try_from(outer).unwrap());
        let mut resolved = Vec::new();
        for block in &program.functions()[outer].body.blocks {
            if let TerminatorKind::Call { callee, .. } = &block.terminator.kind {
                let id = program.callee(outer_id, callee).unwrap();
                resolved.push(program.function(id).symbol.clone());
            }
        }
        assert!(
            resolved.contains(&mangle(["UsersApi", "Outer(int)", "Inner"])),
            "{resolved:?}"
        );
        assert!(
            resolved.contains(&mangle(["UsersApi", "P", "X"])),
            "{resolved:?}"
        );
        assert_eq!(program.callee(FunctionId(999), &Callee::Local(0)), None);
        assert_eq!(program.callee(outer_id, &Callee::Local(0)), Some(outer_id));
    }

    #[test]
    fn functions_add_their_parameter_types_to_their_segment() {
        let db = TestDb::default();
        let project = app_of(
            &db,
            "struct P {\n    public X: int;\n    G(): int => 1;\n    G(x: int): int => x;\n    H(): int => 2;\n}\n\
             F(x: int): int { Inner(): int => 1; return Inner(); }\n\
             F(p: P, t: (a: int, b: (string,))): int { Inner(): int => 2; return Inner(); }\n\
             One(): int => 1;\n\
             S(s: string): int => 1;\n\
             let p = new P { X = 1 };\n\
             let x = F(1) + F(p, (1, (\"s\",))) + One() + S(\"s\") + p.G() + p.G(2) + p.H();\n",
        );
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let symbols = symbols(&program);
        for wanted in [
            mangle(["UsersApi", "F(int)"]),
            mangle(["UsersApi", "F(int)", "Inner"]),
            mangle(["UsersApi", "F(UsersApi.P,(int,(string,)))"]),
            mangle(["UsersApi", "F(UsersApi.P,(int,(string,)))", "Inner"]),
            mangle(["UsersApi", "P", "G()"]),
            mangle(["UsersApi", "P", "G(int)"]),
            mangle(["UsersApi", "P", "H()"]),
            symbol("One()"),
            symbol("S(string)"),
        ] {
            assert!(symbols.contains(&wanted), "{wanted} not in {symbols:?}");
        }
    }

    #[test]
    fn symbols_prefix_a_dotted_root_namespace() {
        assert_eq!(
            symbol_of("top-level.Helper", "Acme.Users", None, None),
            mangle(["Acme", "Users", "top-level", "Helper"])
        );
        assert_eq!(
            symbol_of("top-level", "Acme.Users", None, None),
            mangle(["Acme", "Users", "top-level"])
        );
        assert_eq!(
            symbol_of("A.B.C", "Acme.Users", None, None),
            mangle(["A", "B", "C"])
        );
    }

    #[test]
    fn collect_records_each_reached_waiting_body_once() {
        let db = TestDb::default();
        let project = app_of(
            &db,
            "A(): int {\n    let xs = new int[2];\n    return 1;\n}\n\
             Unused(): int {\n    let ys = new int[1];\n    return 2;\n}\n\
             let n = A() + A();\n",
        );
        let collected = Program::collect(&db, project, &MirSource);
        let described = |waiting: &[Waiting]| -> Vec<String> {
            waiting
                .iter()
                .map(|w| format!("{} until {}", w.what, w.milestone))
                .collect()
        };
        assert!(
            matches!(&collected, Err(CollectError::Waiting(waiting))
                if described(waiting) == ["an array creation until M2.3"]),
            "`A` waits for arrays: {:?}",
            collected.as_ref().err()
        );
    }

    /// A source that answers every body with what it waits for.
    struct AllWaiting;

    impl BodySource for AllWaiting {
        fn body<'a>(&'a self, db: &'a dyn Db, key: BodyKey) -> Result<&'a Mir, Waiting> {
            Err(Waiting {
                what: "everything".to_owned(),
                milestone: mora_mir::RESULTS,
                span: mora_span::Span::new(key.file.id(db), mora_span::TextRange::default()),
            })
        }
    }

    #[test]
    fn collect_asks_its_source_for_each_body() {
        let db = TestDb::default();
        let project = app_of(&db, "F(): int => 1;\nF();\n");
        let collected = Program::collect(&db, project, &AllWaiting);
        // The entry point waits, so nothing it calls is reached.
        assert!(
            matches!(&collected, Err(CollectError::Waiting(waiting))
                if waiting.iter().map(|w| w.what.as_str()).eq(["everything"])),
            "the source answers that every body waits: {:?}",
            collected.as_ref().err()
        );
    }

    #[test]
    fn two_bodies_that_get_one_symbol_are_an_internal_error() {
        let db = TestDb::default();
        let project = app_of(&db, "F(): int => 1;\nF();\n");
        let mut program = Program::collect(&db, project, &MirSource).unwrap();
        assert_eq!(program.functions().len(), 2);
        let symbol = program.functions[0].symbol.clone();
        program.functions[1].symbol.clone_from(&symbol);
        let (first, second) = (
            program.functions[0].body.name.clone(),
            program.functions[1].body.name.clone(),
        );
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            unique_symbols(&program.functions);
        }))
        .expect_err("two functions share a symbol");
        let message = failed.downcast_ref::<String>().cloned().unwrap_or_default();
        assert_eq!(
            message,
            format!(
                "internal error collecting the program: {symbol} names both {first} and {second}"
            )
        );
    }

    #[test]
    fn the_symbols_of_a_collected_program_are_all_different() {
        let db = TestDb::default();
        let project = app_of(
            &db,
            "F(x: int): int => x;\nF(s: string): int => 1;\nF(1) + F(\"a\");\n",
        );
        let program = Program::collect(&db, project, &MirSource).unwrap();
        let all = symbols(&program);
        let different: HashSet<&String> = all.iter().collect();
        assert_eq!(different.len(), all.len(), "{all:?}");
        assert!(all.len() >= 3, "{all:?}");
    }

    #[test]
    #[should_panic(expected = "has no body 99")]
    fn a_missing_local_body_is_an_internal_error() {
        let db = TestDb::default();
        let project = app_of(&db, "Main(): int { return 7; }\n");
        let mut program = Program::collect(&db, project, &MirSource).unwrap();
        let key = BodyKey {
            local: 99,
            ..program.functions()[0].key
        };
        let owner_mir = mir(&db, key.project, key.file, key.owner);
        program.add(key, "UsersApi", owner_mir);
    }

    #[test]
    #[should_panic(expected = "cannot have")]
    fn too_many_functions_is_an_internal_error() {
        function_id(usize::MAX);
    }
}
