//! Declaration-only traversal in the order used by capture analysis.

use crate::{Body, Expr, ExprId, LocalFunction, MatchArm, Pat, PatId, Stmt, StmtId};

/// A local declaration and the innermost enclosing declaration in the walk.
pub struct LocalDeclaration<'a> {
    pub function: &'a LocalFunction,
    pub parent: Option<usize>,
}

/// Finds the declarations that become additional MIR bodies without asking
/// for the types or captures of the containing function.
pub fn local_declarations(body: &Body) -> Vec<LocalDeclaration<'_>> {
    let mut walk = Declarations {
        body,
        parent: None,
        entries: Vec::new(),
    };
    if let Some(root) = body.root {
        walk.expr(root);
    }
    walk.entries
}

struct Declarations<'a> {
    body: &'a Body,
    parent: Option<usize>,
    entries: Vec<LocalDeclaration<'a>>,
}

impl Declarations<'_> {
    fn optional_expr(&mut self, expr: Option<ExprId>) {
        if let Some(expr) = expr {
            self.expr(expr);
        }
    }

    fn stmts(&mut self, stmts: &[StmtId]) {
        for &stmt in stmts {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: StmtId) {
        match &self.body.stmts[stmt] {
            Stmt::Missing | Stmt::Break | Stmt::Continue => {}
            Stmt::Expr(expr) => self.expr(*expr),
            Stmt::Return(expr) | Stmt::Local { init: expr, .. } => self.optional_expr(*expr),
            Stmt::Deconstruct { pat, init } => {
                self.expr(*init);
                self.pat(*pat);
            }
            Stmt::Function(function) => {
                let parent = self.parent.replace(self.entries.len());
                self.entries.push(LocalDeclaration { function, parent });
                for &(_, default) in &function.defaults {
                    self.expr(default);
                }
                self.optional_expr(function.body);
                self.parent = parent;
            }
            Stmt::Block(stmts) => self.stmts(stmts),
            Stmt::If {
                condition,
                then,
                r#else,
            } => {
                self.expr(*condition);
                self.stmt(*then);
                if let Some(other) = r#else {
                    self.stmt(*other);
                }
            }
            Stmt::While { condition, body } | Stmt::DoWhile { condition, body } => {
                self.expr(*condition);
                self.stmt(*body);
            }
            Stmt::For {
                init,
                condition,
                update,
                body,
            } => {
                self.stmts(init);
                self.optional_expr(*condition);
                for &expr in update {
                    self.expr(expr);
                }
                self.stmt(*body);
            }
            Stmt::Foreach {
                pat,
                iterable,
                body,
                ..
            } => {
                self.expr(*iterable);
                self.pat(*pat);
                self.stmt(*body);
            }
            Stmt::Match { scrutinee, arms } => self.match_arms(*scrutinee, arms),
            Stmt::Unsafe(stmt) => self.stmt(*stmt),
        }
    }

    fn expr(&mut self, expr: ExprId) {
        let node = &self.body.exprs[expr];
        match node {
            Expr::Block(stmts) => self.stmts(stmts),
            Expr::Match { scrutinee, arms } => self.match_arms(*scrutinee, arms),
            Expr::Is { expr, pat } => {
                self.expr(*expr);
                self.pat(*pat);
            }
            _ => node.for_each_child(|child| self.expr(child)),
        }
    }

    fn match_arms(&mut self, scrutinee: ExprId, arms: &[MatchArm]) {
        self.expr(scrutinee);
        for arm in arms {
            self.pat(arm.pat);
            self.optional_expr(arm.guard);
            self.expr(arm.body);
        }
    }

    fn pat(&mut self, pat: PatId) {
        match &self.body.pats[pat] {
            Pat::Missing | Pat::Discard | Pat::Bind(_) | Pat::Slice(None) => {}
            Pat::Constant(expr) | Pat::Relational { value: expr, .. } => self.expr(*expr),
            Pat::Not(inner) | Pat::Slice(Some(inner)) => self.pat(*inner),
            Pat::And(a, b) | Pat::Or(a, b) => {
                self.pat(*a);
                self.pat(*b);
            }
            Pat::Case { path, fields } => {
                self.expr(*path);
                for &(_, field) in fields {
                    self.pat(field);
                }
            }
            Pat::Positional(fields) => {
                for &(_, field) in fields {
                    self.pat(field);
                }
            }
            Pat::Member {
                fields, binding, ..
            } => {
                for &(_, field) in fields {
                    self.pat(field);
                }
                if let Some(binding) = binding {
                    self.pat(*binding);
                }
            }
            Pat::Type { binding, .. } => {
                if let Some(binding) = binding {
                    self.pat(*binding);
                }
            }
            Pat::List(pats) => {
                for &pat in pats {
                    self.pat(pat);
                }
            }
        }
    }
}
