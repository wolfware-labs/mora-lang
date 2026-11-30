//! Extension members (§6.9): where they are, found by name.
//!
//! An extension block declares no item. Its members are numbered as their
//! bodies are, `BodyOwner::Extension(block, member)`, and each namespace has
//! an index of them by name, which a member access whose receiver's type
//! does not declare the name looks in.

use mora_span::{Db, Project, SourceFile};
use rustc_hash::FxHashMap;

use crate::bodies::{BodyOwner, body, body_resolution};
use crate::defs::{NamespaceId, def_map};
use crate::items::{ExtensionDecl, ExtensionMember, Visibility, item_tree};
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
pub(crate) fn extension_receiver(db: &dyn Db, member: ExtensionMemberId) -> Option<Ty> {
    let owner = member.block_owner();
    let block = body(db, member.file, owner);
    let ty = block.locals[*block.params.first()?].ty?;
    Some(body_resolution(db, member.project, member.file, owner).written(ty))
}

/// Who can see `member` (§4.5): its own visibility narrowed by its
/// block's. A `private` block is its file's, as a `private` item at
/// namespace level is, and so is a `private` member: no code outside the
/// block's file reaches it.
pub(crate) fn extension_visibility(db: &dyn Db, member: ExtensionMemberId) -> Visibility {
    let own = extension_member(db, member).visibility;
    let visibility = own.min(extension_block(db, member).visibility);
    visibility.max(Visibility::File)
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
    let count = body.params.len().saturating_sub(receivers);
    let params = body
        .params
        .iter()
        .zip(&body.modes)
        .skip(receivers)
        .enumerate()
        .map(|(index, (&local, &mode))| {
            let data = &body.locals[local];
            Param {
                name: data.name.clone(),
                mode,
                // A `params` parameter is the last one (§6.9).
                is_params: body.has_params && index + 1 == count,
                has_default: body.defaults.iter().any(|&(param, _)| param == local),
                ty: data.ty.map_or(Ty::Error, |ty| resolution.written(ty)),
            }
        })
        .collect();
    FnSignature {
        params,
        ret: resolution.return_type(body.ret),
        is_async: body.is_async,
        is_generic: extension_member(db, id).is_generic,
        receiver: Some(header.modes.first().copied().unwrap_or(ParamMode::In)),
        no_return: false,
    }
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
) -> FxHashMap<String, Vec<ExtensionMemberId>> {
    let map = def_map(db, project);
    let mut index: FxHashMap<String, Vec<ExtensionMemberId>> = FxHashMap::default();
    for file in map.files() {
        if map.file_namespace(file) != Some(namespace) {
            continue;
        }
        for (block, decl) in (0u32..).zip(item_tree(db, file).extensions()) {
            if decl.is_generic {
                continue;
            }
            for (member, data) in (1u32..).zip(&decl.members) {
                if data.name.is_empty() {
                    continue;
                }
                index
                    .entry(data.name.clone())
                    .or_default()
                    .push(ExtensionMemberId {
                        project,
                        file,
                        block,
                        member,
                    });
            }
        }
    }
    index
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
    fn two_blocks_of_one_level_with_the_member_are_ambiguous() {
        let found = program(
            "extension (v: int) {\n    public Twice(): int => v * 2;\n}\n\
             extension (w: int) {\n    public Twice(): int => w + w;\n}\n\
             let t = 1.Twice();\n",
        );
        assert_eq!(found.codes, ["MR0128"]);
        assert_eq!(found.callees, Vec::<String>::new());
        // The overloads of one block are not ambiguous.
        let overloads = program(
            "extension (v: int) {\n    public F(): int => v;\n    \
             public F(s: string): string => s;\n}\nlet t = 1.F(\"a\");\n",
        );
        assert_eq!(overloads.codes, Vec::<String>::new());
        assert_eq!(overloads.locals, ["t: string"]);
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
        assert_eq!(found.codes, Vec::<String>::new());
        assert_eq!(found.locals, ["n: int", "u: int", "h: ?"]);
        assert_eq!(
            found.callees,
            [
                "Length -> Std.extension(string).Length",
                "Upper() -> App.extension(string).Upper"
            ]
        );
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
                .map(|member| {
                    assert_eq!(member.project, project);
                    (member.file, member.block, member.member)
                })
                .collect()
        };
        assert_eq!(found("Length"), [(a, 0, 1)]);
        assert_eq!(found("Twice"), [(a, 0, 2), (b, 0, 1), (b, 0, 2)]);
        assert_eq!(index.len(), 2);
        let text = map.namespace(map.root()).children["Text"];
        assert_eq!(extension_members(&db, project, text)["Twice"].len(), 1);
    }
}
