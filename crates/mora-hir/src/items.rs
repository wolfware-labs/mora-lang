use la_arena::{Arena, Idx};
use mora_span::{Db, SourceFile, TextRange, TextSize};
use mora_syntax::ast::{self, AstNode};
use mora_syntax::{Parse, SyntaxKind, SyntaxNode, SyntaxToken};

use crate::arena::arena_index;
use crate::name::{name_of, token_name};
use crate::type_ref::{self, SignatureRef, SignatureSource};

/// The syntax tree of a file.
#[salsa::tracked(returns(ref))]
pub fn parse(db: &dyn Db, file: SourceFile) -> Parse {
    mora_syntax::parse(file.text(db))
}

/// Everything one walk over a file's declarations gives. The queries
/// below each keep one part, so a change to one part leaves the others
/// equal.
#[salsa::tracked(returns(ref))]
fn lowered(db: &dyn Db, file: SourceFile) -> Lowered {
    lower(&parse(db, file).tree())
}

/// What a file declares, without positions: an edit that changes no
/// declaration, such as one inside a function body, gives an equal tree.
#[salsa::tracked(returns(ref))]
pub fn item_tree(db: &dyn Db, file: SourceFile) -> ItemTree {
    lowered(db, file).tree.clone()
}

/// Where the parts of [`item_tree`] are in the text, for diagnostics.
#[salsa::tracked(returns(ref))]
pub fn item_source_map(db: &dyn Db, file: SourceFile) -> ItemSourceMap {
    lowered(db, file).map.clone()
}

/// The signatures of a file's items as written, indexed like
/// [`ItemTree::items`], without positions.
#[salsa::tracked(returns(ref))]
pub(crate) fn signature_refs(db: &dyn Db, file: SourceFile) -> Vec<SignatureRef> {
    lowered(db, file).signatures.clone()
}

/// Where the paths of [`signature_refs`] are, for diagnostics.
#[salsa::tracked(returns(ref))]
pub(crate) fn signature_sources(db: &dyn Db, file: SourceFile) -> Vec<SignatureSource> {
    lowered(db, file).signature_sources.clone()
}

/// The parts of a file that [`lower`] builds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Lowered {
    tree: ItemTree,
    map: ItemSourceMap,
    signatures: Vec<SignatureRef>,
    signature_sources: Vec<SignatureSource>,
}

/// An index into [`ItemTree::items`].
pub type ItemIdx = Idx<Item>;

/// The declarations of one file (§4.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemTree {
    /// Every item, nested ones included.
    items: Arena<Item>,
    /// The items declared at namespace level, in the order of the text.
    top_level: Vec<ItemIdx>,
    /// The `using` directives, in the order of the text.
    usings: Vec<Using>,
    /// Whether the file has statements at top level (§4.6).
    has_statements: bool,
    /// The extension blocks, in the order of the text (§6.9).
    extensions: Vec<ExtensionDecl>,
}

impl ItemTree {
    pub fn item(&self, idx: ItemIdx) -> &Item {
        &self.items[idx]
    }

    /// How many items the file declares, nested ones included.
    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Every item with its index, nested ones included.
    pub fn items(&self) -> impl Iterator<Item = (ItemIdx, &Item)> {
        self.items.iter()
    }

    /// The items declared at namespace level, in the order of the text.
    pub fn top_level(&self) -> &[ItemIdx] {
        &self.top_level
    }

    /// The `using` directives, in the order of the text.
    pub fn usings(&self) -> &[Using] {
        &self.usings
    }

    pub fn has_statements(&self) -> bool {
        self.has_statements
    }

    /// The extension blocks, in the order of the text: block `b` is the
    /// body owner `BodyOwner::Extension(b, 0)`.
    pub fn extensions(&self) -> &[ExtensionDecl] {
        &self.extensions
    }
}

/// An extension block (§6.9). It names no type and declares no item: its
/// members are found by name through [`crate::ExtensionMemberId`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionDecl {
    /// The visibility written on the block; [`Visibility::Folder`] when none is.
    pub visibility: Visibility,
    /// Whether the block declares type parameters, so that it applies to
    /// more than one receiver type (§8.1).
    pub is_generic: bool,
    /// Its methods and getters, in the order of the text: member `n` is
    /// the body owner `BodyOwner::Extension(b, n + 1)`.
    pub members: Vec<ExtensionMember>,
}

/// A method or a getter of an extension block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionMember {
    /// The declared name, in NFC; empty when the parser recovered from a
    /// missing one.
    pub name: String,
    /// Whether it is a method; a getter otherwise.
    pub is_method: bool,
    /// Whether it declares type parameters of its own.
    pub is_generic: bool,
    /// The visibility as written; [`Visibility::Folder`] when none is.
    pub visibility: Visibility,
    /// Whether it is a method that carries `@NoReturn`: a call of it has
    /// the never type (§6.11, §11.4). The attribute is for functions, so a
    /// getter that carries it gives its type.
    pub no_return: bool,
}

/// A declaration that has a name: a type, a function, a macro, or a
/// constant or static at namespace level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// The declared name, in NFC.
    pub name: String,
    /// What kind of declaration it is.
    pub kind: ItemKind,
    /// The visibility as written; [`Visibility::Folder`] when none is.
    pub visibility: Visibility,
    /// Whether the declaration has the `static` modifier.
    pub is_static: bool,
    /// The type it is declared in, `None` at namespace level.
    pub parent: Option<ItemIdx>,
    /// The nested types and the functions it declares, in the order of the text.
    pub members: Vec<ItemIdx>,
    /// The members that hold or give a value: fields, getters, constants,
    /// enum members and union cases, in the order of the text.
    pub values: Vec<ValueMember>,
    /// Whether it is a positional struct, `struct User(Id: int);` (§6.5).
    pub is_positional: bool,
    /// Whether it declares a constructor, `T(...) { ... }` (§6.9).
    pub has_constructor: bool,
    /// Whether the declaration has the `extern` modifier (§13.9).
    pub is_extern: bool,
    /// What its `@Import(Lib = "...", Name = "...")` attribute names
    /// (§13.9), when it has one with both arguments as plain strings.
    pub import: Option<Import>,
    /// Whether it is a function that carries `@NoReturn`: a call of it has
    /// the never type (§6.11, §11.4). The attribute is for functions, so a
    /// type or a value that carries it keeps nothing.
    pub no_return: bool,
}

/// The function of a library that an `extern` function imports (§13.9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// The library, `Lib`.
    pub lib: String,
    /// The symbol in the library, `Name`.
    pub name: String,
}

impl Item {
    /// Whether it is a constant declared in a namespace: a value that is
    /// not `static`.
    pub fn is_constant(&self) -> bool {
        self.kind == ItemKind::Field && !self.is_static
    }
}

/// A member of a type that an expression reads as a value (§14.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueMember {
    /// The declared name, in NFC.
    pub name: String,
    /// What kind of member it is.
    pub kind: ValueKind,
    /// The visibility as written; an enum member and a union case are
    /// [`Visibility::Public`], so their type alone decides.
    pub visibility: Visibility,
    /// Whether it belongs to the type rather than to a value of it: a
    /// `static` field or getter, a constant, an enum member or a union case.
    pub is_static: bool,
}

impl ValueMember {
    /// Whether it is a field stored in each value of its type: a field
    /// that is neither `static` nor a constant.
    pub fn is_instance_field(&self) -> bool {
        self.kind == ValueKind::Field && !self.is_static
    }
}

/// What a [`ValueMember`] declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ValueKind {
    Field,
    Getter,
    Const,
    EnumMember,
    UnionCase,
}

/// What an item declares. `Field` is a `const` or `static` at namespace
/// level (§4.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Struct,
    Class,
    Union,
    Enum,
    Interface,
    Function,
    Macro,
    Field,
}

impl ItemKind {
    /// Whether an item of this kind is a type: neither a function, a macro
    /// nor a value.
    pub(crate) fn is_type(self) -> bool {
        match self {
            ItemKind::Struct
            | ItemKind::Class
            | ItemKind::Union
            | ItemKind::Enum
            | ItemKind::Interface => true,
            ItemKind::Function | ItemKind::Macro | ItemKind::Field => false,
        }
    }
}

/// Who can see a declaration (§4.5), narrowest first, so the effective
/// visibility of a nested item is the minimum along its parents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Visibility {
    /// `private`: the enclosing type.
    #[default]
    Private,
    /// `file`: the declaring file.
    File,
    /// No modifier: the declaring folder, that is its namespace (D-97).
    Folder,
    /// `internal`: the project.
    Internal,
    /// `public`: every project that depends on this one.
    Public,
}

/// A `using` directive (§4.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Using {
    /// `global using`: it applies to every file of the project.
    pub global: bool,
    /// `using static`: it opens the members of a type.
    pub is_static: bool,
    /// The name of `using Name = ...;`.
    pub alias: Option<String>,
    /// The segments of the path, in NFC, without generic arguments.
    pub path: Vec<String>,
}

/// The text ranges of an [`ItemTree`], in the same order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemSourceMap {
    /// One entry per item, indexed like [`ItemTree::items`].
    items: Vec<ItemSource>,
    /// One entry per `using` directive.
    usings: Vec<UsingSource>,
    /// The first top-level statement.
    first_statement: Option<TextRange>,
    /// One entry per extension block, indexed like [`ItemTree::extensions`].
    extensions: Vec<ExtensionSource>,
}

impl ItemSourceMap {
    pub fn item(&self, idx: ItemIdx) -> &ItemSource {
        &self.items[arena_index(idx)]
    }

    pub fn using(&self, index: usize) -> &UsingSource {
        &self.usings[index]
    }

    pub fn first_statement(&self) -> Option<TextRange> {
        self.first_statement
    }

    /// The name of member `member` (counting from 1) of extension block
    /// `block`, or the member itself when it has no name.
    pub fn extension_member(&self, block: u32, member: u32) -> Option<TextRange> {
        Some(self.extension_member_source(block, member)?.name)
    }

    /// Where extension block `block` is.
    pub fn extension(&self, block: u32) -> Option<&ExtensionSource> {
        self.extensions.get(usize::try_from(block).ok()?)
    }

    /// Where member `member` (counting from 1) of extension block `block`
    /// is.
    pub fn extension_member_source(&self, block: u32, member: u32) -> Option<&ValueSource> {
        let members = &self.extension(block)?.members;
        members.get(usize::try_from(member).ok()?.checked_sub(1)?)
    }
}

/// Where an item is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemSource {
    /// The declared name.
    pub name: TextRange,
    /// Where a modifier goes: the first modifier, or the declaration itself
    /// when it has none. Attributes come before it.
    pub modifiers_start: TextSize,
    /// The visibility modifier, when there is one.
    pub visibility: Option<TextRange>,
    /// Each of [`Item::values`], in the same order.
    pub values: Vec<ValueSource>,
}

/// Where an extension block is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionSource {
    /// Where a modifier goes, as for [`ItemSource::modifiers_start`].
    pub modifiers_start: TextSize,
    /// The visibility modifier, when there is one.
    pub visibility: Option<TextRange>,
    /// Each of [`ExtensionDecl::members`], in the same order: its name, or
    /// the member itself when it has none.
    pub members: Vec<ValueSource>,
}

/// Where a value member is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueSource {
    /// The declared name.
    pub name: TextRange,
    /// Where a modifier goes, as for [`ItemSource::modifiers_start`].
    pub modifiers_start: TextSize,
    /// The visibility modifier, when there is one.
    pub visibility: Option<TextRange>,
}

/// Where a `using` directive is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsingSource {
    /// Each segment of the path.
    pub segments: Vec<TextRange>,
}

/// Builds the item tree, the signatures and their source maps in one walk,
/// so their indexes agree.
fn lower(file: &ast::SourceFile) -> Lowered {
    let mut lower = Lowered::default();
    for using in file.using_directives() {
        lower.using(&using);
    }
    for top in file.top_level_items() {
        match top {
            ast::TopLevelItem::Item(ast::Item::ExtensionDecl(extension)) => {
                let (decl, source) = extension_decl(&extension);
                lower.tree.extensions.push(decl);
                lower.map.extensions.push(source);
            }
            ast::TopLevelItem::Item(item) => {
                if let Some(idx) = lower.item(item.syntax(), None) {
                    lower.tree.top_level.push(idx);
                }
            }
            ast::TopLevelItem::Stmt(stmt) if is_empty_stmt(stmt) => {}
            ast::TopLevelItem::Stmt(stmt) => {
                lower.tree.has_statements = true;
                if lower.map.first_statement.is_none() {
                    lower.map.first_statement = Some(stmt.syntax().text_range());
                }
            }
        }
    }
    lower
}

/// Whether `stmt` is a semicolon, with or without attributes.
fn is_empty_stmt(mut stmt: ast::Stmt) -> bool {
    while let ast::Stmt::AttributedStmt(it) = stmt {
        let Some(inner) = it.stmt() else {
            return false;
        };
        stmt = inner;
    }
    matches!(stmt, ast::Stmt::EmptyStmt(_))
}

/// An extension block's visibility and members, numbered as its bodies
/// are: every method and getter counts, whatever else is wrong with it.
/// Each member comes with where its name is.
fn extension_decl(extension: &ast::ExtensionDecl) -> (ExtensionDecl, ExtensionSource) {
    let (members, sources) = extension
        .member_list()
        .into_iter()
        .flat_map(|list| list.members())
        .filter_map(|member| {
            let (name, modifiers, is_method, is_generic) = match member {
                ast::Member::FunctionDecl(it) => {
                    let generic = it.type_param_list().is_some();
                    (it.name(), it.modifiers(), true, generic)
                }
                ast::Member::GetterDecl(it) => (it.name(), it.modifiers(), false, false),
                _ => return None,
            };
            let written = Written::of(modifiers);
            let source = ValueSource {
                name: name
                    .and_then(|name| name.ident_token())
                    .map_or(member.syntax().text_range(), |token| token.text_range()),
                modifiers_start: modifiers_start(member.syntax()),
                visibility: written.visibility.map(|(_, token)| token.text_range()),
            };
            let member = ExtensionMember {
                name: name_of(name).unwrap_or_default(),
                is_method,
                is_generic,
                visibility: written.visibility_or_folder(),
                no_return: is_method && has_no_return(member.syntax()),
            };
            Some((member, source))
        })
        .unzip();
    let written = Written::of(extension.modifiers());
    let decl = ExtensionDecl {
        visibility: written.visibility_or_folder(),
        is_generic: extension.type_param_list().is_some(),
        members,
    };
    let source = ExtensionSource {
        modifiers_start: modifiers_start(extension.syntax()),
        visibility: written.visibility.map(|(_, token)| token.text_range()),
        members: sources,
    };
    (decl, source)
}

/// The parts of a declaration the item tree keeps.
struct Decl<'a> {
    kind: ItemKind,
    name: Option<ast::Name<'a>>,
    modifiers: Vec<ast::Modifier<'a>>,
    members: Vec<ast::Member<'a>>,
    values: Vec<(ValueMember, ValueSource)>,
    is_positional: bool,
}

/// The syntax node of every item of `file`, indexed like
/// [`ItemTree::items`]: the walk is the one [`lower`] makes.
pub(crate) fn item_nodes<'a>(file: &ast::SourceFile<'a>) -> Vec<SyntaxNode<'a>> {
    fn walk<'a>(node: &SyntaxNode<'a>, member: bool, out: &mut Vec<SyntaxNode<'a>>) {
        let Some(decl) = decl(node, member) else {
            return;
        };
        if decl.name.and_then(|name| name.ident_token()).is_none() {
            return;
        }
        out.push(*node);
        for member in &decl.members {
            walk(member.syntax(), true, out);
        }
    }
    let mut out = Vec::new();
    for top in file.top_level_items() {
        if let ast::TopLevelItem::Item(item) = top {
            walk(item.syntax(), false, &mut out);
        }
    }
    out
}

impl Lowered {
    fn using(&mut self, using: &ast::UsingDirective) {
        // A directive without a path leaves nothing to resolve; the parser
        // has reported it.
        let tokens: Vec<_> = using
            .path()
            .into_iter()
            .flat_map(|path| path.path_segments())
            .filter_map(|segment| segment.name_ref()?.ident_token())
            .collect();
        if tokens.is_empty() {
            return;
        }
        let segments = tokens.iter().copied().map(token_name).collect();
        let ranges = tokens.iter().map(|token| token.text_range()).collect();
        let alias = name_of(using.using_alias().and_then(|alias| alias.name()));
        self.tree.usings.push(Using {
            global: using.global_token().is_some(),
            is_static: using.static_token().is_some(),
            alias,
            path: segments,
        });
        self.map.usings.push(UsingSource { segments: ranges });
    }

    /// Adds the declaration `node` and its nested types and functions.
    /// Declarations without a name, and kinds the tree does not keep, give `None`.
    fn item(&mut self, node: &SyntaxNode, parent: Option<ItemIdx>) -> Option<ItemIdx> {
        let mut decl = decl(node, parent.is_some())?;
        let name = decl.name?.ident_token()?;
        let written = Written::of(decl.modifiers.iter().copied());
        let attributes = Attributes::of(node);
        let (values, value_sources) = std::mem::take(&mut decl.values).into_iter().unzip();
        let has_constructor = decl
            .members
            .iter()
            .any(|member| matches!(member, ast::Member::ConstructorDecl(_)));
        let idx = self.tree.items.alloc(Item {
            name: token_name(name),
            kind: decl.kind,
            visibility: written.visibility_or_folder(),
            is_static: written.is_static,
            parent,
            members: Vec::new(),
            values,
            is_positional: decl.is_positional,
            has_constructor,
            is_extern: written.is_extern,
            import: attributes.import,
            no_return: decl.kind == ItemKind::Function && attributes.no_return,
        });
        self.map.items.push(ItemSource {
            name: name.text_range(),
            modifiers_start: modifiers_start(node),
            visibility: written.visibility.map(|(_, token)| token.text_range()),
            values: value_sources,
        });
        let (signature, source) = type_ref::signature(node);
        self.signatures.push(signature);
        self.signature_sources.push(source);
        let members: Vec<_> = decl
            .members
            .iter()
            .filter_map(|member| self.item(member.syntax(), Some(idx)))
            .collect();
        self.tree.items[idx].members = members;
        Some(idx)
    }
}

/// The parts of a declaration. Members keep nested types and functions
/// only; namespace level keeps every named item.
fn decl<'a>(node: &SyntaxNode<'a>, member: bool) -> Option<Decl<'a>> {
    let node = *node;
    let decl =
        |kind, name, modifiers: ast::AstChildren<'a, ast::Modifier<'a>>, members: Vec<_>| Decl {
            kind,
            name,
            modifiers: modifiers.collect(),
            values: member_values(&members),
            members,
            is_positional: false,
        };
    let members = |list: Option<ast::MemberList<'a>>| {
        list.map(|list| list.members().collect())
            .unwrap_or_default()
    };
    if let Some(it) = ast::StructDecl::cast(node) {
        let list = members(it.member_list());
        let mut decl = decl(ItemKind::Struct, it.name(), it.modifiers(), list);
        decl.is_positional = it.param_list().is_some();
        return Some(decl);
    }
    if let Some(it) = ast::ClassDecl::cast(node) {
        let list = members(it.member_list());
        return Some(decl(ItemKind::Class, it.name(), it.modifiers(), list));
    }
    if let Some(it) = ast::UnionDecl::cast(node) {
        let body = it.union_body();
        let list = body.iter().flat_map(|body| body.members()).collect();
        let mut union = decl(ItemKind::Union, it.name(), it.modifiers(), list);
        let cases = body.iter().flat_map(|body| body.union_cases());
        let cases = cases.filter_map(|case| case_value(case.name(), ValueKind::UnionCase));
        union.values.splice(0..0, cases);
        return Some(union);
    }
    if let Some(it) = ast::EnumDecl::cast(node) {
        let mut decl = decl(ItemKind::Enum, it.name(), it.modifiers(), Vec::new());
        let members = it
            .enum_body()
            .into_iter()
            .flat_map(|body| body.enum_members());
        decl.values = members
            .filter_map(|member| case_value(member.name(), ValueKind::EnumMember))
            .collect();
        return Some(decl);
    }
    if let Some(it) = ast::InterfaceDecl::cast(node) {
        let list = members(it.member_list());
        return Some(decl(ItemKind::Interface, it.name(), it.modifiers(), list));
    }
    if let Some(it) = ast::FunctionDecl::cast(node) {
        // `IShape.Area(): float => ...` implements an interface member; it
        // declares no name of its own.
        if it.explicit_impl().is_some() {
            return None;
        }
        return Some(decl(
            ItemKind::Function,
            it.name(),
            it.modifiers(),
            Vec::new(),
        ));
    }
    if member {
        return None;
    }
    if let Some(it) = ast::MacroDecl::cast(node) {
        return Some(decl(ItemKind::Macro, it.name(), it.modifiers(), Vec::new()));
    }
    if let Some(it) = ast::FieldDecl::cast(node) {
        let name = it.variable_declarator().and_then(|v| v.name());
        return Some(decl(ItemKind::Field, name, it.modifiers(), Vec::new()));
    }
    None
}

/// The fields, getters and constants among `members`.
fn member_values(members: &[ast::Member]) -> Vec<(ValueMember, ValueSource)> {
    members
        .iter()
        .filter_map(|member| {
            let (name, modifiers, kind) = match member {
                ast::Member::FieldDecl(field) => {
                    let name = field.variable_declarator()?.name();
                    (name, field.modifiers(), ValueKind::Field)
                }
                // `IShape.Name: string => ...` implements an interface
                // member and declares no name of its own.
                ast::Member::GetterDecl(getter) if getter.explicit_impl().is_none() => {
                    (getter.name(), getter.modifiers(), ValueKind::Getter)
                }
                _ => return None,
            };
            let token = name?.ident_token()?;
            let written = Written::of(modifiers);
            // Only a field declares a constant. `const` on a getter is
            // `MR0113` and is read as its fix leaves it: the getter stays
            // a getter, which no value of a struct stores
            // (`Signature::Struct` lists fields alone), and stays an
            // instance member unless it is `static` too.
            let is_const = written.is_const && kind == ValueKind::Field;
            let value = ValueMember {
                name: token_name(token),
                kind: if is_const { ValueKind::Const } else { kind },
                visibility: written.visibility_or_folder(),
                // A constant belongs to its type.
                is_static: is_const || written.is_static,
            };
            let source = ValueSource {
                name: token.text_range(),
                modifiers_start: modifiers_start(member.syntax()),
                visibility: written.visibility.map(|(_, token)| token.text_range()),
            };
            Some((value, source))
        })
        .collect()
}

/// An enum member or a union case, which is as visible as its type.
fn case_value(name: Option<ast::Name>, kind: ValueKind) -> Option<(ValueMember, ValueSource)> {
    let token = name?.ident_token()?;
    let value = ValueMember {
        name: token_name(token),
        kind,
        visibility: Visibility::Public,
        is_static: true,
    };
    let range = token.text_range();
    let source = ValueSource {
        name: range,
        modifiers_start: range.start(),
        visibility: None,
    };
    Some((value, source))
}

/// The visibility a modifier keyword writes, if it writes one.
pub(crate) fn visibility(kind: SyntaxKind) -> Option<Visibility> {
    match kind {
        SyntaxKind::PrivateKw => Some(Visibility::Private),
        SyntaxKind::FileKw => Some(Visibility::File),
        SyntaxKind::InternalKw => Some(Visibility::Internal),
        SyntaxKind::PublicKw => Some(Visibility::Public),
        _ => None,
    }
}

/// What a declaration's modifiers write, read in one pass over them.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Written<'a> {
    /// The first visibility modifier and the visibility it writes; a later
    /// one does not change it. `None` when none is written, which means the
    /// folder's visibility (see [`Written::visibility_or_folder`]).
    pub(crate) visibility: Option<(Visibility, SyntaxToken<'a>)>,
    /// Whether `static` is among them.
    pub(crate) is_static: bool,
    /// Whether `const` is among them.
    pub(crate) is_const: bool,
    /// Whether `async` is among them.
    pub(crate) is_async: bool,
    /// Whether `extern` is among them.
    pub(crate) is_extern: bool,
    /// Whether `mut` is among them and none of them has a write scope, so
    /// any code that sees the declaration may write it (§6.9). A `mut`
    /// written twice is `MR0111`; until it is fixed, a write scope on any
    /// of them narrows the writes, whatever their order, so the error
    /// opens no more writes than either spelling.
    pub(crate) is_mut_anywhere: bool,
}

impl<'a> Written<'a> {
    pub(crate) fn of(modifiers: impl IntoIterator<Item = ast::Modifier<'a>>) -> Self {
        let mut written = Self::default();
        let mut scoped = false;
        for modifier in modifiers {
            let Some(token) = modifier.kind() else {
                continue;
            };
            match token.kind() {
                SyntaxKind::MutKw => {
                    scoped |= modifier.write_scope().is_some();
                    written.is_mut_anywhere = !scoped;
                }
                SyntaxKind::StaticKw => written.is_static = true,
                SyntaxKind::ConstKw => written.is_const = true,
                SyntaxKind::AsyncKw => written.is_async = true,
                SyntaxKind::ExternKw => written.is_extern = true,
                kind => {
                    if written.visibility.is_none() {
                        written.visibility = visibility(kind).map(|v| (v, token));
                    }
                }
            }
        }
        written
    }

    /// The visibility written; none written is the folder's (D-97).
    pub(crate) fn visibility_or_folder(&self) -> Visibility {
        self.visibility
            .map_or(Visibility::Folder, |(visibility, _)| visibility)
    }
}

/// The built-in attributes the item tree reads on a declaration (§6.11).
/// Attributes are not resolved before macros run (M4), so only the bare
/// names `Import` and `NoReturn` count; any other attribute is left alone.
#[derive(Default)]
struct Attributes {
    /// `@Import(Lib = "...", Name = "...")`, with both arguments named and
    /// each a plain string literal, in either order.
    import: Option<Import>,
    /// `@NoReturn`, written once or more.
    no_return: bool,
}

impl Attributes {
    fn of(node: &SyntaxNode) -> Self {
        let mut found = Self::default();
        for attribute in node.children().filter_map(ast::Attribute::cast) {
            match attribute_name(attribute).as_deref() {
                Some(NO_RETURN) => found.no_return = true,
                Some(IMPORT) => found.import = found.import.or_else(|| import(attribute)),
                _ => {}
            }
        }
        found
    }
}

/// Whether the declaration `node` carries `@NoReturn` (§6.11), for one
/// the item tree does not keep as an item: a local function or an
/// extension method.
pub(crate) fn has_no_return(node: &SyntaxNode) -> bool {
    Attributes::of(node).no_return
}

/// What the `@Import` of the declaration `node` names (§13.9), when it
/// has one with both arguments as plain strings.
pub(crate) fn import_of(node: &SyntaxNode) -> Option<Import> {
    Attributes::of(node).import
}

/// The name of the attribute that imports a function from a library
/// (§13.9).
pub(crate) const IMPORT: &str = "Import";

/// The name of `function` when it has the `extern` modifier (§13.9), as
/// [`Written::of`] reads its modifiers; `None` for any other function, and
/// for one whose name the parser recovered from.
pub(crate) fn extern_name<'a>(function: &ast::FunctionDecl<'a>) -> Option<SyntaxToken<'a>> {
    if !Written::of(function.modifiers()).is_extern {
        return None;
    }
    function.name()?.ident_token()
}

/// The name of the attribute that makes a call of a function the never
/// type (§6.11).
pub(crate) const NO_RETURN: &str = "NoReturn";

/// The name of `attribute` when its path is one segment, in NFC.
pub(crate) fn attribute_name(attribute: ast::Attribute) -> Option<String> {
    let mut segments = attribute.path()?.path_segments();
    let name = segments.next()?.name_ref()?.ident_token()?;
    segments.next().is_none().then(|| token_name(name))
}

/// The name of the attribute that exports a function under a name C sees
/// (§13.7).
pub(crate) const EXPORT: &str = "Export";

/// The text of `expr` when it is a plain string literal, as `@Import` and
/// `@Export` take theirs (§13.9): not raw, not interpolated and not `u8`.
pub(crate) fn plain_string(expr: ast::Expr) -> Option<String> {
    let ast::Expr::LiteralExpr(literal) = expr else {
        return None;
    };
    let token = literal.value()?;
    if token.kind() != SyntaxKind::String {
        return None;
    }
    let (value, utf8) = mora_syntax::lexer::literal::string_value(token.text())?;
    (!utf8).then_some(value)
}

/// The library and the name an `@Import` attribute gives, when both are
/// named arguments that are plain string literals, neither empty.
fn import(attribute: ast::Attribute) -> Option<Import> {
    let (mut lib, mut name) = (None, None);
    for arg in attribute.attribute_arg_list()?.attribute_args() {
        let key = arg.name_ref()?.ident_token()?;
        let value = plain_string(arg.expr()?)?;
        match key.text() {
            "Lib" => lib = Some(value),
            "Name" => name = Some(value),
            _ => return None,
        }
    }
    // An empty string names no library and no symbol.
    let named = |value: Option<String>| value.filter(|value| !value.is_empty());
    Some(Import {
        lib: named(lib)?,
        name: named(name)?,
    })
}

/// The start of the first child of a declaration that is not an attribute
/// or trivia: where its modifiers start, or its keyword when it has none.
fn modifiers_start(node: &SyntaxNode) -> TextSize {
    node.children_with_tokens()
        .find(|element| !element.kind().is_trivia() && element.kind() != SyntaxKind::Attribute)
        .map_or(node.text_range().start(), |element| {
            element.text_range().start()
        })
}

#[cfg(test)]
mod tests {
    use crate::test_db::{TestDb, path};
    use crate::*;

    #[test]
    fn a_top_level_semicolon_is_not_a_statement() {
        let db = TestDb::new();
        for text in [
            "public struct S {}\n;\n",
            ";\n",
            "public struct S {}\n@Cfg(Debug = true) ;\n",
        ] {
            let file = db.file("src/A.mr", text);
            assert!(!item_tree(&db, file).has_statements(), "{text}");
        }
    }

    #[test]
    fn an_attributed_statement_is_a_top_level_statement() {
        let db = TestDb::new();
        for text in [
            "public struct S {}\n@Cfg(Debug = true) Log(1);\n",
            "public struct S {}\n@Cfg(Debug = true)\n",
        ] {
            let file = db.file("src/A.mr", text);
            assert!(item_tree(&db, file).has_statements(), "{text}");
        }
    }

    #[test]
    fn item_trees_have_no_positions() {
        let db = TestDb::new();
        let a = db.file("src/A.mr", "class A {\n    F() {}\n}\n");
        let b = db.file("src/B.mr", "\n\n  class A {   F() { let x = 1; }\n}");
        assert_eq!(item_tree(&db, a), item_tree(&db, b));
        assert_ne!(item_source_map(&db, a), item_source_map(&db, b));
    }

    #[test]
    fn an_extension_member_is_found_by_its_name_counting_from_one() {
        let db = TestDb::new();
        let text = "extension (v: int) {\n    public Twice(): int => v;\n}\n";
        let file = db.file("src/A.mr", text);
        let map = item_source_map(&db, file);
        let name = map.extension_member(0, 1).expect("the first member");
        assert_eq!(&text[name], "Twice");
        assert_eq!(map.extension_member(0, 0), None);
        assert_eq!(map.extension_member(0, 2), None);
        assert_eq!(map.extension_member(1, 1), None);
    }

    #[test]
    fn item_trees_keep_names_kinds_visibility_and_nesting() {
        let db = TestDb::new();
        let file = db.file(
            "src/A.mr",
            "global using static Std.Math;\nusing Json = Std.Json.JsonValue;\n\
         public struct Point {\n    private class Cache {}\n    static Main() {}\n    X: int;\n}\n\
         file enum Color { Red }\nconst Max: int = 5;\nArea(): int => 1;\nlet y = 2;\n",
        );
        let tree = item_tree(&db, file);
        let summary: Vec<_> = tree
            .items()
            .map(|(_, item)| {
                let parent = item.parent.map(|p| tree.item(p).name.as_str());
                (
                    item.name.as_str(),
                    item.kind,
                    item.visibility,
                    item.is_static,
                    parent,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("Point", ItemKind::Struct, Visibility::Public, false, None),
                (
                    "Cache",
                    ItemKind::Class,
                    Visibility::Private,
                    false,
                    Some("Point")
                ),
                (
                    "Main",
                    ItemKind::Function,
                    Visibility::Folder,
                    true,
                    Some("Point")
                ),
                ("Color", ItemKind::Enum, Visibility::File, false, None),
                ("Max", ItemKind::Field, Visibility::Folder, false, None),
                ("Area", ItemKind::Function, Visibility::Folder, false, None),
            ]
        );
        assert_eq!(tree.top_level().len(), 4);
        assert!(tree.has_statements());
        let usings = tree.usings();
        assert_eq!(
            usings[0],
            Using {
                global: true,
                is_static: true,
                alias: None,
                path: path("Std.Math"),
            }
        );
        assert_eq!(usings[1].alias.as_deref(), Some("Json"));
        assert_eq!(usings[1].path, path("Std.Json.JsonValue"));
    }

    #[test]
    fn only_a_value_without_static_in_a_namespace_is_a_constant() {
        let db = TestDb::new();
        let file = db.file(
            "src/A.mr",
            "const Max: int = 5;\nstatic Count: int = 0;\nArea(): int => 1;\nstruct P {}\n",
        );
        let tree = item_tree(&db, file);
        let constants: Vec<(&str, bool)> = tree
            .items()
            .map(|(_, item)| (item.name.as_str(), item.is_constant()))
            .collect();
        assert_eq!(
            constants,
            [
                ("Max", true),
                ("Count", false),
                ("Area", false),
                ("P", false)
            ]
        );
    }

    #[test]
    fn item_trees_keep_every_kind_of_declaration() {
        let db = TestDb::new();
        let text = "union Shape { Circle(r: float), Square(side: float); \
                    static Unit(): Shape => Circle(1.0); }\n\
                    interface IShape {\n    Area(): float;\n}\n\
                    macro Log(x: Expr) {\n}\n\
                    extension (s: Shape) {\n}\n\
                    class Square {\n    IShape.Area(): float => 1.0;\n    X: int;\n}\n";
        let file = db.file("src/A.mr", text);
        let tree = item_tree(&db, file);
        let summary: Vec<_> = tree
            .items()
            .map(|(_, item)| (item.name.as_str(), item.kind))
            .collect();
        assert_eq!(
            summary,
            [
                ("Shape", ItemKind::Union),
                ("Unit", ItemKind::Function),
                ("IShape", ItemKind::Interface),
                ("Area", ItemKind::Function),
                ("Log", ItemKind::Macro),
                ("Square", ItemKind::Class),
            ]
        );
    }

    #[test]
    fn item_trees_list_extension_blocks_as_their_bodies_number_them() {
        // Member `n` of block `b` is the body owner `Extension(b, n)`: a
        // field, which `MR0115` reports, is not counted.
        let text = "struct S {\n    X: int;\n}\n\
                    public extension (s: S) {\n    public Twice(): int => 2;\n    \
                    Y: int;\n    internal Half: int => 1;\n    \
                    Last<T>(t: T): int => 3;\n}\n\
                    extension<T> (t: T[]) {\n    First(): T => t[0];\n}\n";
        let db = TestDb::new();
        let file = db.file("src/A.mr", text);
        let tree = item_tree(&db, file);
        let blocks: Vec<_> = tree
            .extensions()
            .iter()
            .map(|block| {
                let members: Vec<_> = block
                    .members
                    .iter()
                    .map(|member| {
                        (
                            member.name.as_str(),
                            member.is_method,
                            member.is_generic,
                            member.visibility,
                        )
                    })
                    .collect();
                (block.visibility, block.is_generic, members)
            })
            .collect();
        assert_eq!(
            blocks,
            [
                (
                    Visibility::Public,
                    false,
                    vec![
                        ("Twice", true, false, Visibility::Public),
                        ("Half", false, false, Visibility::Internal),
                        ("Last", true, true, Visibility::Folder),
                    ]
                ),
                (
                    Visibility::Folder,
                    true,
                    vec![("First", true, false, Visibility::Folder)]
                ),
            ]
        );
        // The item tree's items are unchanged: blocks are not items.
        assert_eq!(tree.items().count(), 1);
        let owners: Vec<_> = body_owners(&db, file)
            .into_iter()
            .filter(|owner| matches!(owner, BodyOwner::Extension(..)))
            .collect();
        assert_eq!(
            owners,
            [
                BodyOwner::Extension(0, 0),
                BodyOwner::Extension(0, 1),
                BodyOwner::Extension(0, 2),
                BodyOwner::Extension(0, 3),
                BodyOwner::Extension(1, 0),
                BodyOwner::Extension(1, 1),
            ]
        );
    }

    #[test]
    fn item_trees_keep_extern_imports_and_no_return() {
        let db = TestDb::new();
        let text = "@Import(Lib = \"mora_rt\", Name = \"x\") internal extern F(): int;\n\
                    @Import(Name = \"y\", Lib = \"c\")\nextern G(): ();\n\
                    @NoReturn @Import(Lib = \"mora_rt\", Name = \"z\") public extern Stop();\n\
                    @Unknown(Lib = \"c\", Name = \"w\") H() {}\n\
                    @Import(Lib = \"c\") extern NoName();\n\
                    @Import(\"c\", \"v\") extern Positional();\n\
                    @Import(Lib = `c`, Name = \"u\") extern Raw();\n\
                    @NoReturn @NoReturn Twice() {}\n\
                    @Std.NoReturn Qualified() {}\n\
                    @Import(Lib = \"c\"u8, Name = \"t\") extern Bytes();\n\
                    @Import(Lib = \"c\", Name = \"s\", Other = \"o\") extern Extra();\n\
                    @Import(Lib = c, Name = \"e\") extern NotLiteral();\n\
                    @Import(Lib = \"c\", Name = \"a\") @Import(Lib = \"d\", Name = \"b\")\n\
                    extern TwoImports();\n";
        let file = db.file("src/A.mr", text);
        let tree = item_tree(&db, file);
        let summary: Vec<_> = tree
            .items()
            .map(|(_, item)| {
                let import = item
                    .import
                    .as_ref()
                    .map(|import| (import.lib.as_str(), import.name.as_str()));
                (item.name.as_str(), item.is_extern, import, item.no_return)
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("F", true, Some(("mora_rt", "x")), false),
                ("G", true, Some(("c", "y")), false),
                ("Stop", true, Some(("mora_rt", "z")), true),
                ("H", false, None, false),
                ("NoName", true, None, false),
                ("Positional", true, None, false),
                ("Raw", true, None, false),
                ("Twice", false, None, true),
                ("Qualified", false, None, false),
                ("Bytes", true, None, false),
                ("Extra", true, None, false),
                ("NotLiteral", true, None, false),
                ("TwoImports", true, Some(("c", "a")), false),
            ]
        );
    }

    #[test]
    fn only_a_function_item_keeps_no_return() {
        // `@NoReturn` is for functions (§6.11): a type or a value that
        // carries it is not one.
        let db = TestDb::new();
        let text = "@NoReturn struct S {\n    @NoReturn M() {}\n    @NoReturn static N() {}\n}\n\
                    @NoReturn interface I {}\n@NoReturn enum E { A }\n\
                    @NoReturn const C: int = 1;\n@NoReturn static V: int = 2;\n";
        let file = db.file("src/A.mr", text);
        let kept: Vec<_> = item_tree(&db, file)
            .items()
            .map(|(_, item)| (item.name.as_str(), item.no_return))
            .collect();
        assert_eq!(
            kept,
            [
                ("S", false),
                ("M", true),
                ("N", true),
                ("I", false),
                ("E", false),
                ("C", false),
                ("V", false),
            ]
        );
    }

    #[test]
    fn broken_usings_keep_what_they_name() {
        let db = TestDb::new();
        let file = db.file("src/A.mr", "using;\nusing A.;\nusing B.1;\nusing C;\n");
        let paths: Vec<_> = item_tree(&db, file)
            .usings()
            .iter()
            .map(|using| using.path.join("."))
            .collect();
        assert_eq!(paths, ["A", "B", "C"]);
    }
}
