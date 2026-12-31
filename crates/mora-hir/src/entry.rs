//! Entry points of applications (§4.6).

use mora_diag::{Diagnostic, Label, codes};
use mora_span::{Db, Project, ProjectKind, SourceFile, Span};

use crate::arena::arena_index;
use crate::defs::{DefMap, ItemId, def_map};
use crate::inference::is_entry_return;
use crate::items::signature_sources;
use crate::report::{first_statement_span, item_name_span};
use crate::signature::signature;
use crate::ty::Signature;

/// What a project starts from (§4.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryPoint {
    /// A library, or an app with neither top-level statements nor `Main`.
    None,
    /// The top-level statements of the entry file.
    Statements(SourceFile),
    /// The one `Main` function.
    Main(ItemId),
    /// The only `Main` has an invalid entry point signature.
    Invalid(ItemId),
    /// More than one candidate: `MR0124`.
    Conflict,
}

/// The entry point, or why there is not exactly one.
#[salsa::tracked(returns(copy))]
pub fn entry_point(db: &dyn Db, project: Project) -> EntryPoint {
    if project.kind(db) == ProjectKind::Lib {
        return EntryPoint::None;
    }
    let map = def_map(db, project);
    match (entry_statements(map), map.mains()) {
        (None, []) => EntryPoint::None,
        (Some(file), []) => EntryPoint::Statements(file),
        (None, [main]) => EntryPoint::Main(*main),
        _ => EntryPoint::Conflict,
    }
}

fn entry_statements(map: &DefMap) -> Option<SourceFile> {
    map.entry_file()
        .filter(|file| map.statement_files().contains(file))
}

/// `MR0124` and `MR0125` (§4.6), and `MR0120` for each `Main`.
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
    if project.kind(db) == ProjectKind::Lib {
        return;
    }
    for &main in map.mains() {
        main_diagnostics(db, main, out);
    }
    let statements = entry_statements(map);
    let mains = map.mains();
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

/// `MR0120` when the `Main` function `main` returns a type an entry point
/// cannot return, at its return type. A `Main` with no return type written
/// returns `()`.
fn main_diagnostics(db: &dyn Db, main: ItemId, out: &mut Vec<Diagnostic>) {
    let Signature::Function(function) = signature(db, main) else {
        return;
    };
    if is_entry_return(&function.ret) {
        return;
    }
    let Some(range) = signature_sources(db, main.file)[arena_index(main.item)].ret else {
        return;
    };
    let written = &main.file.text(db)[range];
    out.push(entry_return_error(
        &format!("`{written}`"),
        Span::new(main.file.id(db), range),
        "the return type of `Main`",
    ));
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
