//! The loops that never end by their condition (D-138). A call that never
//! returns is one of a function declared `@NoReturn` (§11.4), which its
//! signature says.

use crate::{Body, Expr, ExprId, Literal};

/// Whether `expr` is the literal `value`: a loop whose condition is `true`
/// ends only by `break`, and one whose condition is `false` after its body
/// does not go back (D-138). Only the literal counts, not a constant.
pub fn is_literal_bool(body: &Body, expr: ExprId, value: bool) -> bool {
    matches!(body.exprs[expr], Expr::Literal(Literal::Bool(literal)) if literal == value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_literal_is_a_literal_bool() {
        use crate::test_db::{TestDb, app, file_named};
        use crate::{BodyOwner, Stmt, body};

        let db = TestDb::new();
        let text = "let a = true;\nlet b = false;\nlet c = !false;\nlet d = 1 < 2;\nif (a) {}\n";
        let project = app(&db, &[("src/Program.mr", text)]);
        let file = file_named(&db, project, "src/Program.mr");
        let body = body(&db, file, BodyOwner::TopLevel);
        let found: Vec<(bool, bool)> = body
            .stmts
            .iter()
            .filter_map(|(_, stmt)| match stmt {
                Stmt::Local { init, .. } => *init,
                _ => None,
            })
            .map(|init| {
                (
                    is_literal_bool(body, init, true),
                    is_literal_bool(body, init, false),
                )
            })
            .collect();
        assert_eq!(
            found,
            [(true, false), (false, true), (false, false), (false, false)]
        );
    }
}
