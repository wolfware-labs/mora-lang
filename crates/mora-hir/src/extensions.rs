//! Extension members (§6.9): where they are, found by name.
//!
//! An extension block declares no item. Its members are numbered as their
//! bodies are, `BodyOwner::Extension(block, member)`, and each namespace has
//! an index of them by name, which a member access whose receiver's type
//! does not declare the name looks in.

use mora_span::{Db, Project, SourceFile};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::bodies::{BodyOwner, body, body_resolution};
use crate::defs::{NamespaceId, def_map};
use crate::inference::{same, same_parameter_types};
use crate::items::{ExtensionDecl, ExtensionMember, Visibility, item_tree};
use crate::resolve::visible_together;
use crate::ty::{FnSignature, Param, ParamMode, Ty};

/// A method or a getter of an extension block: the body owner
/// `BodyOwner::Extension(block, member)` of `file`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExtensionMemberId {
    /// The project the file belongs to.
    pub project: Project,
    /// The file that declares the block.
    pub file: SourceFile,
    /// The block's position among the file's extension blocks.
    pub block: u32,
    /// The member's position in the block, counting from 1.
    pub member: u32,
}

impl ExtensionMemberId {
    /// The owner of the member's body.
    pub fn owner(self) -> BodyOwner {
        BodyOwner::Extension(self.block, self.member)
    }

    /// The owner of the body of its block, which declares the receiver.
    pub fn block_owner(self) -> BodyOwner {
        BodyOwner::Extension(self.block, 0)
    }
}

/// What the item tree says about the block of `member`.
pub(crate) fn extension_block(db: &dyn Db, member: ExtensionMemberId) -> &ExtensionDecl {
    &item_tree(db, member.file).extensions()[member.block as usize]
}

/// What the item tree says about `member`.
pub(crate) fn extension_member(db: &dyn Db, member: ExtensionMemberId) -> &ExtensionMember {
    &extension_block(db, member).members[member.member as usize - 1]
}

/// The type of the receiver of the block of `member`, which the block's
/// own body resolves; `None` when the block declares no receiver.
pub fn extension_receiver(db: &dyn Db, member: ExtensionMemberId) -> Option<Ty> {
    let owner = member.block_owner();
    let block = body(db, member.file, owner);
    let ty = block.locals[*block.params.first()?].ty?;
    Some(body_resolution(db, member.project, member.file, owner).written(ty))
}

/// Who can see `member` (§4.5, §6.9): its own visibility narrowed by its
/// block's. A `private` block is its file's, as a `private` item at
/// namespace level is; a `private` member is visible only inside its
/// block.
pub(crate) fn extension_visibility(db: &dyn Db, member: ExtensionMemberId) -> Visibility {
    let block = extension_block(db, member).visibility.max(Visibility::File);
    extension_member(db, member).visibility.min(block)
}

/// The file that `member` is visible in alone, `None` when it is visible
/// more widely (§4.5): the file of a member of a `file` or `private`
/// block, or that is `file` or `private` itself.
pub fn extension_file_scope(db: &dyn Db, member: ExtensionMemberId) -> Option<SourceFile> {
    if extension_visibility(db, member) <= Visibility::File {
        Some(member.file)
    } else {
        None
    }
}

/// The signature of `member` (§6.9): the receiver's mode from the block,
/// and the parameters and the return type, or a getter's type, from the
/// member's own body, which declares them.
pub fn extension_signature(db: &dyn Db, member: ExtensionMemberId) -> &FnSignature {
    member_signature(db, member.project, member.file, member.block, member.member)
}

#[salsa::tracked(returns(ref))]
fn member_signature(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    block: u32,
    member: u32,
) -> FnSignature {
    let id = ExtensionMemberId {
        project,
        file,
        block,
        member,
    };
    let header = body(db, file, id.block_owner());
    let owner = id.owner();
    let body = body(db, file, owner);
    let resolution = body_resolution(db, project, file, owner);
    // The member declares the receiver first when its block does: both
    // read the one parameter of the block.
    let receivers = header.params.len().min(1);
    let params = body
        .params
        .iter()
        .zip(&body.modes)
        .zip(&body.is_params)
        .skip(receivers)
        .map(|((&local, &mode), &is_params)| {
            let data = &body.locals[local];
            Param {
                name: data.name.clone(),
                mode,
                is_params,
                has_default: body.defaults.iter().any(|&(param, _)| param == local),
                ty: data.ty.map_or(Ty::Error, |ty| resolution.written(ty)),
            }
        })
        .collect();
    let data = extension_member(db, id);
    FnSignature {
        params,
        ret: resolution.return_type(body.ret),
        is_async: body.is_async,
        is_generic: data.is_generic,
        receiver: Some(header.modes.first().copied().unwrap_or(ParamMode::In)),
        no_return: data.no_return,
    }
}

/// A member in the index of a namespace ([`extension_members`]), with the
/// receiver type of its block ([`extension_receiver`]), which a lookup
/// compares with the type of the value before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IndexedMember {
    /// The member.
    pub(crate) member: ExtensionMemberId,
    /// The type of its block's receiver; `None` when the block declares
    /// none.
    pub(crate) receiver: Option<Ty>,
}

/// The members of the extension blocks that the files of `namespace`
/// declare, by name, in the order of the files and then of the text. A
/// generic block waits for generics (§8.1), and a member without a name is
/// not found.
#[salsa::tracked(returns(ref))]
pub(crate) fn extension_members(
    db: &dyn Db,
    project: Project,
    namespace: NamespaceId,
) -> FxHashMap<String, Vec<IndexedMember>> {
    let map = def_map(db, project);
    let mut index: FxHashMap<String, Vec<IndexedMember>> = FxHashMap::default();
    for file in map.files() {
        if map.file_namespace(file) != Some(namespace) {
            continue;
        }
        for (block, decl) in (0u32..).zip(item_tree(db, file).extensions()) {
            if decl.is_generic {
                continue;
            }
            let named = (1u32..)
                .zip(&decl.members)
                .filter(|(_, data)| !data.name.is_empty());
            let mut receiver = None;
            for (member, data) in named {
                let member = ExtensionMemberId {
                    project,
                    file,
                    block,
                    member,
                };
                // The members of one block share its receiver.
                let receiver = receiver
                    .get_or_insert_with(|| extension_receiver(db, member))
                    .clone();
                index
                    .entry(data.name.clone())
                    .or_default()
                    .push(IndexedMember { member, receiver });
            }
        }
    }
    index
}

/// Whether `later`, an extension member of the same name declared after
/// `earlier` in the same namespace, declares that name again (§6.9): the
/// non-generic blocks of one receiver type in one namespace share one set
/// of names, as the members of one type do, so only two methods whose
/// parameter types differ, or one of them generic, may share it, as
/// overloads. Two such bodies would otherwise share a symbol (§13.7). Two
/// members that are never visible together ([`visible_together`]), each
/// visible only in its own file, do not share the set.
pub(crate) fn declares_again(
    db: &dyn Db,
    earlier: ExtensionMemberId,
    later: ExtensionMemberId,
) -> bool {
    let scopes = (
        extension_file_scope(db, earlier),
        extension_file_scope(db, later),
    );
    if !visible_together(scopes.0, scopes.1) {
        return false;
    }
    let (Some(first), Some(second)) = (
        extension_receiver(db, earlier),
        extension_receiver(db, later),
    ) else {
        return false;
    };
    if !same(&first, &second) {
        return false;
    }
    let (first_data, second_data) = (extension_member(db, earlier), extension_member(db, later));
    if !(first_data.is_method && second_data.is_method) {
        return true;
    }
    same_parameter_types(
        extension_signature(db, earlier),
        extension_signature(db, later),
    )
}

/// The names of the members of the generic extension blocks that the
/// files of `namespace` declare, which the lookup does not find until
/// generics (§8.1): a member access of one of them is no mistake yet.
#[salsa::tracked(returns(ref))]
pub(crate) fn generic_extension_names(
    db: &dyn Db,
    project: Project,
    namespace: NamespaceId,
) -> FxHashSet<String> {
    let map = def_map(db, project);
    map.files()
        .filter(|&file| map.file_namespace(file) == Some(namespace))
        .flat_map(|file| item_tree(db, file).extensions())
        .filter(|decl| decl.is_generic)
        .flat_map(|decl| decl.members.iter().map(|member| member.name.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use mora_span::SourceFile;

    use super::*;
    use crate::test_db::{TestDb, app, codes, file_named};
    use crate::{
        BodyOwner, Callee, Expr, STD, body, diagnostics, hir_dump, infer, item_text, owner_name,
        ty_name,
    };

    /// What the top-level statements of `src/Program.mr` give, among
    /// `files`, in an app whose standard library is `std` when there is one.
    struct Checked {
        /// The codes the app reports.
        codes: Vec<String>,
        /// Each local of the top-level statements, as `name: type`.
        locals: Vec<String>,
        /// What each call and member access with a callee calls, as
        /// `name -> callee`.
        callees: Vec<String>,
    }

    fn checked(std: Option<&str>, files: &[(&str, &str)]) -> Checked {
        let db = TestDb::new();
        let dependencies = std
            .map(|text| mora_span::Dependency {
                name: STD.into(),
                project: db.std_project(&[("src/Lib.mr", text)]),
            })
            .into_iter()
            .collect();
        let project = db.project("app", mora_span::ProjectKind::App, files, dependencies);
        let file = file_named(&db, project, "src/Program.mr");
        let owner = BodyOwner::TopLevel;
        let body = body(&db, file, owner);
        let inference = infer(&db, project, file, owner);
        let locals = body
            .locals
            .iter()
            .map(|(local, data)| {
                let ty = inference
                    .local(local)
                    .map_or_else(|| "?".to_owned(), |ty| ty_name(&db, ty));
                format!("{}: {ty}", data.name)
            })
            .collect();
        let callees = body
            .exprs
            .iter()
            .filter_map(|(id, expr)| {
                let name = match expr {
                    Expr::Member { name, .. } => name.clone(),
                    Expr::Call { callee, .. } => match &body.exprs[*callee] {
                        Expr::Member { name, .. } => format!("{name}()"),
                        _ => "call".to_owned(),
                    },
                    _ => return None,
                };
                let callee = match inference.callee(id)? {
                    Callee::Item(item) => item_text(&db, item),
                    Callee::Local(_) => "local".to_owned(),
                    Callee::Extension(member) => {
                        owner_name(&db, member.project, member.file, member.owner())
                    }
                };
                Some(format!("{name} -> {callee}"))
            })
            .collect();
        Checked {
            codes: codes(diagnostics(&db, project)),
            locals,
            callees,
        }
    }

    fn program(text: &str) -> Checked {
        checked(None, &[("src/Program.mr", text)])
    }

    #[test]
    fn an_extension_getter_of_string_gives_its_type() {
        let found = program(
            "extension (s: string) {\n    public Length: int => 3;\n}\n\
             let n: int = \"ab\".Length;\n",
        );
        assert_eq!(found.codes, Vec::<String>::new());
        assert_eq!(found.locals, ["n: int"]);
        assert_eq!(found.callees, ["Length -> App.extension(string).Length"]);
    }

    #[test]
    fn an_extension_method_of_int_is_called_on_a_literal() {
        let found = program(
            "extension (v: int) {\n    public Twice(): int => v * 2;\n    \
             public Times(n: int): int => v * n;\n}\n\
             let t = 1.Twice();\nlet u = t.Times(n: 3);\n",
        );
        assert_eq!(found.codes, Vec::<String>::new());
        assert_eq!(found.locals, ["t: int", "u: int"]);
        assert_eq!(
            found.callees,
            [
                "Twice() -> App.extension(int).Twice",
                "Times() -> App.extension(int).Times"
            ]
        );
        // The arguments are checked against the member's own parameters.
        let wrong = program(
            "extension (v: int) {\n    public Times(n: int): int => v * n;\n}\n\
             let u = 1.Times(\"x\");\nlet w = 1.Times();\n",
        );
        assert_eq!(wrong.codes, ["MR0203", "MR0205"]);
    }

    #[test]
    fn a_plain_call_finds_a_local_function_and_never_an_extension_member() {
        let found = program(
            "extension (v: int) {\n    public Twice(): int => v * 2;\n}\n\
             if true {\n    Twice(): int => 4;\n    let n = Twice();\n    let m = 1.Twice();\n}\n",
        );
        assert_eq!(found.codes, Vec::<String>::new());
        assert_eq!(
            found.callees,
            ["call -> local", "Twice() -> App.extension(int).Twice"]
        );
    }

    #[test]
    fn a_getter_called_as_a_method_is_not_callable() {
        let found =
            program("extension (v: int) {\n    public Half: int => v / 2;\n}\nlet h = 1.Half();\n");
        assert_eq!(found.codes, ["MR0208"]);
    }

    #[test]
    fn a_hidden_getter_called_as_a_method_is_reported_once() {
        let found = checked(
            None,
            &[
                ("src/Program.mr", "let h = 1.Half();\n"),
                (
                    "src/Text.mr",
                    "extension (v: int) {\n    file Half: int => v / 2;\n}\n",
                ),
            ],
        );
        assert_eq!(found.codes, ["MR0129"]);
    }

    #[test]
    fn members_of_blocks_without_a_receiver_are_not_declared_twice() {
        let found = program(
            "extension () {\n    public F(): int => 1;\n}\nextension () {\n    public F(): int => 2;\n}\n",
        );
        // The blocks have a syntax error each, and their members no type to
        // compare.
        assert!(
            !found.codes.contains(&"MR0146".to_owned()),
            "{:?}",
            found.codes
        );
    }

    #[test]
    fn a_member_written_without_a_name_leaves_the_others_found() {
        let found = program(
            "extension (v: int) {\n    public (): int => 1;\n    public Twice(): int => v * 2;\n}\n\
             let t = 1.Twice();\n",
        );
        assert_eq!(found.codes, Vec::<String>::new());
        assert_eq!(found.callees, ["Twice() -> App.extension(int).Twice"]);
    }

    #[test]
    fn a_receiver_of_another_type_does_not_find_the_block() {
        // A receiver is never converted: `long` does not find `int`'s.
        let found = program(
            "extension (v: int) {\n    public Twice(): int => v * 2;\n}\n\
             let x: long = 1;\nlet t = x.Twice();\n",
        );
        assert_eq!(found.codes, Vec::<String>::new());
        assert_eq!(found.locals, ["x: long", "t: ?"]);
        assert_eq!(found.callees, Vec::<String>::new());
    }

    #[test]
    fn the_members_a_struct_declares_come_before_its_extensions() {
        let found = program(
            "struct S {\n    public X: int;\n    public Twice(): int => X;\n}\n\
             extension (s: S) {\n    public Twice(): string => \"\";\n    \
             public X: string => \"\";\n    public Half(): int => 1;\n}\n\
             let s = new S { X = 1 };\nlet a = s.Twice();\nlet b = s.X;\nlet c = s.Half();\n",
        );
        assert_eq!(found.codes, Vec::<String>::new());
        assert_eq!(found.locals, ["s: S", "a: int", "b: int", "c: int"]);
        assert_eq!(
            found.callees,
            [
                "Twice() -> App.S.Twice{fn App.S.Twice}",
                "Half() -> App.extension(S).Half"
            ]
        );
    }

    #[test]
    fn the_blocks_of_one_type_in_one_namespace_share_one_set_of_names() {
        // A second declaration is the error, at the declaration; the call
        // finds the first one and reports nothing more.
        let twice = program(
            "extension (v: int) {\n    public Twice(): int => v * 2;\n}\n\
             extension (w: int) {\n    public Twice(): int => w + w;\n}\n\
             let t = 1.Twice();\n",
        );
        assert_eq!(twice.codes, ["MR0146"]);
        assert_eq!(twice.callees, ["Twice() -> App.extension(int).Twice"]);
        for (text, expected) in [
            // A getter in two blocks, or twice in one.
            (
                "extension (v: int) {\n    public X: int => 1;\n}\n\
                 extension (w: int) {\n    public X: int => 2;\n}\n",
                vec!["MR0146"],
            ),
            (
                "extension (v: int) {\n    public X: int => 1;\n    public X: int => 2;\n}\n",
                vec!["MR0146"],
            ),
            // A getter and a method, whatever the method's parameters.
            (
                "extension (v: int) {\n    public X: int => 1;\n    public X(): int => 2;\n}\n",
                vec!["MR0146"],
            ),
            (
                "extension (v: int) {\n    public X: int => 1;\n    public X(a: int): int => a;\n}\n",
                vec!["MR0146"],
            ),
            // Two methods with the same parameter types, in one block.
            (
                "extension (v: int) {\n    public F(a: int): int => a;\n    \
                 public F(b: int): int => b;\n}\n",
                vec!["MR0146"],
            ),
            // The names of tuple elements aside, the receiver types are one.
            (
                "extension (p: (A: int, B: int)) {\n    public Sum(): int => 0;\n}\n\
                 extension (q: (int, int)) {\n    public Sum(): int => 1;\n}\n",
                vec!["MR0146"],
            ),
            // Blocks of different receiver types never share a name.
            (
                "extension (v: int) {\n    public X: int => 1;\n}\n\
                 extension (w: long) {\n    public X: int => 2;\n}\n",
                vec![],
            ),
        ] {
            assert_eq!(program(text).codes, expected, "{text}");
        }
        // Methods with different parameter types are overloads, in one
        // block or in two.
        let overloads = program(
            "extension (v: int) {\n    public F(): int => v;\n}\n\
             extension (w: int) {\n    public F(s: string): string => s;\n}\n\
             let a = 1.F(\"a\");\nlet b = 1.F();\n",
        );
        assert_eq!(overloads.codes, Vec::<String>::new());
        assert_eq!(overloads.locals, ["a: string", "b: int"]);
    }

    #[test]
    fn extension_names_meet_in_file_order_across_visible_blocks() {
        let db = TestDb::new();
        let block = "public extension (v: int) { public F(): int => v; }\n";
        let project = app(
            &db,
            &[
                ("src/C.mr", block),
                ("src/B.mr", block),
                ("src/A.mr", block),
            ],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0146", "MR0146"]);
        let file = |path| file_named(&db, project, path).id(&db);
        for (d, path) in reported.iter().zip(["src/B.mr", "src/C.mr"]) {
            assert_eq!(d.primary.span.file, file(path));
            assert_eq!(d.secondary[0].span.file, file("src/A.mr"));
        }
        let local = "file extension (v: int) { public F(): int => v; }\n";
        let project = app(&db, &[("src/A.mr", local), ("src/B.mr", local)]);
        assert!(diagnostics(&db, project).is_empty());
    }

    #[test]
    fn extension_lookup_compares_only_with_overloads_it_kept() {
        use crate::resolve::{ExtensionLookup, Scope, extension_candidates};
        use crate::ty::Primitive;

        for (members, expected) in [
            ("public F(a: int) {} public F(b: int) {}", vec![1]),
            ("public F(a: int) {} public F(b: string) {}", vec![1, 2]),
            (
                "public F(a: int) {} public F: int => 1; public F(b: string) {}",
                vec![1, 3],
            ),
        ] {
            let db = TestDb::new();
            let text = format!("extension (v: int) {{ {members} }}\n");
            let project = app(&db, &[("src/Program.mr", &text)]);
            let file = file_named(&db, project, "src/Program.mr");
            let scope = Scope::file(project, file);
            let found = extension_candidates(&db, scope, "F", &Ty::Primitive(Primitive::Int));
            let ExtensionLookup::Found(overloads) = found else {
                panic!("{text}: {found:?}");
            };
            let kept: Vec<_> = overloads.iter().map(|id| id.member).collect();
            assert_eq!(kept, expected, "{text}");
        }
    }

    #[test]
    fn a_name_declared_again_in_another_file_of_the_namespace_is_reported() {
        let found = checked(
            None,
            &[
                (
                    "src/Program.mr",
                    "extension (v: int) {\n    public Twice(): int => v * 2;\n}\n",
                ),
                (
                    "src/Other.mr",
                    "extension (w: int) {\n    public Twice(): int => w + w;\n}\n",
                ),
            ],
        );
        assert_eq!(found.codes, ["MR0146"]);
    }

    #[test]
    fn blocks_of_two_namespaces_opened_at_one_level_are_ambiguous() {
        let block = "public extension (v: int) {\n    public Twice(): int => v * 2;\n}\n";
        let found = checked(
            None,
            &[
                (
                    "src/Program.mr",
                    "using App.A;\nusing App.B;\nlet t = 1.Twice();\n",
                ),
                ("src/A/A.mr", block),
                ("src/B/B.mr", block),
            ],
        );
        assert_eq!(found.codes, ["MR0128"]);
        assert_eq!(found.callees, Vec::<String>::new());
    }

    #[test]
    fn a_block_is_found_through_the_enclosing_namespaces_and_using_directives() {
        let text = "public extension (v: int) {\n    public Twice(): int => v * 2;\n}\n";
        let opened = checked(
            None,
            &[
                ("src/Program.mr", "using App.Text;\nlet t = 1.Twice();\n"),
                ("src/Text/T.mr", text),
            ],
        );
        assert_eq!(opened.codes, Vec::<String>::new());
        assert_eq!(opened.callees, ["Twice() -> App.Text.extension(int).Twice"]);
        let closed = checked(
            None,
            &[
                ("src/Program.mr", "let t = 1.Twice();\n"),
                ("src/Text/T.mr", text),
            ],
        );
        assert_eq!(closed.callees, Vec::<String>::new());
        // The enclosing namespace comes before the opened one.
        let both = checked(
            None,
            &[
                (
                    "src/Program.mr",
                    "using App.Text;\nextension (v: int) {\n    \
                     public Twice(): int => v;\n}\nlet t = 1.Twice();\n",
                ),
                ("src/Text/T.mr", text),
            ],
        );
        assert_eq!(both.callees, ["Twice() -> App.extension(int).Twice"]);
    }

    #[test]
    fn std_is_the_last_level() {
        let std = "public extension (s: string) {\n    public Length: int => 0;\n    \
                   public Upper(): string => s;\n    internal Hidden(): int => 1;\n}\n";
        let found = checked(
            Some(std),
            &[(
                "src/Program.mr",
                "extension (s: string) {\n    public Upper(): int => 1;\n}\n\
                 let n = \"a\".Length;\nlet u = \"a\".Upper();\nlet h = \"a\".Hidden();\n",
            )],
        );
        // Std's `internal` member is hidden at every level (`MR0129`); the
        // call keeps its type.
        assert_eq!(found.codes, ["MR0129"]);
        assert_eq!(found.locals, ["n: int", "u: int", "h: int"]);
        assert_eq!(
            found.callees,
            [
                "Length -> Std.extension(string).Length",
                "Upper() -> App.extension(string).Upper"
            ]
        );
    }

    #[test]
    fn a_tuple_receiver_finds_the_block_whatever_its_element_names() {
        // The names only label the elements, so both types are one (§5.5).
        let named = program(
            "extension (p: (A: int, B: int)) {\n    public Sum(): int => 0;\n}\n\
             let s = (1, 2).Sum();\n",
        );
        assert_eq!(named.codes, Vec::<String>::new());
        assert_eq!(named.locals, ["s: int"]);
        assert_eq!(
            named.callees,
            ["Sum() -> App.extension((A: int, B: int)).Sum"]
        );
        let unnamed = program(
            "extension (p: (int, int)) {\n    public Max: int => 0;\n}\n\
             let t: (X: int, Y: int) = (1, 2);\nlet m = t.Max;\n",
        );
        assert_eq!(unnamed.codes, Vec::<String>::new());
        assert_eq!(unnamed.locals, ["t: (X: int, Y: int)", "m: int"]);
        assert_eq!(unnamed.callees, ["Max -> App.extension((int, int)).Max"]);
        // So two blocks of one namespace, one with names, declare one
        // name twice.
        let both = program(
            "extension (p: (A: int, B: int)) {\n    public Sum(): int => 0;\n}\n\
             extension (q: (int, int)) {\n    public Sum(): int => 1;\n}\n\
             let s = (1, 2).Sum();\n",
        );
        assert_eq!(both.codes, ["MR0146"]);
    }

    #[test]
    fn an_extension_getter_is_no_place() {
        // A getter has no setter, so what it gives is not changed (§7.11).
        let found = program(
            "struct P {\n    public mut X: int;\n}\n\
             extension (p: P) {\n    public G: int => p.X;\n}\n\
             var p = new P { X = 1 };\np.G = 2;\np.G++;\np.G += 1;\n--p.G;\nlet x = p.G;\n",
        );
        assert_eq!(found.codes, ["MR0186", "MR0186", "MR0186", "MR0186"]);
    }

    #[test]
    fn a_member_no_struct_and_no_block_declares_is_not_found() {
        let found = program(
            "struct P {\n    public mut X: int;\n}\n\
             var p = new P { X = 1 };\nlet a = p.Nope;\nlet b = p.Nope();\np.Nope = 2;\n",
        );
        assert_eq!(found.codes, ["MR0127", "MR0127", "MR0127"]);
        assert_eq!(found.locals, ["p: P", "a: _", "b: _"]);
        // A member of a generic block waits for generic code, unreported.
        let generic = program(
            "struct P {\n    public X: int;\n}\n\
             extension<T> (p: P) {\n    public Size: int => 1;\n    public Twice(): int => 2;\n}\n\
             let p = new P { X = 1 };\nlet a = p.Size;\nlet b = p.Twice();\n",
        );
        assert_eq!(generic.codes, Vec::<String>::new());
    }

    #[test]
    fn a_generic_block_is_not_looked_up() {
        let found = program(
            "extension<T> (s: string) {\n    public Twice(): int => 2;\n}\n\
             let t = \"a\".Twice();\n",
        );
        assert_eq!(found.callees, Vec::<String>::new());
        assert_eq!(found.locals, ["t: ?"]);
    }

    #[test]
    fn the_hir_dump_names_the_extension_member_a_member_access_calls() {
        let db = TestDb::new();
        let text = "extension (s: string) {\n    public Length: int => 3;\n    \
                    public Twice(): string => s;\n}\n\
                    let n = \"ab\".Length;\nlet t = \"ab\".Twice();\n";
        let project = app(&db, &[("src/Program.mr", text)]);
        let file = file_named(&db, project, "src/Program.mr");
        let dumped = hir_dump(&db, project, file);
        assert!(
            dumped.contains("\"ab\".Length{extension UsersApi.extension(string).Length}"),
            "{dumped}"
        );
        assert!(
            dumped.contains("\"ab\".Twice{extension UsersApi.extension(string).Twice}()"),
            "{dumped}"
        );
        assert_eq!(
            owner_name(&db, project, file, BodyOwner::Extension(0, 0)),
            "UsersApi.extension(string)"
        );
        assert!(
            dumped.contains("\nget UsersApi.extension(string).Length(s#0) => 3;"),
            "{dumped}"
        );
    }

    #[test]
    fn the_index_of_a_namespace_lists_the_members_of_its_non_generic_blocks_by_name() {
        let db = TestDb::new();
        let a = "extension (s: string) {\n    public Length: int => 3;\n    \
                 Twice(): string => s;\n}\n\
                 extension<T> (t: T[]) {\n    Length: int => 0;\n}\n";
        let b = "extension (v: int) {\n    Twice(): int => v * 2;\n    \
                 Twice(n: int): int => v * n;\n}\n";
        let other = "extension (v: long) {\n    Twice(): long => v * 2;\n}\n";
        let project = app(
            &db,
            &[("src/A.mr", a), ("src/B.mr", b), ("src/Text/C.mr", other)],
        );
        let map = def_map(&db, project);
        let (a, b) = (
            file_named(&db, project, "src/A.mr"),
            file_named(&db, project, "src/B.mr"),
        );
        let index = extension_members(&db, project, map.root());
        let found = |name: &str| -> Vec<(SourceFile, u32, u32)> {
            index
                .get(name)
                .into_iter()
                .flatten()
                .map(|&IndexedMember { member, .. }| {
                    assert_eq!(member.project, project);
                    (member.file, member.block, member.member)
                })
                .collect()
        };
        assert_eq!(found("Length"), [(a, 0, 1)]);
        assert_eq!(found("Twice"), [(a, 0, 2), (b, 0, 1), (b, 0, 2)]);
        assert_eq!(index.len(), 2);
        // Each member with the receiver its block declares, which a lookup
        // compares.
        let receivers: Vec<String> = index["Twice"]
            .iter()
            .map(|indexed| ty_name(&db, indexed.receiver.as_ref().unwrap()))
            .collect();
        assert_eq!(receivers, ["string", "int", "int"]);
        let text = map.namespace(map.root()).children["Text"];
        assert_eq!(extension_members(&db, project, text)["Twice"].len(), 1);
    }

    /// What an app of `files` reports.
    fn reported(files: &[(&str, &str)]) -> Vec<mora_diag::Diagnostic> {
        let db = TestDb::new();
        let project = app(&db, files);
        diagnostics(&db, project).clone()
    }

    #[test]
    fn a_private_member_is_visible_only_inside_its_block() {
        let text = "public extension (v: int) {\n    private Secret(): int => v;\n    \
                    public Uses(): int => v.Secret();\n}\n\
                    extension (w: int) {\n    public Other(): int => w.Secret();\n}\n\
                    F(): int => 1.Secret();\n";
        let found = reported(&[("src/Program.mr", text)]);
        assert_eq!(codes(&found), ["MR0129", "MR0129"], "{found:#?}");
        assert_eq!(
            found[0].message,
            "`Secret` is private to the extension block that declares it"
        );
        assert_eq!(
            found[0].note.as_deref(),
            Some("a `private` member is visible only inside its extension block")
        );
    }

    #[test]
    fn a_member_hidden_at_every_level_is_not_visible() {
        let text = "extension (v: int) {\n    public Twice(): int => v * 2;\n    \
                    Half: int => v / 2;\n}\n";
        let found = reported(&[
            (
                "src/Program.mr",
                "using UsersApi.Text;\nlet t = 1.Twice();\nlet h = 2.Half;\n",
            ),
            ("src/Text/T.mr", text),
        ]);
        assert_eq!(codes(&found), ["MR0129", "MR0129"]);
        assert_eq!(
            found[0].message,
            "`Twice` is visible only in `UsersApi.Text`, not in `UsersApi`"
        );
        assert_eq!(found[0].secondary.len(), 1);
        // The fix widens the block, and the member when it is narrower too.
        let fix = |index: usize| {
            let fix = &found[index].fixes[0];
            (fix.message.clone(), fix.edits.len())
        };
        assert_eq!(fix(0), ("mark `Twice` `internal`".to_owned(), 1));
        assert_eq!(fix(1), ("mark `Half` `internal`".to_owned(), 2));
        // A visible member of another level is not reported.
        let other = reported(&[
            (
                "src/Program.mr",
                "using UsersApi.Text;\npublic extension (v: int) {\n    \
                 public Twice(): int => v;\n}\nlet t = 1.Twice();\n",
            ),
            ("src/Text/T.mr", text),
        ]);
        assert_eq!(codes(&other), Vec::<String>::new());
    }

    #[test]
    fn the_overloads_of_a_block_are_labelled_where_they_are_declared() {
        let text = "extension (v: int) {\n    public F(): int => v;\n    \
                    public F(s: string): string => s;\n}\nlet t = 1.F(true);\n";
        let found = reported(&[("src/Program.mr", text)]);
        assert_eq!(codes(&found), ["MR0205"]);
        let labels: Vec<_> = found[0]
            .secondary
            .iter()
            .map(|label| label.message.clone().unwrap_or_default())
            .collect();
        assert_eq!(labels, ["`F(): int`", "`F(s: string): string`"]);
    }

    #[test]
    fn a_block_of_a_tuple_is_looked_up_and_one_of_an_unknown_type_waits() {
        let found = program(
            "extension (p: (int, int)) {\n    public Sum(): int => 0;\n}\n\
             let s = (1, 2).Sum();\n",
        );
        assert_eq!(found.codes, Vec::<String>::new());
        assert_eq!(found.locals, ["s: int"]);
        assert_eq!(found.callees, ["Sum() -> App.extension((int, int)).Sum"]);
    }

    #[test]
    fn each_parameter_says_whether_it_is_params() {
        let db = TestDb::new();
        let text = "extension (v: int) {\n    public F(params xs: int[], n: int): int => n;\n    \
                    public G(n: int, params xs: int[]): int => n;\n}\n";
        let project = app(&db, &[("src/Program.mr", text)]);
        let file = file_named(&db, project, "src/Program.mr");
        let flags = |member| {
            let id = ExtensionMemberId {
                project,
                file,
                block: 0,
                member,
            };
            extension_signature(&db, id)
                .params
                .iter()
                .map(|param| param.is_params)
                .collect::<Vec<_>>()
        };
        assert_eq!(flags(1), [true, false]);
        assert_eq!(flags(2), [false, true]);
    }

    #[test]
    fn each_parameter_says_whether_it_has_a_default() {
        let db = TestDb::new();
        let text = "extension (v: int) {\n    public F(a: int, b: int = 1): int => a;\n}\n";
        let project = app(&db, &[("src/Program.mr", text)]);
        let file = file_named(&db, project, "src/Program.mr");
        let id = ExtensionMemberId {
            project,
            file,
            block: 0,
            member: 1,
        };
        let defaults: Vec<_> = extension_signature(&db, id)
            .params
            .iter()
            .map(|param| param.has_default)
            .collect();
        assert_eq!(defaults, [false, true]);
    }

    #[test]
    fn a_member_of_a_file_block_or_itself_file_is_visible_in_its_file_alone() {
        let db = TestDb::new();
        let text = "file extension (v: int) {\n    public F(): int => v;\n}\n\
                    extension (w: int) {\n    file G(): int => w;\n    public H(): int => w;\n}\n\
                    public extension (u: long) {\n    public K(): long => u;\n}\n";
        let project = app(&db, &[("src/Program.mr", text)]);
        let file = file_named(&db, project, "src/Program.mr");
        let scope = |block, member| {
            extension_file_scope(
                &db,
                ExtensionMemberId {
                    project,
                    file,
                    block,
                    member,
                },
            )
        };
        assert_eq!(scope(0, 1), Some(file));
        assert_eq!(scope(1, 1), Some(file));
        assert_eq!(scope(1, 2), None);
        assert_eq!(scope(2, 1), None);
    }

    #[test]
    fn a_static_method_of_the_struct_hides_an_extension_method_of_its_name() {
        // The struct declares `M`, so a call through a value is no
        // extension method's, and `MR0155` is left to statics.
        let found = program(
            "struct P {\n    public X: int;\n    public static M(): int => 1;\n}\n\
             extension (p: P) {\n    public M(): string => \"a\";\n}\n\
             let p = new P { X = 1 };\nlet m = p.M();\n",
        );
        assert_eq!(found.callees, Vec::<String>::new());
        assert_eq!(found.locals, ["p: P", "m: ?"]);
    }

    #[test]
    fn a_receiver_of_a_type_not_known_yet_finds_no_extension_member() {
        let found = program(
            "class C {}\nextension (c: C) {\n    public M(): int => 1;\n    \
             public G: int => 2;\n}\nlet c: C = new();\nlet m = c.M();\nlet g = c.G;\n",
        );
        assert_eq!(found.callees, Vec::<String>::new());
    }
}
