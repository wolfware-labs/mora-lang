//! Tests of inference, each from source text through the front end.

use std::fmt::Write;

use mora_span::{Project, SourceFile};
use salsa::Setter;

use crate::test_db::{
    TestDb, app, codes, diagnostics_of, file_named, messages, result_of, source_text,
};
use crate::*;

// The tests of each theme name these as `super::ty_name` and the like.
use super::{converts, is_known, ty_name};

mod assignments;
mod calls;
mod conversions;
mod incremental;
mod interpolation;
mod literals;
mod members;
mod never;
mod operators;
mod recovery;
mod returns;
mod structs;
mod this;

/// The codes `src/Program.mr` alone in an app reports.
fn reported(text: &str) -> Vec<String> {
    codes(&diagnostics_of(text))
}

/// The type of each local of the top-level statements of `text`, `?`
/// for one that is unknown.
fn local_types(text: &str) -> Vec<String> {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    types_of_locals(&db, project, file, BodyOwner::TopLevel)
}

/// `ty` as [`super::ty_name`] shows it, but with the error type as
/// `{error}`, a marker no type spells, so that a test tells it apart
/// from a type not supported yet (`_`).
fn shown(db: &dyn mora_span::Db, ty: &Ty) -> String {
    match ty {
        Ty::Error => "{error}".to_owned(),
        Ty::Tuple(elems) => super::tuple_name(elems, |ty| shown(db, ty)),
        _ => super::ty_name(db, ty),
    }
}

/// Each local of the body of `owner` in `file`, as `name: type`, `?`
/// for a type that is unknown and `{error}` for the error type.
fn types_of_locals(
    db: &TestDb,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Vec<String> {
    let body = body(db, file, owner);
    let inference = infer(db, project, file, owner);
    body.locals
        .iter()
        .map(|(local, data)| {
            let ty = inference
                .local(local)
                .map_or_else(|| "?".to_owned(), |ty| shown(db, ty));
            format!("{}: {ty}", data.name)
        })
        .collect()
}

/// The conversions inference records in the top-level statements of
/// `text`, in expression order, as `<expression>: <kind> <type>`; a
/// local shows as its name, an assignment as `=`, any other expression
/// as `_`.
fn conversions(text: &str) -> Vec<String> {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    body.exprs
        .iter()
        .filter_map(|(id, expr)| {
            let conversion = inference.conversion(id)?;
            let label = match expr {
                Expr::Local(local) => body.locals[*local].name.clone(),
                Expr::Assign { .. } => "=".to_owned(),
                _ => "_".to_owned(),
            };
            let kind = match conversion.kind {
                ConversionKind::Implicit => "Implicit",
                ConversionKind::Numeric => "Numeric",
            };
            Some(format!(
                "{label}: {kind} {}",
                super::ty_name(&db, &conversion.to)
            ))
        })
        .collect()
}

/// The one diagnostic `text` reports.
fn only_diagnostic(text: &str) -> mora_diag::Diagnostic {
    let mut reported = diagnostics_of(text);
    assert_eq!(reported.len(), 1, "{text}: {reported:#?}");
    reported.remove(0)
}

/// The note of the one diagnostic `text` reports.
fn note(text: &str) -> String {
    only_diagnostic(text).note.unwrap_or_default()
}

/// Each expression of the top-level statements of `text`, as written,
/// with its type, `?` for one that is unknown and `{error}` for the
/// error type.
fn expr_types(text: &str) -> Vec<String> {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let map = body_source_map(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    body.exprs
        .iter()
        .map(|(expr, _)| {
            let ty = inference
                .expr(expr)
                .map_or_else(|| "?".to_owned(), |ty| shown(&db, ty));
            format!("{}: {ty}", &text[map.expr(expr)])
        })
        .collect()
}

/// `text` with every fix its diagnostics offer applied.
fn apply_fixes(text: &str) -> crate::test_support::Fixed {
    crate::test_support::apply_fixes(text, diagnostics_of)
}
