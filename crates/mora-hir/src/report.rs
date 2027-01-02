mod containment;
mod exports;
mod externs;
mod modifiers;
pub(crate) mod names;

use mora_diag::{Applicability, Diagnostic, Fix, Label, TextEdit, codes};
use mora_span::{Db, Project, SourceFile, Span, TextRange, TextSize};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::arena::arena_index;
use crate::bodies::{
    BodyError, LocalKind, RefDefaultRanges, body, body_owners, body_resolution, body_scope,
    body_source_map,
};
use crate::defs::{FolderProblem, ItemId, NamespaceFolder, NamespaceId, def_map};
use crate::entry::{candidates, entry_diagnostics};
use crate::extensions::{
    ExtensionMemberId, extension_block, extension_member, extension_members, extension_visibility,
};
use crate::inference::{Source, parameter_key, ty_name, type_error, type_errors, unnamed};
use crate::items::{ItemKind, Visibility, item_source_map, item_tree, signature_sources};
use crate::resolve::{
    ResolveErrorKind, Resolved, STD, Scope, effective_visibility, enclosing_types, file_scope,
    item_data, resolve_using, value_visible, visible_names,
};
use crate::signature::{SignatureError, SignatureErrorKind, signature, signature_errors};
use crate::suggest::closest;
use crate::ty::Signature;
use crate::type_ref::type_keywords;
use containment::containment_diagnostics;
use exports::export_diagnostics;
use externs::extern_diagnostics;
use modifiers::{modifier_diagnostics, std_only};
use names::{NameEntry, NameSet, Overload};

pub(crate) use modifiers::remove_keyword;

/// The diagnostics of a project's folders (`MR0121`), the paths in its
/// `using` directives, signatures and bodies (`MR0127`, `MR0128`, `MR0129`,
/// `MR0123`), the names of members of types and extension blocks and of
/// the declarations and subfolders of each namespace (`MR0146`), the modifiers
/// written twice, that conflict or that do not apply (`MR0111`, `MR0112`,
/// `MR0113`), its constants without a value (`MR0114`), the members its
/// declarations cannot have (`MR0115`), outside the standard library its
/// `extern` functions (`MR0452`) and `@NoReturn` attributes (`MR0255`),
/// everywhere its `@Export` attributes (`MR0455`, and `MR0508` for a name
/// that passes, outside the standard library),
/// in the standard library the shape of its `extern` functions (`MR0451`,
/// `MR0453`, `MR0454`),
/// structs that hold themselves by value (`MR0150`), the locals of its bodies
/// (`MR0180`), the types in its bodies (`MR0010`, `MR0203`, `MR0204`) and
/// its entry point (`MR0119`, `MR0120`, `MR0124`, `MR0125`). Lexical and
/// syntax errors come from [`crate::parse`].
#[salsa::tracked(returns(ref))]
pub fn diagnostics(db: &dyn Db, project: Project) -> Vec<Diagnostic> {
    let map = def_map(db, project);
    let mut out = Vec::new();
    for problem in map.folder_problems() {
        out.push(folder(db, problem));
    }
    for file in map.files() {
        usings(db, project, file, &mut out);
        signatures(db, project, file, &mut out);
        member_names(db, project, file, &mut out);
        out.extend(modifier_diagnostics(db, file).iter().cloned());
        if project.is_std(db) {
            out.extend(extern_diagnostics(db, file).iter().cloned());
        } else {
            out.extend(std_only(db, file).iter().cloned());
        }
        // The standard library is spared the `MR0508` of a valid name.
        let is_std = project.is_std(db);
        out.extend(
            export_diagnostics(db, file)
                .iter()
                .filter(|export| !(is_std && export.named))
                .map(|export| export.diagnostic.clone()),
        );
        out.extend(body_diagnostics(db, project, file).iter().cloned());
    }
    for file in map.files() {
        out.extend(
            extension_name_diagnostics(db, project, file)
                .iter()
                .cloned(),
        );
    }
    let mut namespaces: Vec<NamespaceId> = Vec::new();
    for namespace in map.files().filter_map(|file| map.file_namespace(file)) {
        if !namespaces.contains(&namespace) {
            namespaces.push(namespace);
        }
    }
    for namespace in namespaces {
        out.extend(
            namespace_name_diagnostics(db, project, namespace)
                .iter()
                .cloned(),
        );
    }
    out.extend(containment_diagnostics(db, project).iter().cloned());
    entry_diagnostics(db, project, map, &mut out);
    out
}

/// The start of a file: where a diagnostic about the file as a whole points.
fn file_start(db: &dyn Db, file: SourceFile) -> Span {
    Span::file_start(file.id(db))
}

/// The label at the first file of a folder (§4.2).
fn in_folder(db: &dyn Db, file: SourceFile, folder: &str) -> Label {
    Label::new(file_start(db, file), format!("this file is in `{folder}`"))
}

fn folder(db: &dyn Db, problem: &FolderProblem) -> Diagnostic {
    match problem {
        FolderProblem::Invalid { folder, file } => {
            let name = folder.rsplit('/').next().unwrap_or(folder);
            Diagnostic::error(
                codes::MR0121,
                format!("the folder `{folder}` does not give a namespace name"),
                in_folder(db, *file, folder),
            )
            .with_note(format!(
                "a folder's name in PascalCase names its namespace, and `{name}` does not give an identifier"
            ))
        }
        FolderProblem::Clash {
            folder,
            other,
            namespace,
            file,
            other_file,
            same_in_nfc,
        } => {
            let diagnostic = Diagnostic::error(
                codes::MR0121,
                format!(
                    "the folders `{other}` and `{folder}` both give the namespace `{namespace}`"
                ),
                in_folder(db, *file, folder),
            )
            .with_secondary(in_folder(db, *other_file, other));
            match same_in_nfc {
                Some(same) => diagnostic.with_note(format!(
                    "`{same}` and `{folder}` differ only in Unicode normalization. Rename one of them."
                )),
                None => diagnostic,
            }
        }
    }
}

/// The errors in the paths of a file's `using` directives.
fn usings(db: &dyn Db, project: Project, file: SourceFile, out: &mut Vec<Diagnostic>) {
    let tree = item_tree(db, file);
    let map = item_source_map(db, file);
    let scope = Scope::file(project, file);
    for (index, using) in tree.usings().iter().enumerate() {
        let Err(error) = resolve_using(db, scope, &using.path) else {
            continue;
        };
        let name = &using.path[error.segment];
        let span = Span::new(file.id(db), map.using(index).segments[error.segment]);
        out.push(resolve_error(
            db,
            scope,
            name,
            span,
            error.kind,
            Lookup::Using,
        ));
    }
}

/// The errors in the types of the signatures of a file's items.
fn signatures(db: &dyn Db, project: Project, file: SourceFile, out: &mut Vec<Diagnostic>) {
    let sources = signature_sources(db, file);
    for (idx, _) in item_tree(db, file).items() {
        let item = Scope::file(project, file).item(idx);
        let source = &sources[arena_index(idx)];
        for error in signature_errors(db, item) {
            let range = source.paths[error.path][error.segment];
            let span = Span::new(file.id(db), range);
            let member = |field: Option<usize>| match (field, signature(db, item)) {
                (Some(field), Signature::Struct(fields)) => fields[field].name.clone(),
                _ => item_data(db, item).name.clone(),
            };
            out.push(signature_error(db, error, span, member));
        }
    }
}

/// The diagnostic for a path in a type that is wrong. `member` names what
/// has the type, from the field it is on, for `MR0123`.
fn signature_error(
    db: &dyn Db,
    error: &SignatureError,
    span: Span,
    member: impl FnOnce(Option<usize>) -> String,
) -> Diagnostic {
    let name = &error.name;
    match &error.kind {
        SignatureErrorKind::Resolve(scope, kind) => {
            resolve_error(db, *scope, name, span, kind.clone(), Lookup::Type)
        }
        SignatureErrorKind::NotAType(resolved) => not_a_type(db, name, span, resolved),
        SignatureErrorKind::LessVisible {
            ty,
            field,
            member: visibility,
        } => less_visible(db, name, span, *ty, &member(*field), *visibility),
    }
}

/// `MR0127` for a path in a type position that names something else.
fn not_a_type(db: &dyn Db, name: &str, span: Span, resolved: &Resolved) -> Diagnostic {
    // A namespace, an item or overloads, which all have a name.
    let full = full_name(db, resolved).unwrap_or_default();
    let what = format!("{} `{full}`", kind_name(db, resolved));
    Diagnostic::error(
        codes::MR0127,
        format!("`{name}` is not a type"),
        Label::new(span, format!("this is {what}")),
    )
}

/// `MR0209`: the `ref` parameter `name` has a default value, with the fixes
/// that remove the default or the `ref`.
fn ref_default(db: &dyn Db, file: SourceFile, name: &str, written: RefDefaultRanges) -> Diagnostic {
    let id = file.id(db);
    Diagnostic::error(
        codes::MR0209,
        format!(
            "the `ref` parameter `{name}` cannot have a default value, because every call must pass a variable it can change"
        ),
        Label::new(
            Span::new(id, written.value),
            "this default cannot be passed by `ref`",
        ),
    )
    .with_note("a `ref` argument is a variable the function changes, and a default is a fixed value")
    .with_fix(Fix::review(
        "remove the default value",
        vec![TextEdit::replace(Span::new(id, written.default), "")],
    ))
    .with_fix(remove_keyword(
        id,
        file.text(db),
        written.keyword,
        Applicability::Review,
        "remove `ref`",
    ))
}

/// The errors in the bodies of a file: `MR0180`, names and types that do
/// not resolve, and type errors. A file whose bodies did not change keeps
/// its result.
#[salsa::tracked(returns(ref))]
fn body_diagnostics(db: &dyn Db, project: Project, file: SourceFile) -> Vec<Diagnostic> {
    let id = file.id(db);
    let tree = item_tree(db, file);
    let mut out = Vec::new();
    for owner in body_owners(db, file) {
        let body = body(db, file, owner);
        let map = body_source_map(db, file, owner);
        let scope = body_scope(project, file, owner);
        for &(local, earlier) in &body.shadows {
            let name = &body.locals[local].name;
            let what = match body.locals[earlier].kind {
                LocalKind::Param => "parameter",
                _ => "local",
            };
            out.push(
                Diagnostic::error(
                    codes::MR0180,
                    format!("`{name}` is already the name of a {what} in scope"),
                    Label::new(Span::new(id, map.local(local)), "declared again here"),
                )
                .with_secondary(Label::new(
                    Span::new(id, map.local(earlier)),
                    format!("the {what} `{name}` is declared here"),
                ))
                .with_note(
                    "a local may not shadow another; a name can be used again once the first is out of scope",
                ),
            );
        }
        for &local in &body.ref_defaults {
            out.push(ref_default(
                db,
                file,
                &body.locals[local].name,
                map.ref_defaults[&local],
            ));
        }
        for error in &body_resolution(db, project, file, owner).errors {
            out.push(match error {
                BodyError::Path {
                    expr,
                    scope: at,
                    segment,
                    name,
                    error,
                } => {
                    let span = Span::new(id, map.path_segments[expr][*segment]);
                    let mut extra: Vec<String> = Vec::new();
                    if *segment == 0 {
                        extra.extend(
                            body.locals_in_scope(*at)
                                .map(|local| body.locals[local].name.clone()),
                        );
                        for ty in enclosing_types(tree, scope.within) {
                            extra.extend(tree.item(ty).values.iter().map(|v| v.name.clone()));
                        }
                    }
                    resolve_error(db, scope, name, span, error.clone(), Lookup::Expr(extra))
                }
                BodyError::Member {
                    expr,
                    name,
                    within,
                    error,
                } => {
                    let span = Span::new(id, map.member_names[expr]);
                    let mut extra = Vec::new();
                    if let Resolved::Item(ty) = within {
                        let values = &item_data(db, *ty).values;
                        extra.extend(
                            values
                                .iter()
                                .filter(|value| value_visible(db, *ty, value, scope))
                                .map(|value| value.name.clone()),
                        );
                    }
                    let error = match error {
                        // The lookup started at `within`, which the message names.
                        ResolveErrorKind::Unresolved { .. } => ResolveErrorKind::Unresolved {
                            within: Some(within.clone()),
                        },
                        other => other.clone(),
                    };
                    resolve_error(db, scope, name, span, error, Lookup::Expr(extra))
                }
                BodyError::Type(error) => {
                    let span = Span::new(id, map.type_paths[error.path][error.segment]);
                    signature_error(db, error, span, |_| body.name.clone())
                }
                BodyError::Capture { expr, index, name } => {
                    let span = Span::new(id, map.captures[&(*expr, *index)]);
                    Diagnostic::error(
                        codes::MR0127,
                        format!("cannot find the local `{name}`"),
                        Label::new(span, "no local of this name is in scope"),
                    )
                    .with_note("a capture list names locals or parameters of the enclosing code, or `this`")
                }
            });
        }
        let source = Source {
            db,
            file,
            body,
            map,
        };
        for error in &type_errors(db, project, file, owner) {
            out.push(type_error(&source, error));
        }
    }
    // Each body reports its errors by kind; the file reads them in order.
    out.sort_by_key(|diagnostic| diagnostic.primary.span.range.start());
    out
}

/// Where a name that does not resolve was looked up, which decides what is
/// suggested in its place.
enum Lookup {
    /// A `using` directive, without what directives open.
    Using,
    /// A type, which also suggests the type keywords.
    Type,
    /// An expression, which also suggests these names: the locals in scope
    /// and the value members of the enclosing types.
    Expr(Vec<String>),
}

/// Membership in the app's entry point candidates, shared by the name checks.
#[salsa::tracked(returns(ref))]
fn main_candidates(db: &dyn Db, project: Project) -> FxHashSet<ItemId> {
    candidates(db, project).mains.iter().copied().collect()
}

/// `MR0146`: nested types, methods and value members share one set of
/// names (§6.9). Constructors, operators and indexers have no name.
/// Two entry point candidates never conflict here. Their diagnostic
/// is `MR0124` (§4.6).
fn member_names(db: &dyn Db, project: Project, file: SourceFile, out: &mut Vec<Diagnostic>) {
    let tree = item_tree(db, file);
    let map = item_source_map(db, file);
    let id = file.id(db);
    let scope = Scope::file(project, file);
    let mains = main_candidates(db, project);
    for (idx, item) in tree.items() {
        let values = item
            .values
            .iter()
            .zip(&map.item(idx).values)
            .map(|(value, source)| (source.name, value.name.as_str(), Overload::Plain));
        let members = item.members.iter().map(|&member| {
            let data = tree.item(member);
            let overload = if data.kind == ItemKind::Function {
                let method = scope.item(member);
                Overload::Function {
                    key: signature(db, method).as_function().and_then(parameter_key),
                    candidate: mains.contains(&method),
                }
            } else {
                Overload::Plain
            };
            (map.item(member).name, data.name.as_str(), overload)
        });
        let mut declarations: Vec<_> = values.chain(members).collect();
        declarations.sort_by_key(|(range, _, _)| range.start());
        let mut names = NameSet::default();
        for (range, name, overload) in declarations {
            let entry = NameEntry {
                file: None,
                overload,
            };
            let Some(first) = names.feed(name, entry, range) else {
                continue;
            };
            out.push(declared_again(
                format!("`{name}` is already declared in `{}`", item.name),
                Span::new(id, range),
                first_declared(Span::new(id, first)),
                "the members of a type share one set of names; only methods with different parameter types may share a name, as overloads",
            ));
        }
    }
}

fn first_declared(span: Span) -> Label {
    Label::new(span, "first declared here")
}

/// `MR0146` with `message`: a name declared again at `again`, first
/// declared at `first`, with `note`, the rule of the names it shares.
fn declared_again(message: String, again: Span, first: Label, note: &str) -> Diagnostic {
    Diagnostic::error(
        codes::MR0146,
        message,
        Label::new(again, "declared again here"),
    )
    .with_secondary(first)
    .with_note(note)
}

/// Subfolders and declarations of a namespace share a set of names (§6.9).
/// Only functions can overload. Two entry point candidates get `MR0124`.
/// A `file` declaration is visible only in its file (§4.5). Two such
/// declarations in different files never meet, but a `file` declaration
/// and a wider one do. A subfolder gets a secondary label at its first
/// file, as in `MR0121` (§4.2). A namespace whose declarations did not
/// change keeps its result.
#[salsa::tracked(returns(ref))]
fn namespace_name_diagnostics(
    db: &dyn Db,
    project: Project,
    namespace: NamespaceId,
) -> Vec<Diagnostic> {
    #[derive(Clone, Copy)]
    enum First<'a> {
        Folder(&'a NamespaceFolder),
        Item(ItemId),
    }

    let map = def_map(db, project);
    let scope = map.namespace(namespace);
    let mains = main_candidates(db, project);
    let mut out = Vec::new();
    let mut names = NameSet::default();
    for (name, &child) in &scope.children {
        if let Some(folder) = map.namespace(child).folder.as_ref() {
            let entry = NameEntry {
                file: None,
                overload: Overload::Plain,
            };
            names.feed(name, entry, First::Folder(folder));
        }
    }
    for (name, items) in &scope.items {
        for &item in items {
            let overload = match signature(db, item).as_function() {
                Some(function) => Overload::Function {
                    key: parameter_key(function),
                    candidate: mains.contains(&item),
                },
                None => Overload::Plain,
            };
            let entry = NameEntry {
                file: file_scope(db, item),
                overload,
            };
            let Some(first) = names.feed(name, entry, First::Item(item)) else {
                continue;
            };
            let label = match first {
                First::Item(first) => first_declared(item_name_span(db, first)),
                First::Folder(folder) => in_folder(db, folder.file, &folder.path),
            };
            out.push(declared_again(
                format!(
                    "`{name}` is already declared in `{}`",
                    map.namespace_path(namespace)
                ),
                item_name_span(db, item),
                label,
                "the declarations of a namespace and its subfolders share one set of names; only functions with different parameter types may share a name, as overloads",
            ));
        }
    }
    out
}

/// This file's share of the namespace's extension diagnostics (§6.9),
/// in text order. The file keeps its result while its extension blocks
/// and the namespace's index do not change.
#[salsa::tracked(returns(ref))]
fn extension_name_diagnostics(db: &dyn Db, project: Project, file: SourceFile) -> Vec<Diagnostic> {
    if item_tree(db, file).extensions().is_empty() {
        return Vec::new();
    }
    let Some(namespace) = def_map(db, project).file_namespace(file) else {
        return Vec::new();
    };
    namespace_extension_diagnostics(db, project, namespace)
        .get(&file)
        .cloned()
        .unwrap_or_default()
}

/// Extension blocks of one receiver type in one namespace share names
/// across files (§6.9). A `file` declaration is visible only in its file
/// (§4.5). Two such declarations in different files never meet, but a
/// `file` declaration and a wider one do. Check each name once for the
/// namespace and group the diagnostics by file in text order.
#[salsa::tracked(returns(ref))]
fn namespace_extension_diagnostics(
    db: &dyn Db,
    project: Project,
    namespace: NamespaceId,
) -> FxHashMap<SourceFile, Vec<Diagnostic>> {
    let map = def_map(db, project);
    let mut files = FxHashMap::default();
    let mut conflicts = FxHashMap::default();
    for (name, members) in extension_members(db, project, namespace) {
        let mut names = NameSet::default();
        for indexed in members {
            let Some(receiver) = &indexed.receiver else {
                continue;
            };
            let id = indexed.member;
            let Some(first) = names.feed(unnamed(receiver), NameEntry::extension(db, id), id)
            else {
                continue;
            };
            files.entry(id.file).or_insert_with(Vec::new);
            let diagnostic = declared_again(
                format!(
                    "`{name}` is already declared for `{}` in `{}`",
                    ty_name(db, receiver),
                    map.namespace_path(namespace)
                ),
                Declared::Extension(id).name_span(db),
                first_declared(Declared::Extension(first).name_span(db)),
                "the extension blocks of one type in one namespace share one set of names; only methods with different parameter types may share a name, as overloads",
            );
            conflicts.insert(id, diagnostic);
        }
    }
    for (&file, out) in &mut files {
        for (block, decl) in (0u32..).zip(item_tree(db, file).extensions()) {
            for (member, _) in (1u32..).zip(&decl.members) {
                let id = ExtensionMemberId {
                    project,
                    file,
                    block,
                    member,
                };
                if let Some(diagnostic) = conflicts.remove(&id) {
                    out.push(diagnostic);
                }
            }
        }
    }
    files
}

/// The diagnostic for a path that does not resolve from `scope`. A type
/// position also suggests the keywords that name types.
fn resolve_error(
    db: &dyn Db,
    scope: Scope,
    name: &str,
    span: Span,
    kind: ResolveErrorKind,
    lookup: Lookup,
) -> Diagnostic {
    match kind {
        ResolveErrorKind::Unresolved { within } => {
            let with_imports = !matches!(lookup, Lookup::Using);
            let mut candidates = visible_names(db, scope, within.as_ref(), with_imports);
            match lookup {
                Lookup::Type if within.is_none() => {
                    candidates.extend(type_keywords().map(str::to_owned));
                }
                Lookup::Expr(extra) => candidates.extend(extra),
                _ => {}
            }
            candidates.sort();
            candidates.dedup();
            let suggestion = closest(name, &candidates);
            unresolved(db, name, span, within, suggestion)
        }
        ResolveErrorKind::Ambiguous(candidates) => ambiguous(db, name, span, &candidates),
        ResolveErrorKind::NotVisible(item) => {
            not_visible(db, scope, name, span, Declared::Item(item))
        }
    }
}

/// `MR0127`: `name`, at `span`, is not found, in `within` when it is a
/// member, with `suggestion`, the closest name, as a fix.
pub(crate) fn unresolved(
    db: &dyn Db,
    name: &str,
    span: Span,
    within: Option<Resolved>,
    suggestion: Option<&str>,
) -> Diagnostic {
    let message = match within.as_ref().and_then(|within| full_name(db, within)) {
        Some(within) => format!("cannot find `{name}` in `{within}`"),
        None => format!("cannot find `{name}`"),
    };
    let diagnostic = Diagnostic::error(codes::MR0127, message, Label::new(span, "not found"));
    match suggestion {
        Some(suggestion) => diagnostic.with_fix(Fix::review(
            format!("did you mean `{suggestion}`?"),
            vec![TextEdit::replace(span, suggestion)],
        )),
        None => diagnostic,
    }
}

/// `MR0123`: the signature of `member` mentions the type `ty`, which is
/// visible in less of the program than the member.
fn less_visible(
    db: &dyn Db,
    name: &str,
    span: Span,
    ty: ItemId,
    member_name: &str,
    member: Visibility,
) -> Diagnostic {
    let region = |visibility| match visibility {
        Visibility::Public => "everywhere",
        Visibility::Internal => "in its project",
        Visibility::Folder => "in its folder",
        Visibility::File => "in its file",
        Visibility::Private => "inside its type",
    };
    let narrower = effective_visibility(db, ty);
    let mut diagnostic = Diagnostic::error(
        codes::MR0123,
        format!(
            "`{member_name}` is visible {}, but its signature mentions `{name}`, which is visible only {}",
            region(member),
            region(narrower),
        ),
        Label::new(span, format!("less visible than `{member_name}`")),
    )
    .with_secondary(Label::new(item_name_span(db, ty), "declared here"))
    .with_note(
        "code that can use a member must be able to name the types in its signature; \
         make the type more visible or the member less visible",
    );
    // Marking the type helps only when the types around it are visible enough.
    let tree = item_tree(db, ty.file);
    let parents_allow = enclosing_types(tree, tree.item(ty.item).parent)
        .all(|parent| tree.item(parent).visibility >= member);
    let keyword = match member {
        Visibility::Public => Some("public"),
        Visibility::Internal => Some("internal"),
        _ => None,
    };
    let fix = keyword
        .filter(|_| parents_allow)
        .and_then(|keyword| Declared::Item(ty).widening(db, name, keyword));
    if let Some(fix) = fix {
        diagnostic = diagnostic.with_fix(fix);
    }
    diagnostic
}

fn ambiguous(db: &dyn Db, name: &str, span: Span, candidates: &[Resolved]) -> Diagnostic {
    let names: Vec<Option<String>> = candidates
        .iter()
        .map(|candidate| full_name(db, candidate))
        .collect();
    let described: Vec<String> = candidates
        .iter()
        .zip(&names)
        .filter_map(|(candidate, name)| {
            Some(format!("{} `{}`", kind_name(db, candidate), name.as_ref()?))
        })
        .collect();
    let remedy = if names.windows(2).all(|pair| pair[0] == pair[1]) {
        "rename one of them"
    } else {
        "write more of the path to choose one"
    };
    let note = format!("it could be {}; {remedy}", described.join(" or "));
    // An overload set is one candidate but several declarations.
    let declarations: usize = candidates
        .iter()
        .map(|candidate| match candidate {
            Resolved::Functions(items) => items.len(),
            _ => 1,
        })
        .sum();
    let mut diagnostic = Diagnostic::error(
        codes::MR0128,
        format!("`{name}` is ambiguous"),
        Label::new(span, format!("`{name}` names {declarations} declarations")),
    )
    .with_note(note);
    for candidate in candidates {
        let items = match candidate {
            Resolved::Item(item) => std::slice::from_ref(item),
            Resolved::Functions(items) => items.as_slice(),
            Resolved::Namespace(_) | Resolved::External(_) => &[],
        };
        for &item in items {
            diagnostic =
                diagnostic.with_secondary(Label::new(item_name_span(db, item), "declared here"));
        }
    }
    diagnostic
}

/// A declaration a use may not see: an item, the value member at an
/// index of a type, such as a field, or a member of an extension block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Declared {
    Item(ItemId),
    Value(ItemId, u32),
    Extension(ExtensionMemberId),
}

impl Declared {
    /// The project and the file that declare it.
    fn place(self) -> (Project, SourceFile) {
        match self {
            Self::Item(item) | Self::Value(item, _) => (item.project, item.file),
            Self::Extension(member) => (member.project, member.file),
        }
    }

    /// The visibility after the types, or the block, around the
    /// declaration narrow it.
    fn visibility(self, db: &dyn Db) -> Visibility {
        match self {
            Self::Item(item) => effective_visibility(db, item),
            Self::Value(ty, index) => item_data(db, ty).values[index as usize]
                .visibility
                .min(effective_visibility(db, ty)),
            Self::Extension(member) => extension_visibility(db, member),
        }
    }

    /// Where its name is written.
    pub(crate) fn name_span(self, db: &dyn Db) -> Span {
        match self {
            Self::Item(item) => item_name_span(db, item),
            Self::Value(ty, index) => {
                let source = item_source_map(db, ty.file).item(ty.item);
                Span::new(ty.file.id(db), source.values[index as usize].name)
            }
            Self::Extension(member) => {
                let map = item_source_map(db, member.file);
                let name = map.extension_member(member.block, member.member);
                Span::new(member.file.id(db), name.unwrap_or_default())
            }
        }
    }

    /// The fix that marks it, `name`, with the visibility `keyword`,
    /// `internal` or `public`: it edits its own modifier, and for an
    /// extension member its block's too when the block is narrower. A type
    /// around an item that the use cannot see fails the lookup first, so an
    /// item needs only its own. `None` for a declaration of the standard
    /// library, which is embedded in the toolchain and no edit reaches
    /// (§14.15).
    fn widening(self, db: &dyn Db, name: &str, keyword: &str) -> Option<Fix> {
        let (project, file) = self.place();
        if project.is_std(db) {
            return None;
        }
        let map = item_source_map(db, file);
        let edit = |(modifier, start): (Option<TextRange>, TextSize)| {
            let id = file.id(db);
            match modifier {
                Some(range) => TextEdit::replace(Span::new(id, range), keyword),
                None => TextEdit::insert(id, start, format!("{keyword} ")),
            }
        };
        let edits = match self {
            Self::Item(item) => {
                let source = map.item(item.item);
                vec![edit((source.visibility, source.modifiers_start))]
            }
            Self::Value(ty, index) => {
                let value = &map.item(ty.item).values[index as usize];
                vec![edit((value.visibility, value.modifiers_start))]
            }
            Self::Extension(member) => {
                let wanted = match keyword {
                    "public" => Visibility::Public,
                    _ => Visibility::Internal,
                };
                let block = map.extension(member.block);
                let own = map.extension_member_source(member.block, member.member);
                let narrower = [
                    (
                        extension_block(db, member).visibility,
                        block.map(|it| (it.visibility, it.modifiers_start)),
                    ),
                    (
                        extension_member(db, member).visibility,
                        own.map(|it| (it.visibility, it.modifiers_start)),
                    ),
                ];
                narrower
                    .into_iter()
                    .filter(|&(visibility, _)| visibility < wanted)
                    .filter_map(|(_, written)| written.map(edit))
                    .collect()
            }
        };
        Some(Fix::review(format!("mark `{name}` `{keyword}`"), edits))
    }
}

/// `MR0129`: the use at `span`, in `scope`, names `name`, the declaration
/// `declared`, which it cannot see. Names where the declaration is visible
/// and where the use is, and offers to widen it (§4.5).
pub(crate) fn not_visible(
    db: &dyn Db,
    scope: Scope,
    name: &str,
    span: Span,
    declared: Declared,
) -> Diagnostic {
    let (project, file) = declared.place();
    let declared_in = file_namespace(db, project, file).unwrap_or_default();
    let used_in = file_namespace(db, scope.project, scope.file).unwrap_or_default();
    let same_project = project == scope.project;
    let (message, note) = match declared.visibility(db) {
        _ if !same_project => (
            format!("`{name}` is not public, so `{used_in}` cannot see it"),
            format!(
                "only `public` declarations of `{declared_in}` are visible to the projects that depend on it"
            ),
        ),
        Visibility::Folder => (
            format!("`{name}` is visible only in `{declared_in}`, not in `{used_in}`"),
            format!(
                "a declaration without a visibility modifier is visible only in its folder; mark it `internal` to use it from `{used_in}`"
            ),
        ),
        Visibility::File => (
            format!("`{name}` is visible only in `{}`", file.path(db)),
            "a `file` declaration is visible only in the file that declares it".to_owned(),
        ),
        Visibility::Private if matches!(declared, Declared::Extension(_)) => (
            format!("`{name}` is private to the extension block that declares it"),
            "a `private` member is visible only inside its extension block".to_owned(),
        ),
        Visibility::Private | Visibility::Internal | Visibility::Public => (
            format!("`{name}` is private to the type that declares it"),
            "a `private` member is visible only inside its type".to_owned(),
        ),
    };
    let keyword = if same_project { "internal" } else { "public" };
    let diagnostic =
        Diagnostic::error(codes::MR0129, message, Label::new(span, "not visible here"))
            .with_secondary(Label::new(declared.name_span(db), "declared here"))
            .with_note(note);
    match declared.widening(db, name, keyword) {
        Some(fix) => diagnostic.with_fix(fix),
        None => diagnostic,
    }
}

/// Where the name of the declaration `item` is, as a diagnostic points at
/// it.
pub fn item_name_span(db: &dyn Db, item: ItemId) -> Span {
    Span::new(
        item.file.id(db),
        item_source_map(db, item.file).item(item.item).name,
    )
}

/// Where the first top-level statement of `file` is, as a diagnostic about
/// the top-level statements points at them; the start of `file` when it has
/// none.
pub fn first_statement_span(db: &dyn Db, file: SourceFile) -> Span {
    let range = item_source_map(db, file)
        .first_statement()
        .unwrap_or_default();
    Span::new(file.id(db), range)
}

/// What kind of declaration a path resolved to, for messages.
pub(crate) fn kind_name(db: &dyn Db, resolved: &Resolved) -> &'static str {
    let kind = match resolved {
        Resolved::Namespace(_) | Resolved::External(_) => return "the namespace",
        Resolved::Functions(_) => ItemKind::Function,
        Resolved::Item(item) => item_data(db, *item).kind,
    };
    match kind {
        ItemKind::Struct => "the struct",
        ItemKind::Class => "the class",
        ItemKind::Union => "the union",
        ItemKind::Enum => "the enum",
        ItemKind::Interface => "the interface",
        ItemKind::Function => "the function",
        ItemKind::Macro => "the macro",
        ItemKind::Field => "the value",
    }
}

/// The full name of what a path resolved to, such as `UsersApi.Store.UserStore`.
pub(crate) fn full_name(db: &dyn Db, resolved: &Resolved) -> Option<String> {
    match resolved {
        Resolved::Namespace(namespace) => {
            Some(def_map(db, namespace.project).namespace_path(namespace.id))
        }
        Resolved::Item(item) => Some(item_full_name(db, *item)),
        Resolved::Functions(items) => items.first().map(|&item| item_full_name(db, item)),
        Resolved::External(_) => Some(STD.to_owned()),
    }
}

pub(crate) fn item_full_name(db: &dyn Db, item: ItemId) -> String {
    let tree = item_tree(db, item.file);
    let mut segments: Vec<String> = enclosing_types(tree, Some(item.item))
        .map(|idx| tree.item(idx).name.clone())
        .collect();
    segments.extend(file_namespace(db, item.project, item.file));
    segments.reverse();
    segments.join(".")
}

/// The full name of the namespace of `file`, `None` when it is not a file
/// of `project`.
fn file_namespace(db: &dyn Db, project: Project, file: SourceFile) -> Option<String> {
    let map = def_map(db, project);
    map.file_namespace(file).map(|id| map.namespace_path(id))
}

#[cfg(test)]
mod tests {
    use mora_diag::Diagnostic;
    use mora_span::{Dependency, Project, ProjectKind};
    use salsa::Setter;

    use crate::test_db::{
        TestDb, app, codes, diagnostics_of, file_named, function, messages, resolve, signature_of,
        source_text,
    };
    use crate::*;

    #[test]
    fn an_edit_checks_the_names_of_its_own_file_and_namespace_again_only() {
        let mut db = TestDb::isolated();
        let a = "public extension (s: string) {\n    public Twice(): string => s;\n}\n\
                 public F(n: int): int => n;\npublic F(s: string): int => 0;\n";
        let b = |member: &str, param: &str| {
            format!(
                "public extension (v: int) {{\n    public {member}(): int => v;\n}}\n\
                 public G(n: {param}): int => 0;\npublic G(s: string): int => 0;\n"
            )
        };
        let project = app(
            &db,
            &[("src/A.mr", a), ("src/Text/B.mr", &b("Twice", "int"))],
        );
        assert_eq!(codes(diagnostics(&db, project)), Vec::<String>::new());
        db.take_executed();
        // A new member name and a new parameter type in `B.mr`: the names of
        // `A.mr` and of its namespace are not checked again.
        file_named(&db, project, "src/Text/B.mr")
            .set_text(&mut db)
            .to(source_text(b("Half", "long")));
        assert_eq!(codes(diagnostics(&db, project)), Vec::<String>::new());
        let executed = db.take_executed();
        let ran = |query: &str| {
            executed
                .iter()
                .filter(|key| key.starts_with(&format!("{query}(")))
                .count()
        };
        assert_eq!(ran("extension_name_diagnostics"), 1, "{executed:?}");
        assert_eq!(ran("namespace_name_diagnostics"), 1, "{executed:?}");
    }

    /// The text a diagnostic's primary span covers.
    fn primary_text(db: &TestDb, project: Project, diagnostic: &Diagnostic) -> String {
        let file = project
            .files(db)
            .iter()
            .find(|file| file.id(db) == diagnostic.primary.span.file)
            .unwrap();
        file.text(db)[diagnostic.primary.span.range].to_owned()
    }

    #[test]
    fn the_fix_for_a_hidden_item_marks_it_internal() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/Program.mr", "using UsersApi.Store.UserStore;\n"),
                ("src/Store/UserStore.mr", "@Json\nclass UserStore {}\n"),
            ],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0129"]);
        let fix = &reported[0].fixes[0];
        assert_eq!(fix.message, "mark `UserStore` `internal`");
        assert_eq!(fix.applicability, mora_diag::Applicability::Review);
        let edit = &fix.edits[0];
        assert_eq!(edit.replacement, "internal ");
        assert_eq!(u32::from(edit.span.range.start()), 6);
    }

    #[test]
    fn a_misplaced_statement_is_reported_where_it_starts() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/Program.mr", "let x = 1;\n"),
                (
                    "src/Util.mr",
                    "class A {}\nSetup() {}\n\nSetup();\nlet y = 2;\n",
                ),
            ],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0125"]);
        assert_eq!(primary_text(&db, project, &reported[0]), "Setup();");
    }

    #[test]
    fn an_unresolved_parameter_type_gives_no_overload_key() {
        for text in [
            "F(a: Nope) {}\nF(b: Nada) {}\n",
            "F(a: int, b: Nope) {}\nF(c: int, d: Nada) {}\n",
            "F(a: (int, Nope)) {}\nF(b: (int, Nada)) {}\n",
            "F(a: int, b: (int, Nope)) {}\nF(c: int, d: (int, Nada)) {}\n",
        ] {
            assert_eq!(codes(&diagnostics_of(text)), ["MR0127", "MR0127"], "{text}");
        }

        for (text, expected) in [
            ("struct S { F(a: Nope) {} F(b: Nada) {} }\n", 0),
            ("struct F {}\nF(a: Nope) {}\n", 1),
        ] {
            let reported = codes(&diagnostics_of(text));
            let duplicates = reported.iter().filter(|code| *code == "MR0146").count();
            assert_eq!(duplicates, expected, "{text}: {reported:?}");
        }
    }

    #[test]
    fn two_overloads_with_the_same_parameter_types_declare_one_name_twice() {
        // Each case with the text the error points at: the name of the
        // second declaration, whose first is a secondary label.
        for (text, at, first) in [
            (
                "struct S {\n    public F(a: int): int => a;\n    public F(b: int): int => b;\n}\n",
                "F(b: int)",
                "F(a: int)",
            ),
            // The modes, the return types and `static` are not part of
            // the parameter types (§6.9, §13.7).
            (
                "struct S {\n    public F(a: int): int => a;\n    \
                 public static F(ref b: int): long => 1;\n}\n",
                "F(ref b",
                "F(a: int)",
            ),
            (
                "interface I {\n    F(a: int): int;\n    F(b: int): long;\n}\n",
                "F(b: int)",
                "F(a: int)",
            ),
            // Functions of one namespace, in one file.
            (
                "F(a: (A: int, B: int)): int => 1;\nF(b: (int, int)): int => 2;\n",
                "F(b: (int",
                "F(a: (A",
            ),
        ] {
            let db = TestDb::new();
            let project = app(&db, &[("src/Program.mr", text)]);
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0146"], "{text:?}");
            let source = &text[reported[0].primary.span.range.start().into()..];
            assert!(source.starts_with(at), "{text:?}: {source:?}");
            let secondary = &text[reported[0].secondary[0].span.range.start().into()..];
            assert!(secondary.starts_with(first), "{text:?}: {secondary:?}");
        }
        // Functions of one namespace in two files.
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/Program.mr", "F(a: int): int => a;\n"),
                ("src/Text.mr", "F(b: int): int => b;\n"),
            ],
        );
        assert_eq!(codes(diagnostics(&db, project)), ["MR0146"]);
        // Different parameter types are overloads.
        for text in [
            "struct S {\n    public F(a: int): int => a;\n    public F(s: string): int => 0;\n}\n",
            "F(a: int): int => a;\nF(a: long): int => 0;\nF(): int => 1;\n",
            "interface I {\n    F(a: int): int;\n    F(a: int, b: int): int;\n}\n",
        ] {
            assert_eq!(codes(&diagnostics_of(text)), [""; 0], "{text:?}");
        }
    }

    #[test]
    fn a_field_and_a_method_share_a_name_in_source_order() {
        for text in [
            "struct S { F: int; F() {} }\n",
            "struct S { F() {} F: int; }\n",
        ] {
            let reported = diagnostics_of(text);
            assert_eq!(codes(&reported), ["MR0146"], "{text}");
            let d = &reported[0];
            assert_eq!(d.secondary.len(), 1);
            assert_eq!(
                usize::from(d.primary.span.range.start()),
                text.rfind('F').unwrap()
            );
            assert_eq!(
                usize::from(d.secondary[0].span.range.start()),
                text.find('F').unwrap()
            );
        }
    }

    #[test]
    fn repeated_names_point_to_the_first_declaration() {
        for text in [
            "struct S { F: int; F: int; F: int; }\n",
            "F(a: int) {}\nF(b: int) {}\nF(c: int) {}\n",
        ] {
            assert_repeated_names(text, 'F');
        }
    }

    fn assert_repeated_names(text: &str, name: char) {
        let reported = diagnostics_of(text);
        assert_eq!(codes(&reported), ["MR0146", "MR0146"], "{text}");
        let mut positions = text.match_indices(name).map(|(offset, _)| offset);
        let first = positions.next().unwrap();
        for (d, offset) in reported.iter().zip(positions) {
            assert_eq!(usize::from(d.primary.span.range.start()), offset);
            assert_eq!(usize::from(d.secondary[0].span.range.start()), first);
        }
    }

    #[test]
    fn only_two_entry_candidates_are_exempt_from_the_method_check() {
        for (members, expected) in [
            ("F<T>(n: int) {} F(n: int) {}", vec![]),
            ("static Main() {} static Main() {}", vec!["MR0124"]),
            ("static Main() {} Main() {}", vec!["MR0146"]),
        ] {
            let text = format!("class Program {{ {members} }}\n");
            assert_eq!(codes(&diagnostics_of(&text)), expected, "{text}");
        }
    }

    #[test]
    fn a_file_function_meets_a_wide_function_in_either_order() {
        let db = TestDb::new();
        let local = "file F() {}\n";
        let wide = "public F() {}\n";
        for (a, b) in [(local, wide), (wide, local)] {
            let project = app(&db, &[("src/B.mr", b), ("src/A.mr", a)]);
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0146"], "{a}{b}");
            assert_eq!(
                reported[0].primary.span.file,
                file_named(&db, project, "src/B.mr").id(&db)
            );
            assert_eq!(
                reported[0].secondary[0].span.file,
                file_named(&db, project, "src/A.mr").id(&db)
            );
        }
    }

    #[test]
    fn the_declarations_of_a_namespace_share_one_set_of_names() {
        use ProjectKind::{App, Lib};

        let db = TestDb::new();
        let wide = "struct P {}";
        let local = "file struct P {}";
        for (kind, a, b, first, again) in [
            (
                App,
                "struct P { public X: int; } struct P { public Y: string; }",
                "",
                "P { public X",
                "P { public Y",
            ),
            (App, "P() {} struct P {}", "", "P()", "P {"),
            (App, "struct P {} P() {}", "", "P {", "P()"),
            (App, "const P: int = 1; struct P {}", "", "P:", "P {"),
            (App, "macro P(x: Expr) {} struct P {}", "", "P(", "P {"),
            (App, wide, wide, "P {", "P {"),
            (App, local, wide, "P {", "P {"),
            (App, wide, local, "P {", "P {"),
            (App, local, "P() {}", "P {", "P()"),
            (App, "struct Main {} Main() {}", "", "Main {", "Main()"),
            (Lib, "struct Main {} Main() {}", "", "Main {", "Main()"),
        ] {
            let project = db.project("app", kind, &[("src/B.mr", b), ("src/A.mr", a)], Vec::new());
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0146"], "{a} {b}");
            let d = &reported[0];
            let name = primary_text(&db, project, d);
            assert_eq!(d.message, format!("`{name}` is already declared in `App`"));
            assert_eq!(d.secondary.len(), 1);
            assert_eq!(
                d.secondary[0].message.as_deref(),
                Some("first declared here")
            );
            let later = if b.is_empty() { "src/A.mr" } else { "src/B.mr" };
            for (span, path, prefix) in [
                (d.primary.span, later, again),
                (d.secondary[0].span, "src/A.mr", first),
            ] {
                let file = file_named(&db, project, path);
                assert_eq!(span.file, file.id(&db));
                let text = file.text(&db).as_str();
                assert_eq!(usize::from(span.range.start()), text.find(prefix).unwrap());
                assert_eq!(&text[span.range], name);
            }
        }

        assert_repeated_names("struct P {} struct P {} struct P {}", 'P');

        let project = app(
            &db,
            &[("src/A.mr", "class Billing {}"), ("src/Billing/X.mr", "")],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0146"]);
        assert_eq!(primary_text(&db, project, &reported[0]), "Billing");
        let folder = &reported[0].secondary[0];
        assert_eq!(
            folder.message.as_deref(),
            Some("this file is in `src/Billing`")
        );
        assert_eq!(
            folder.span,
            mora_span::Span::file_start(file_named(&db, project, "src/Billing/X.mr").id(&db))
        );

        for files in [
            [("src/A.mr", local), ("src/B.mr", local)],
            [("src/A.mr", wide), ("src/Other/B.mr", wide)],
            [
                ("src/A.mr", "P(n: int) {}"),
                ("src/B.mr", "P(s: string) {}"),
            ],
        ] {
            assert_eq!(
                codes(diagnostics(&db, app(&db, &files))),
                [""; 0],
                "{files:?}"
            );
        }
    }

    #[test]
    fn duplicate_declarations_are_named_with_their_kind() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "using UsersApi.Store;\nusing UsersApi.Shop;\nTake(x: Item) {}\n",
                ),
                ("src/Store/A.mr", "internal struct Item {}\n"),
                ("src/Shop/B.mr", "internal class Item {}\n"),
            ],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0128"]);
        assert_eq!(reported[0].message, "`Item` is ambiguous");
        assert_eq!(
            reported[0].note.as_deref(),
            Some(
                "it could be the struct `UsersApi.Store.Item` or the class `UsersApi.Shop.Item`; \
             write more of the path to choose one"
            )
        );
        assert_eq!(reported[0].secondary.len(), 2);
    }

    #[test]
    fn an_unknown_member_names_what_it_was_looked_up_in() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "using UsersApi.Store.UserStore.Missing;\nusing UsersApi.Run.X;\n",
                ),
                (
                    "src/Store/UserStore.mr",
                    "internal class UserStore {\n    internal class Entry {}\n}\n",
                ),
                ("src/Run.mr", "Run() {}\n"),
            ],
        );
        let messages: Vec<_> = diagnostics(&db, project)
            .iter()
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(
            messages,
            [
                "cannot find `Missing` in `UsersApi.Store.UserStore`",
                "cannot find `X` in `UsersApi.Run`",
            ]
        );
        assert_eq!(
            resolve(&db, project, "src/Program.mr", "Store.UserStore.Entry"),
            Ok("UsersApi.Store.Entry".into())
        );
    }

    #[test]
    fn the_fix_replaces_a_narrower_modifier() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "using UsersApi.Store.Open.Inner;\nusing UsersApi.Store.Open.Local;\n",
                ),
                (
                    "src/Store/Types.mr",
                    "internal class Open {\n    class Inner {}\n    file class Local {}\n}\n",
                ),
            ],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0129", "MR0129"]);
        let edit = |index: usize| {
            let edit = &reported[index].fixes[0].edits[0];
            (edit.replacement.as_str(), edit.span.range.len().into())
        };
        assert_eq!(edit(0), ("internal ", 0u32));
        assert_eq!(edit(1), ("internal", 4u32));
        assert_eq!(
            reported[0].message,
            "`Inner` is visible only in `UsersApi.Store`, not in `UsersApi`"
        );
        assert_eq!(
            reported[1].message,
            "`Local` is visible only in `src/Store/Types.mr`"
        );
    }

    #[test]
    fn a_dependency_item_that_is_not_public_gets_a_public_fix() {
        let db = TestDb::new();
        let core = db.project(
            "core",
            ProjectKind::Lib,
            &[("src/Text/Lexer.mr", "internal class Lexer {}\n")],
            Vec::new(),
        );
        let project = db.project(
            "users-api",
            ProjectKind::App,
            &[("src/Program.mr", "using Core.Text.Lexer;\n")],
            vec![Dependency {
                name: "Core".into(),
                project: core,
            }],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0129"]);
        assert_eq!(
            reported[0].message,
            "`Lexer` is not public, so `UsersApi` cannot see it"
        );
        assert_eq!(reported[0].fixes[0].message, "mark `Lexer` `public`");
        assert_eq!(reported[0].fixes[0].edits[0].replacement, "public");
    }

    #[test]
    fn a_dependency_extension_member_that_is_not_public_gets_a_public_fix() {
        // The block is public already, so only the member is widened.
        let db = TestDb::new();
        let text = "public extension (v: int) {\n    internal Twice(): int => v * 2;\n}\n";
        let core = db.project(
            "core",
            ProjectKind::Lib,
            &[("src/Ext.mr", text)],
            Vec::new(),
        );
        let project = db.project(
            "users-api",
            ProjectKind::App,
            &[("src/Program.mr", "using Core;\nlet t = 1.Twice();\n")],
            vec![Dependency {
                name: "Core".into(),
                project: core,
            }],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0129"]);
        let fix = &reported[0].fixes[0];
        assert_eq!(fix.message, "mark `Twice` `public`");
        assert_eq!(fix.edits.len(), 1, "{fix:#?}");
        assert_eq!(fix.edits[0].replacement, "public");
        assert_eq!(&text[fix.edits[0].span.range], "internal");
    }

    #[test]
    fn a_dependency_field_that_is_not_public_gets_a_public_fix() {
        let db = TestDb::new();
        let core = db.project(
            "core",
            ProjectKind::Lib,
            &[(
                "src/Text/Token.mr",
                "public struct Token {\n    public Kind: int;\n    internal Width: int = 1;\n}\n",
            )],
            Vec::new(),
        );
        let project = db.project(
            "users-api",
            ProjectKind::App,
            &[(
                "src/Program.mr",
                "using Core.Text;\nlet t = new Token { Kind = 1, Width = 2 };\n",
            )],
            vec![Dependency {
                name: "Core".into(),
                project: core,
            }],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0129"]);
        assert_eq!(
            reported[0].message,
            "`Width` is not public, so `UsersApi` cannot see it"
        );
        assert_eq!(
            reported[0].secondary[0].message.as_deref(),
            Some("declared here")
        );
        assert_eq!(reported[0].fixes[0].message, "mark `Width` `public`");
        let edit = &reported[0].fixes[0].edits[0];
        assert_eq!(edit.replacement, "public");
        assert_eq!(u32::from(edit.span.range.len()), 8);
    }

    #[test]
    fn every_kind_is_named_in_an_ambiguity() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "using UsersApi.Left;\nusing UsersApi.Right;\nTake(u: U, i: I, c: C, f: F) {}\n",
                ),
                (
                    "src/Left/A.mr",
                    "internal union U { A }\ninternal interface I {}\ninternal const C: int = 1;\n\
                 internal class F {}\n",
                ),
                (
                    "src/Right/B.mr",
                    "internal enum U { A }\ninternal macro I(x: Expr) {\n}\ninternal class C {}\n\
                 internal F() {}\n",
                ),
            ],
        );
        let notes: Vec<_> = diagnostics(&db, project)
            .iter()
            .map(|d| d.note.clone().unwrap())
            .collect();
        let prefix = |note: &str| note.split(';').next().unwrap().to_owned();
        assert_eq!(
            notes.iter().map(|note| prefix(note)).collect::<Vec<_>>(),
            [
                "it could be the union `UsersApi.Left.U` or the enum `UsersApi.Right.U`",
                "it could be the interface `UsersApi.Left.I` or the macro `UsersApi.Right.I`",
                "it could be the value `UsersApi.Left.C` or the class `UsersApi.Right.C`",
                "it could be the class `UsersApi.Left.F` or the function `UsersApi.Right.F`",
            ]
        );
    }

    #[test]
    fn an_ambiguity_counts_each_overload() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "using UsersApi.Left;\nusing UsersApi.Right;\nTake(x: F) {}\n",
                ),
                ("src/Left/A.mr", "internal class F {}\n"),
                ("src/Right/B.mr", "internal F() {}\ninternal F(x: int) {}\n"),
            ],
        );
        let diagnostics = diagnostics(&db, project);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(
            diagnostics[0].primary.message.as_deref(),
            Some("`F` names 3 declarations")
        );
        assert_eq!(diagnostics[0].secondary.len(), 3);
    }

    #[test]
    fn different_declarations_ask_for_more_of_the_path() {
        let db = TestDb::new();
        let core = db.project(
            "core",
            ProjectKind::Lib,
            &[("src/Text/Parser.mr", "")],
            Vec::new(),
        );
        // A dependency bound to the project's own root name; the manifest
        // rejects this (MR0501), but resolution must still say something.
        let project = db.project(
            "users-api",
            ProjectKind::App,
            &[("src/Program.mr", "using UsersApi.Text;\n")],
            vec![Dependency {
                name: "UsersApi".into(),
                project: core,
            }],
        );
        let reported = diagnostics(&db, project);
        assert_eq!(codes(reported), ["MR0128"]);
        assert_eq!(
            reported[0].note.as_deref(),
            Some(
                "it could be the namespace `UsersApi` or the namespace `Core`; \
             write more of the path to choose one"
            )
        );
    }

    #[test]
    fn names_that_are_not_types_are_reported() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[(
                "src/Program.mr",
                "const Max: int = 1;\nmacro M(x: Expr) {\n}\nF() {}\nF(x: int) {}\n\
             G(a: Max, b: M, c: F) {}\n",
            )],
        );
        let g = function(signature_of(&db, project, "src/Program.mr", "G"));
        assert!(g.params[..3].iter().all(|p| p.ty == Ty::Error), "{g:?}");
        assert_eq!(
            messages(diagnostics(&db, project)),
            [
                "`Max` is not a type",
                "`M` is not a type",
                "`F` is not a type",
            ]
        );
    }

    #[test]
    fn ambiguous_and_hidden_types_in_signatures_are_reported() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "class A {}\nstruct A {}\nF(a: A, b: UsersApi.Store.Hidden, c: List<Missing>, d: Mising<Usr>) {}\n",
                ),
                ("src/Store/Hidden.mr", "file struct Hidden {}\n"),
            ],
        );
        assert_eq!(
            codes(diagnostics(&db, project)),
            ["MR0128", "MR0129", "MR0127", "MR0127", "MR0127", "MR0146"]
        );
    }

    #[test]
    fn nested_types_resolve_inside_their_type_only() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[(
                "src/Program.mr",
                "struct Outer {\n    private struct Inner {}\n    private Take(i: Inner): Outer.Inner {}\n    \
             Field: Inner;\n}\nF(i: Inner) {}\nG(i: Outer.Inner) {}\n",
            )],
        );
        let reported = diagnostics(&db, project);
        // `Field` is visible in the folder but `Inner` only inside `Outer`;
        // outside `Outer`, `Inner` is not found or not visible.
        assert_eq!(codes(reported), ["MR0123", "MR0127", "MR0129"]);
    }

    #[test]
    fn suggestions_come_from_what_the_path_names_so_far() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "struct Outer {\n    struct Inner {}\n    private struct Secret {}\n}\n\
                 F(a: Outer.Inne, b: UsersApi.Stor, c: Outer.Secre, d: Std.Lst.X, e: F.G) {}\n",
                ),
                ("src/Store/A.mr", ""),
            ],
        );
        let fixes: Vec<_> = diagnostics(&db, project)
            .iter()
            .map(|d| {
                for fix in &d.fixes {
                    assert_eq!(fix.applicability, mora_diag::Applicability::Review);
                }
                (
                    d.message.clone(),
                    d.fixes.first().map(|fix| fix.message.clone()),
                )
            })
            .collect();
        assert_eq!(
            fixes,
            [
                (
                    "cannot find `Inne` in `UsersApi.Outer`".to_owned(),
                    Some("did you mean `Inner`?".to_owned())
                ),
                (
                    "cannot find `Stor` in `UsersApi`".to_owned(),
                    Some("did you mean `Store`?".to_owned())
                ),
                // `Secret` is private to `Outer`, so it is not suggested.
                ("cannot find `Secre` in `UsersApi.Outer`".to_owned(), None),
                // The standard library neither declares nor promises `Lst`,
                // and no name it declares is close.
                ("cannot find `Lst` in `Std`".to_owned(), None),
                ("cannot find `G` in `UsersApi.F`".to_owned(), None),
            ]
        );
    }

    #[test]
    fn less_visible_types_name_the_member_and_offer_a_fix_when_it_helps() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[(
                "src/Store/A.mr",
                "struct Secret {}\ninternal struct Key {}\nstruct Box {\n    public struct Item {}\n}\n\
             public struct Vault {\n    public Current: Secret;\n    internal Kept: Secret;\n    \
             Last: Secret;\n}\npublic Open(key: Key) {}\ninternal Unbox(item: Box.Item) {}\n\
             file struct Token {}\nIssue(t: Token) {}\n\
             struct W {\n    private struct In {}\n    public P(i: In) {}\n}\n",
            )],
        );
        let reported: Vec<_> = diagnostics(&db, project)
            .iter()
            .map(|d| {
                for fix in &d.fixes {
                    assert_eq!(fix.applicability, mora_diag::Applicability::Review);
                }
                (
                    d.code.to_string(),
                    d.message.clone(),
                    d.fixes.first().map(|fix| fix.message.clone()),
                )
            })
            .collect();
        let expected = [
            (
                "`Current` is visible everywhere, but its signature mentions `Secret`, which is visible only in its folder",
                Some("mark `Secret` `public`"),
            ),
            (
                "`Kept` is visible in its project, but its signature mentions `Secret`, which is visible only in its folder",
                Some("mark `Secret` `internal`"),
            ),
            (
                "`Open` is visible everywhere, but its signature mentions `Key`, which is visible only in its project",
                Some("mark `Key` `public`"),
            ),
            (
                "`Unbox` is visible in its project, but its signature mentions `Item`, which is visible only in its folder",
                None,
            ),
            (
                "`Issue` is visible in its folder, but its signature mentions `Token`, which is visible only in its file",
                None,
            ),
            (
                "`P` is visible in its folder, but its signature mentions `In`, which is visible only inside its type",
                None,
            ),
        ];
        let expected: Vec<_> = expected
            .iter()
            .map(|(message, fix)| {
                (
                    "MR0123".to_owned(),
                    (*message).to_owned(),
                    fix.map(str::to_owned),
                )
            })
            .collect();
        assert_eq!(reported, expected);
    }

    #[test]
    fn type_keywords_are_suggested_only_for_a_first_segment_in_a_type() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[(
                "src/Program.mr",
                "using strng;\nF(a: strng, b: UsersApi.strng) {}\n",
            )],
        );
        let fixes: Vec<_> = diagnostics(&db, project)
            .iter()
            .map(|d| d.fixes.first().map(|fix| fix.message.clone()))
            .collect();
        assert_eq!(
            fixes,
            [None, Some("did you mean `string`?".to_owned()), None]
        );
    }

    #[test]
    fn names_in_the_arguments_of_a_non_type_are_checked() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                (
                    "src/Program.mr",
                    "const Max: int = 1;\nF() {}\n\
                     G(a: Max<Usr>, b: F<Usr>, c: Store<Usr>, d: Mising<Usr>) {}\n",
                ),
                ("src/Store/A.mr", ""),
            ],
        );
        assert_eq!(
            messages(diagnostics(&db, project)),
            [
                "`Max` is not a type",
                "cannot find `Usr`",
                "`F` is not a type",
                "cannot find `Usr`",
                "`Store` is not a type",
                "cannot find `Usr`",
                "cannot find `Mising`",
                "cannot find `Usr`",
            ]
        );
    }

    #[test]
    fn a_member_name_is_declared_once_unless_methods_overload_it() {
        let text = "struct User {\n    Name: string;\n    Address: string;\n    Name: int;\n    \
                    struct Address {}\n    Count() {}\n    Count: int;\n    Find(a: int) {}\n    \
                    Find(b: string) {}\n}\nclass Store {\n    Load() {}\n    class Load {}\n}\n";
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text)]);
        let at = |pattern: &str, offset: usize| text.find(pattern).unwrap() + offset;
        let reported: Vec<_> = diagnostics(&db, project)
            .iter()
            .map(|d| {
                (
                    d.message.clone(),
                    usize::from(d.primary.span.range.start()),
                    usize::from(d.secondary[0].span.range.start()),
                )
            })
            .collect();
        let expected = [
            (
                "`Name` is already declared in `User`",
                at("Name: int", 0),
                at("Name: string", 0),
            ),
            (
                "`Address` is already declared in `User`",
                at("struct Address", 7),
                at("Address: string", 0),
            ),
            (
                "`Count` is already declared in `User`",
                at("Count: int", 0),
                at("Count()", 0),
            ),
            (
                "`Load` is already declared in `Store`",
                at("class Load", 6),
                at("Load()", 0),
            ),
        ];
        let expected: Vec<_> = expected
            .iter()
            .map(|&(message, primary, first)| (message.to_owned(), primary, first))
            .collect();
        assert_eq!(reported, expected);
    }

    #[test]
    fn an_entry_point_returns_unit_int_or_a_result() {
        // Each case with the text the error points at: the return type of
        // a `Main`, or the `return` that gives the generated `Main` its type.
        for (text, at) in [
            ("return \"x\";\n", "return \"x\";"),
            ("return 3L;\n", "return 3L;"),
            ("return 3000000000;\n", "return 3000000000;"),
            ("let b: byte = 3;\nreturn b;\n", "return b;"),
            ("return (1, 2);\n", "return (1, 2);"),
            ("if (true) { return 3L; }\nreturn 4L;\n", "return 3L;"),
            ("Main(): string { return \"x\"; }\n", "string"),
            ("Main(): long { return 3; }\n", "long"),
            ("class App {\n    static Main(): bool => true;\n}\n", "bool"),
        ] {
            let db = TestDb::new();
            let project = app(&db, &[("src/Program.mr", text)]);
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0120"], "{text:?}");
            assert_eq!(primary_text(&db, project, &reported[0]), at, "{text:?}");
        }
        for text in [
            "let x = 1;\n",
            "return;\n",
            "return 3;\n",
            "let x: int = 2;\nreturn x;\n",
            "Main() {}\n",
            "Main(): int { return 3; }\n",
            "Main(): () {}\n",
            // A function other than an entry point returns what it likes.
            "F(): long => 3;\nreturn 0;\n",
            "let f = () => { return 3L; };\nreturn 0;\n",
        ] {
            assert_eq!(codes(&diagnostics_of(text)), [""; 0], "{text:?}");
        }
        // `Result` is not checked here yet, and is allowed.
        for text in [
            "Main(): Result<(), string> { return Ok(()); }\n",
            "Main(): Result<int, string> { return Ok(1); }\n",
        ] {
            let reported = codes(&diagnostics_of(text));
            assert!(
                !reported.contains(&"MR0120".to_owned()),
                "{text:?}: {reported:?}"
            );
        }
    }

    #[test]
    fn an_entry_point_rejects_types_not_lowered_yet() {
        // Each case with the text the error points at.
        for (text, at) in [
            ("Main(): int? { return 1; }\n", "int?"),
            (
                "Main(): Result<string, string> { return Ok(\"x\"); }\n",
                "Result<string, string>",
            ),
            // A `Result` takes two arguments.
            ("Main(): Result<int> { return Ok(1); }\n", "Result<int>"),
            ("Main(): List<int> { return []; }\n", "List<int>"),
            (
                "Main(): Dictionary<int, string> { return []; }\n",
                "Dictionary<int, string>",
            ),
            ("return () => 3;\n", "return () => 3;"),
            ("F(): int? => 1;\nreturn F();\n", "return F();"),
            (
                "F(): Result<string, string> => Ok(\"x\");\nreturn F();\n",
                "return F();",
            ),
            // A type of the standard library with two arguments, the first
            // `int`, is not a `Result` for that.
            (
                "F(): Dictionary<int, int> => [];\nreturn F();\n",
                "return F();",
            ),
        ] {
            let db = TestDb::new();
            let project = app(&db, &[("src/Program.mr", text)]);
            let reported: Vec<_> = diagnostics(&db, project)
                .iter()
                .filter(|d| d.code.to_string() == "MR0120")
                .collect();
            assert_eq!(
                reported.len(),
                1,
                "{text:?}: {:?}",
                codes(diagnostics(&db, project))
            );
            assert_eq!(primary_text(&db, project, reported[0]), at, "{text:?}");
        }
        for text in [
            "Main(): Result<(), string> { return Ok(()); }\n",
            "Main(): Result<int, string> { return Ok(1); }\n",
            "Main(): Std.Result<int, string> { return Ok(1); }\n",
            "F(): Result<int, string> => Ok(1);\nreturn F();\n",
            "F(): Result<(), string> => Ok(());\nreturn F();\n",
            // A type with an error is reported once, by its own code.
            "Main(): Nope { }\n",
            "return Nope();\n",
        ] {
            let reported = codes(&diagnostics_of(text));
            assert!(
                !reported.contains(&"MR0120".to_owned()),
                "{text:?}: {reported:?}"
            );
        }
    }

    #[test]
    fn a_question_mark_makes_the_generated_main_return_a_result() {
        for text in [
            "F(): Result<long, string> => Ok(1);\nlet x = F()?;\nreturn 3L;\n",
            // The `?` may come after the `return`.
            "F(): Result<long, string> => Ok(1);\nif (true) { return 3L; }\nlet x = F()?;\n",
        ] {
            let db = TestDb::new();
            let project = app(&db, &[("src/Program.mr", text)]);
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0120"], "{text:?}");
            let diagnostic = &reported[0];
            assert_eq!(
                diagnostic.message,
                "an entry point cannot return `Result<long, string>`"
            );
            assert_eq!(
                diagnostic.primary.message.as_deref(),
                Some(
                    "with the `?`, this gives the generated `Main` the return type \
                     `Result<long, string>`"
                )
            );
            assert_eq!(primary_text(&db, project, diagnostic), "return 3L;");
            let secondary = &diagnostic.secondary[0];
            let file = project.files(&db)[0];
            assert_eq!(&file.text(&db)[secondary.span.range], "F()?");
        }
        for text in [
            "F(): Result<long, string> => Ok(1);\nlet x = F()?;\nreturn 3;\n",
            "F(): Result<long, string> => Ok(1);\nlet x = F()?;\nreturn;\n",
            // A value that is a `Result` already is what the `Main` returns.
            "F(): Result<int, string> => Ok(1);\nlet x = F()?;\nreturn F();\n",
            // A `?` in a local function is that function's.
            "G(): Result<int, string> {\n    let y = G()?;\n    return Ok(1);\n}\nreturn 3;\n",
        ] {
            let reported = codes(&diagnostics_of(text));
            assert!(
                !reported.contains(&"MR0120".to_owned()),
                "{text:?}: {reported:?}"
            );
        }
    }

    #[test]
    fn a_question_mark_with_a_value_that_does_not_return_or_is_external() {
        // A value that does not return gives the generated `Main` no type.
        let text = "F(): Result<long, string> => Ok(1);\nlet x = F()?;\nreturn panic(\"no\");\n";
        assert!(
            !codes(&diagnostics_of(text)).contains(&"MR0120".to_owned()),
            "{:?}",
            codes(&diagnostics_of(text))
        );
        // A value of a type of the standard library is named by what it is:
        // the checker does not see whether it is a `Result`, whatever
        // arguments it has.
        for text in [
            "F(): Result<long, string> => Ok(1);\nlet x = F()?;\nreturn F();\n",
            "F(): Result<long, string> => Ok(1);\nlet d: Dictionary<long, string> = [];\n\
             let x = F()?;\nreturn d;\n",
        ] {
            let reported = diagnostics_of(text);
            assert_eq!(codes(&reported), ["MR0120"], "{text:?}");
            assert_eq!(
                reported[0].message, "an entry point cannot return a type of the standard library",
                "{text:?}"
            );
            assert_eq!(
                reported[0].primary.message.as_deref(),
                Some("this gives the generated `Main` its return type"),
                "{text:?}"
            );
        }
    }

    #[test]
    fn an_option_is_named_when_the_checker_knows_its_type() {
        for (text, message) in [
            (
                "F(): int? => 1;\nreturn F();\n",
                "an entry point cannot return `int?`",
            ),
            (
                "F(): List<int>? => [];\nreturn F();\n",
                "an entry point cannot return an option type",
            ),
        ] {
            let reported = diagnostics_of(text);
            let entry: Vec<_> = reported
                .iter()
                .filter(|d| d.code.to_string() == "MR0120")
                .map(|d| d.message.as_str())
                .collect();
            assert_eq!(entry, [message], "{text:?}");
        }
    }

    #[test]
    fn a_main_returns_the_result_of_the_standard_library_by_any_name() {
        for text in [
            "using R = Std.Result;\nMain(): R<int, string> { return Ok(1); }\n",
            // The alias by the name, not the first alias of `Std`.
            "using D = Std.Dictionary;\nusing R = Std.Result;\n\
             Main(): R<int, string> { return Ok(1); }\n",
            "Main(): Std.Result<int, string> { return Ok(1); }\n",
            "using Std;\nMain(): Result<(), string> { return Ok(()); }\n",
        ] {
            let reported = codes(&diagnostics_of(text));
            assert!(
                !reported.contains(&"MR0120".to_owned()),
                "{text:?}: {reported:?}"
            );
        }
        // Another type named `Result`, or an alias of another type, is not.
        for text in [
            "struct Result<T, E> { }\nMain(): Result<int, string> { return new Result<int, string>(); }\n",
            "using R = Std.Dictionary;\nMain(): R<int, string> { return []; }\n",
        ] {
            let reported = codes(&diagnostics_of(text));
            assert!(
                reported.contains(&"MR0120".to_owned()),
                "{text:?}: {reported:?}"
            );
        }
    }

    mod containment {
        use std::fmt::Write;

        use super::*;
        use crate::test_support::{CHAIN, TestDb, app, doubling, struct_chain, struct_ring};

        /// A struct's inline targets, paired with the fields that hold them
        /// in declaration and tuple element order.
        type Targets = Vec<(usize, String)>;

        /// The diagnostic message, the cycle in its note and the closing field.
        type CycleReport = (String, String, String);

        /// Two source files and the inline targets of each of at most seven structs.
        fn struct_graph(mut seed: u64) -> ([String; 2], Vec<Targets>) {
            // SplitMix64 keeps the same sequence for every seed, including zero.
            let mut below = |bound: usize| {
                seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut value = seed;
                value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                ((value ^ (value >> 31)) % bound as u64) as usize
            };
            let count = 1 + below(7);
            let split = below(count + 1);
            let mut files = [String::new(), String::new()];
            let mut graph = Vec::new();
            for s in 0..count {
                let text = &mut files[usize::from(s >= split)];
                // Writing to a String cannot fail.
                let _ = writeln!(text, "struct S{s} {{");
                let mut targets = Vec::new();
                for f in 0..below(4) {
                    let name = format!("F{s}_{f}");
                    let (j, k, l) = (below(count), below(count), below(count));
                    let (ty, held) = match below(10) {
                        0 => ("int".to_owned(), vec![]),
                        1 => (format!("S{j}"), vec![j]),
                        2 => (format!("(S{j}, int)"), vec![j]),
                        3 => (format!("(S{j}, S{k})"), vec![j, k]),
                        4 => (format!("S{j}?"), vec![j]),
                        5 => (format!("S{j}[]"), vec![]),
                        6 => (format!("(int, (S{j},)?)"), vec![j]),
                        7 => {
                            let _ = writeln!(text, "    public static {name}: S{j};");
                            continue;
                        }
                        8 => (format!("((S{j}, S{k})?, S{l})"), vec![j, k, l]),
                        _ => (format!("(Named: S{j}, Other: (S{k}?)?)"), vec![j, k]),
                    };
                    let _ = writeln!(text, "    public {name}: {ty};");
                    targets.extend(held.into_iter().map(|target| (target, name.clone())));
                }
                text.push_str("}\n");
                graph.push(targets);
            }
            (files, graph)
        }

        /// Searches the group's fields in order for a path back to its first struct.
        fn path_to_first<'a>(
            graph: &'a [Targets],
            group: &[usize],
            node: usize,
            seen: &mut [bool],
            path: &mut Vec<(usize, &'a str)>,
        ) -> bool {
            seen[node] = true;
            for (target, field) in &graph[node] {
                path.push((node, field));
                if *target == group[0]
                    || (group.contains(target)
                        && !seen[*target]
                        && path_to_first(graph, group, *target, seen, path))
                {
                    return true;
                }
                path.pop();
            }
            false
        }

        /// The reports required by D-187, grouping structs by mutual reachability.
        fn expected_cycles(graph: &[Targets]) -> Vec<CycleReport> {
            let n = graph.len();
            let mut reach = vec![vec![false; n]; n];
            for (start, reached) in reach.iter_mut().enumerate() {
                let mut stack = vec![start];
                while let Some(node) = stack.pop() {
                    for &(target, _) in &graph[node] {
                        if !reached[target] {
                            reached[target] = true;
                            stack.push(target);
                        }
                    }
                }
            }

            let mut reports = Vec::new();
            let mut done = vec![false; n];
            for first in 0..n {
                if done[first] || !reach[first][first] {
                    continue;
                }
                let group: Vec<_> = (0..n)
                    .filter(|&other| reach[first][other] && reach[other][first])
                    .collect();
                for &member in &group {
                    done[member] = true;
                }
                let mut path = Vec::new();
                assert!(path_to_first(
                    graph,
                    &group,
                    first,
                    &mut vec![false; n],
                    &mut path
                ));
                let mut note = String::from("the cycle is ");
                for (node, field) in &path {
                    let _ = write!(note, "`S{node}.{field}` -> ");
                }
                let _ = write!(note, "`S{first}`;");
                reports.push((
                    format!("the struct `S{first}` contains itself"),
                    note,
                    path.last().unwrap().1.to_owned(),
                ));
            }
            reports.sort();
            reports
        }

        #[test]
        fn random_struct_graphs_report_what_the_rule_says() {
            let db = TestDb::new();
            let mut cyclic = 0;
            let mut acyclic = 0;
            for seed in 0..300 {
                let (texts, graph) = struct_graph(seed);
                let files = [
                    ("src/A.mr", texts[0].as_str()),
                    ("src/B.mr", texts[1].as_str()),
                ];
                let project = app(&db, &files);
                let reported = diagnostics(&db, project);
                let mut actual: Vec<CycleReport> = reported
                    .iter()
                    .map(|d| {
                        let note = d.note.as_deref().unwrap_or_default();
                        let cycle = note.split_inclusive(';').next().unwrap_or_default();
                        (
                            d.message.clone(),
                            cycle.to_owned(),
                            primary_text(&db, project, d),
                        )
                    })
                    .collect();
                actual.sort();
                let expected = expected_cycles(&graph);
                if expected.is_empty() {
                    acyclic += 1;
                } else {
                    cyclic += 1;
                }
                let codes = codes(reported);
                assert!(
                    actual == expected && codes.iter().all(|code| code == "MR0150"),
                    "seed {seed}\n{files:#?}\nexpected {expected:?}\nactual {actual:?}\ncodes {codes:?}"
                );
            }
            assert!(
                cyclic > 0 && acyclic > 0,
                "{cyclic} cyclic and {acyclic} acyclic graphs"
            );
        }

        #[test]
        fn a_struct_that_holds_itself_reports_once_at_its_field() {
            let db = TestDb::new();
            let text = "struct A {\n    public X: int;\n    public Next: A;\n}\n\
                        Eq(a: A, b: A): bool => a == b;\n\
                        Copy(a: A): A { let b = a; return b; }\nConsole.WriteLine(1);\n";
            let project = app(&db, &[("src/Program.mr", text)]);
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0150"]);
            let d = &reported[0];
            assert_eq!(primary_text(&db, project, d), "Next");
            assert_eq!(d.message, "the struct `A` contains itself");
            assert_eq!(d.primary.message.as_deref(), Some("this field holds `A`"));
            assert!(
                d.note
                    .as_ref()
                    .unwrap()
                    .starts_with("the cycle is `A.Next` -> `A`;")
            );
            assert!(d.fixes.is_empty());
        }

        #[test]
        fn structs_that_hold_each_other_report_at_the_field_that_leads_back_to_the_first() {
            for with_holder in [false, true] {
                let db = TestDb::new();
                let mut files = vec![
                    ("src/B.mr", "public struct B {\n    public C: C;\n}\n"),
                    ("src/C.mr", "public struct C {\n    public B: B;\n}\n"),
                    ("src/Program.mr", "Console.WriteLine(1);\n"),
                ];
                if with_holder {
                    files.insert(0, ("src/A.mr", "public struct X {\n    public C: C;\n}\n"));
                }
                let project = app(&db, &files);
                let reported = diagnostics(&db, project);
                assert_eq!(codes(reported), ["MR0150"]);
                let d = &reported[0];
                assert_eq!(
                    d.primary.span.file,
                    file_named(&db, project, "src/C.mr").id(&db)
                );
                assert_eq!(primary_text(&db, project, d), "B");
                assert_eq!(d.message, "the struct `B` contains itself");
                assert!(
                    d.note
                        .as_ref()
                        .unwrap()
                        .starts_with("the cycle is `B.C` -> `C.B` -> `B`;")
                );
            }
        }

        #[test]
        fn a_group_of_structs_reports_once() {
            let db = TestDb::new();
            let text = "struct T {\n    public A: T;\n    public B: T;\n}\n";
            let project = app(&db, &[("src/Program.mr", text)]);
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0150"]);
            assert_eq!(primary_text(&db, project, &reported[0]), "A");

            let group = "struct P { public Q: Q; public R: R; }\n\
                         struct Q { public P: P; public R: R; }\n\
                         struct R { public P: P; public Q: Q; }\n";
            let reported = diagnostics_of(group);
            assert_eq!(codes(&reported), ["MR0150"]);
            assert_eq!(reported[0].message, "the struct `P` contains itself");
        }

        #[test]
        fn the_path_skips_a_cycle_that_does_not_reach_the_first_struct() {
            let text = "struct A { public B: B; }\n\
                        struct B { public C: C; public Last: A; }\n\
                        struct C { public Back: B; }\n";
            let reported = diagnostics_of(text);
            assert_eq!(codes(&reported), ["MR0150"]);
            assert!(
                reported[0]
                    .note
                    .as_ref()
                    .unwrap()
                    .starts_with("the cycle is `A.B` -> `B.Last` -> `A`;")
            );
        }

        #[test]
        fn separate_cycles_report_separately() {
            let db = TestDb::new();
            let text = "struct A { public X: int; public Pair: (A, int); }\n\
                        struct B { public C: C; }\nstruct C { public B: B; }\n\
                        G(b: B, c: B): bool => b == c;\nConsole.WriteLine(1);\n";
            let project = app(&db, &[("src/Program.mr", text)]);
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0150", "MR0150"]);
            assert_eq!(primary_text(&db, project, &reported[0]), "Pair");
            assert_eq!(primary_text(&db, project, &reported[1]), "B");
        }

        #[test]
        fn fields_through_tuples_and_options_hold_their_values() {
            let text = "struct N { public Pair: (Next: N, X: int); }\n\
                        struct D { public Deep: ((D,), int); }\n\
                        struct O { public One: O?; }\n\
                        struct Q { public Two: (Q?)?; }\n";
            let db = TestDb::new();
            let project = app(&db, &[("src/Program.mr", text)]);
            let file = file_named(&db, project, "src/Program.mr");
            assert!(parse(&db, file).errors().is_empty());
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0150"; 4]);
            let fields: Vec<_> = reported
                .iter()
                .map(|d| primary_text(&db, project, d))
                .collect();
            assert_eq!(fields, ["Pair", "Deep", "One", "Two"]);
        }

        #[test]
        fn qualified_and_nested_structs_use_their_own_declarations() {
            let text = "struct A { private mut Next: UsersApi.A; }\n\
                        Size(): int => sizeof(A);\n\
                        struct Outer { public struct Inner { public Next: Inner; } }\n\
                        struct G<T> { public struct Nested { public Next: Nested; } }\n";
            let reported = diagnostics_of(text);
            assert_eq!(codes(&reported), ["MR0150"; 3]);
            assert_eq!(
                messages(&reported),
                [
                    "the struct `A` contains itself",
                    "the struct `Inner` contains itself",
                    "the struct `Nested` contains itself",
                ]
            );
        }

        #[test]
        fn the_path_follows_tuple_order_and_stays_inside_the_group() {
            let text = "struct A { public Pair: (Leaf, B?, C); }\n\
                        struct Leaf { public Value: int; }\n\
                        struct B { public Child: C; }\n\
                        struct C { public Back: B; public Last: A; }\n";
            let reported = diagnostics_of(text);
            assert_eq!(codes(&reported), ["MR0150"]);
            let note = reported[0].note.as_ref().unwrap();
            assert!(
                note.starts_with("the cycle is `A.Pair` -> `B.Child` -> `C.Last` -> `A`;"),
                "{note}"
            );
        }

        #[test]
        fn fields_that_store_no_value_or_a_pointer_hold_nothing() {
            let values = "struct S {\n    public X: int;\n    public static Shared: S;\n\
                          \x20   public const Zero: S = new S { X = 0 };\n\
                          \x20   public Self: S => this;\n}\n";
            assert_eq!(diagnostics_of(values), []);
            let text = "class C { public Value: S; }\n\
                        public struct Box<T> { public V: T; }\n\
                        struct S {\n    public Link: C;\n    public Items: S[];\n\
                        \x20   public Make: (() => S);\n    public Boxed: Box<S>;\n\
                        \x20   public Unresolved: Missing;\n}\n\
                        struct H { public A: A; }\nstruct A { public Next: A; }\n";
            let reported = diagnostics_of(text);
            assert_eq!(codes(&reported), ["MR0127", "MR0150"]);
            assert_eq!(reported[1].message, "the struct `A` contains itself");
        }

        #[test]
        fn a_cycle_in_a_dependency_is_reported_by_the_dependency() {
            let db = TestDb::new();
            let shapes = db.project(
                "shapes",
                ProjectKind::Lib,
                &[(
                    "src/Shape.mr",
                    "public struct Shape {\n    public Inner: Shape;\n}\n",
                )],
                vec![],
            );
            let project = db.project(
                "app",
                ProjectKind::App,
                &[(
                    "src/Program.mr",
                    "struct Holder {\n    public S: Shapes.Shape;\n}\n",
                )],
                vec![
                    Dependency {
                        name: STD.to_owned(),
                        project: db.embedded_std(),
                    },
                    Dependency {
                        name: "Shapes".into(),
                        project: shapes,
                    },
                ],
            );
            assert_eq!(codes(diagnostics(&db, shapes)), ["MR0150"]);
            assert_eq!(diagnostics(&db, project), &[]);
        }

        #[test]
        fn a_long_chain_of_structs_reports_nothing() {
            let text = struct_chain(CHAIN) + "Console.WriteLine(1);\n";
            assert_eq!(diagnostics_of(&text), []);
        }

        #[test]
        fn a_long_ring_of_structs_reports_once() {
            let db = TestDb::new();
            let text = struct_ring(CHAIN);
            let project = app(&db, &[("src/Program.mr", &text)]);
            let reported = diagnostics(&db, project);
            assert_eq!(codes(reported), ["MR0150"]);
            let d = &reported[0];
            assert_eq!(primary_text(&db, project, d), "X");
            let at = usize::from(d.primary.span.range.start());
            assert!(text[..at].ends_with(&format!("struct S{CHAIN} {{\n    public ")));
            assert_eq!(d.note.as_ref().unwrap().matches(" -> ").count(), CHAIN + 1);
        }

        #[test]
        fn structs_that_share_their_fields_report_nothing() {
            assert_eq!(diagnostics_of(&doubling(60)), []);
        }

        fn after_edit(text: &str, expected: &[&str]) -> usize {
            let mut db = TestDb::isolated();
            let project = app(
                &db,
                &[(
                    "src/Program.mr",
                    "F(): int => 1;\nstruct A { public X: int; }\n",
                )],
            );
            assert_eq!(diagnostics(&db, project), &[]);
            db.take_executed();
            file_named(&db, project, "src/Program.mr")
                .set_text(&mut db)
                .to(source_text(text));
            assert_eq!(codes(diagnostics(&db, project)), expected);
            db.take_executed()
                .iter()
                .filter(|key| key.starts_with("containment_diagnostics("))
                .count()
        }

        #[test]
        fn editing_a_body_does_not_check_the_structs_again() {
            assert_eq!(
                after_edit("F(): int => 100;\nstruct A { public X: int; }\n", &[]),
                0
            );
        }

        #[test]
        fn editing_a_field_type_finds_the_new_cycle() {
            assert_eq!(
                after_edit("F(): int => 1;\nstruct A { public X: A; }\n", &["MR0150"]),
                1
            );
        }
    }
}
