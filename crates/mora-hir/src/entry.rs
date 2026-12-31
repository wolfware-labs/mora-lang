//! Entry points of applications (§4.6).

use mora_diag::{Diagnostic, Label, codes};
use mora_span::{Db, Project, ProjectKind, SourceFile, Span};

use crate::arena::arena_index;
use crate::defs::{DefMap, ItemId, def_map};
use crate::inference::is_entry_return;
use crate::items::{ItemIdx, item_tree, signature_sources};
use crate::report::{first_statement_span, item_name_span};
use crate::resolve::enclosing_types;
use crate::signature::{is_generic_type, signature};
use crate::ty::{Construct, FnSignature, ParamMode, Ty, Unsupported};

/// What a project starts from (§4.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryPoint {
    /// A library, or an app with neither top-level statements nor `Main`.
    None,
    /// The top-level statements of the entry file.
    Statements(SourceFile),
    /// The one `Main` whose signature §4.6 accepts. Only this variant
    /// lets the program start by calling a declared `Main`.
    Main(ItemId),
    /// The only `Main` fails the signature check in §4.6 (`MR0119`,
    /// `MR0120` or an error in a type).
    Invalid(ItemId),
    /// More than one candidate: `MR0124`.
    Conflict,
}

/// The entry point, or why there is not exactly one.
///
/// Code generation and argument passing (#49) rely on [`EntryPoint::Main`]
/// identifying only a function whose signature has passed the checks in §4.6.
#[salsa::tracked(returns(copy))]
pub fn entry_point(db: &dyn Db, project: Project) -> EntryPoint {
    let Candidates { statements, mains } = candidates(db, project);
    match (statements, mains) {
        (None, []) => EntryPoint::None,
        (Some(file), []) => EntryPoint::Statements(file),
        (None, [main]) => {
            if signature(db, *main).as_function().is_some_and(|function| {
                !function.ret.has_error()
                    && is_entry_return(&function.ret)
                    && main_problems(db, *main, function).next().is_none()
            }) {
                EntryPoint::Main(*main)
            } else {
                EntryPoint::Invalid(*main)
            }
        }
        _ => EntryPoint::Conflict,
    }
}

/// The declarations and statements that count toward `MR0124` (§4.6).
pub(crate) struct Candidates<'db> {
    /// The entry file if it contains top-level statements.
    statements: Option<SourceFile>,
    /// Every eligible `Main`, even one with an invalid signature.
    pub(crate) mains: &'db [ItemId],
}

/// An app's entry point candidates. A library has none (§4.6).
pub(crate) fn candidates(db: &dyn Db, project: Project) -> Candidates<'_> {
    match project.kind(db) {
        ProjectKind::Lib => Candidates {
            statements: None,
            mains: &[],
        },
        ProjectKind::App => {
            let map = def_map(db, project);
            Candidates {
                statements: map
                    .entry_file()
                    .filter(|file| map.statement_files().contains(file)),
                mains: map.mains(),
            }
        }
    }
}

/// Why a candidate cannot take the arguments the runtime supplies (§4.6).
enum MainProblem {
    /// The function declares type parameters.
    TypeParameters,
    /// The nearest enclosing type that declares type parameters.
    GenericType(ItemIdx),
    /// The first refused parameter whose type was resolved.
    Parameter(usize),
    /// The parameter's type error already has a diagnostic.
    Reported,
}

/// Why the parameters or type parameters disqualify `main` under §4.6.
fn main_problems(
    db: &dyn Db,
    main: ItemId,
    function: &FnSignature,
) -> impl Iterator<Item = MainProblem> {
    let tree = item_tree(db, main.file);
    let enclosing = enclosing_types(tree, tree.item(main.item).parent)
        .find(|&item| is_generic_type(db, ItemId { item, ..main }));
    let mut parameter = None;
    for (index, param) in function.params.iter().enumerate() {
        if param.ty.has_error() {
            parameter = Some(MainProblem::Reported);
            continue;
        }
        if index == 0
            && param.mode == ParamMode::In
            && !param.is_params
            && !param.has_default
            && matches!(&param.ty, Ty::Unsupported(Unsupported {
                construct: Construct::Array, parts, ..
            }) if parts.as_slice() == [Ty::String])
        {
            continue;
        }
        parameter = Some(MainProblem::Parameter(index));
        break;
    }
    [
        function.is_generic.then_some(MainProblem::TypeParameters),
        enclosing.map(MainProblem::GenericType),
        parameter,
    ]
    .into_iter()
    .flatten()
}

/// `MR0124` and `MR0125` (§4.6), and `MR0119` and `MR0120` for each `Main`.
pub(crate) fn entry_diagnostics(
    db: &dyn Db,
    project: Project,
    map: &DefMap,
    out: &mut Vec<Diagnostic>,
) {
    let entry = project.entry(db);
    for &file in map.statement_files() {
        let message = match project.kind(db) {
            ProjectKind::Lib => "a library cannot have top-level statements".to_owned(),
            ProjectKind::App if Some(file) == map.entry_file() => continue,
            ProjectKind::App => {
                format!("top-level statements are allowed only in the entry file `{entry}`")
            }
        };
        out.push(Diagnostic::error(
            codes::MR0125,
            message,
            Label::new(first_statement_span(db, file), "a top-level statement"),
        ));
    }
    let Candidates { statements, mains } = candidates(db, project);
    for &main in mains {
        if let Some(function) = signature(db, main).as_function() {
            main_diagnostics(db, main, function, out);
        }
    }
    let (rest, first) = match statements {
        Some(file) => (
            mains,
            Label::new(
                first_statement_span(db, file),
                "the top-level statements start here",
            ),
        ),
        None => match mains.split_first() {
            Some((&first, rest)) => (
                rest,
                Label::new(item_name_span(db, first), "the first `Main` is here"),
            ),
            None => return,
        },
    };
    for &main in rest {
        let message = if statements.is_some() {
            "`Main` and top-level statements are both entry points"
        } else {
            "more than one `Main` function"
        };
        out.push(
            Diagnostic::error(
                codes::MR0124,
                message,
                Label::new(item_name_span(db, main), "a second entry point"),
            )
            .with_secondary(first.clone())
            .with_note("an app has exactly one entry point: top-level statements in the entry file, or one `Main`"),
        );
    }
}

/// `MR0119` marks the name when `Main` takes invalid parameters or when
/// `Main` or an enclosing type declares type parameters. `MR0120` marks
/// an invalid return type (§4.6).
fn main_diagnostics(db: &dyn Db, main: ItemId, function: &FnSignature, out: &mut Vec<Diagnostic>) {
    let sources = signature_sources(db, main.file);
    let source = &sources[arena_index(main.item)];
    let problems: Vec<_> = main_problems(db, main, function)
        .filter_map(|problem| match problem {
            MainProblem::TypeParameters => {
                Some((source.type_params, "`Main` declares type parameters"))
            }
            MainProblem::GenericType(item) => Some((
                sources[arena_index(item)].type_params,
                "this enclosing type declares type parameters",
            )),
            MainProblem::Parameter(index) => Some((
                source.params.get(index).copied(),
                "an entry point cannot take this parameter",
            )),
            MainProblem::Reported => None,
        })
        .collect();
    if !problems.is_empty() {
        let diagnostic = Diagnostic::error(
            codes::MR0119,
            "`Main` has an invalid entry point signature",
            Label::new(
                item_name_span(db, main),
                "this function cannot be the entry point",
            ),
        )
        .with_note(
            "use `Main()` or `Main(args: string[])` with any parameter name and no type \
             parameters on `Main` or its enclosing types",
        );
        let labels = problems.into_iter().filter_map(|(range, message)| {
            range.map(|range| Label::new(Span::new(main.file.id(db), range), message))
        });
        out.push(labels.fold(diagnostic, Diagnostic::with_secondary));
    }
    if let Some(range) = source.ret
        && !is_entry_return(&function.ret)
    {
        let written = &main.file.text(db)[range];
        out.push(entry_return_error(
            &format!("`{written}`"),
            Span::new(main.file.id(db), range),
            "the return type of `Main`",
        ));
    }
}

/// `MR0120` at `span`, `label`ed: an entry point returns `what`, a type
/// in backticks or a kind of type, which it cannot (§4.6). Both a `Main`
/// and the top-level statements report it.
pub(crate) fn entry_return_error(what: &str, span: Span, label: &str) -> Diagnostic {
    Diagnostic::error(
        codes::MR0120,
        format!("an entry point cannot return {what}"),
        Label::new(span, label),
    )
    .with_note("an entry point returns `()`, `int`, `Result<(), E>` or `Result<int, E>`")
}

#[cfg(test)]
mod tests;
