//! What local functions and lambdas take from the bodies around them (§7.10, §17.6).
//!
//! A local function is not a value and cannot outlive the body it is
//! declared in, so what it uses of the bodies around it can be passed to
//! it: each local it reads, and `this` in a method, with an `in` borrow,
//! each it assigns, a place of a tuple of places on the left of `=` too,
//! with a `ref` borrow. A local function also takes what the local functions
//! it calls take, unless it declares it itself. A local is inside a local
//! function when the function's code declares it:
//! its parameters, its locals and those of the code nested in it.
//! A default gives its local function nothing to capture, but closures
//! inside it still capture locals (§17.6). Lambda defaults count too.
//! The operand of `nameof` takes nothing.

use std::collections::{BTreeMap, BTreeSet};

use mora_span::{Db, Project, SourceFile, TextRange};
use rustc_hash::FxHashSet;

use crate::bodies::{
    ArgMode, Body, BodyOwner, BodyResolution, CaptureTarget, Expr, ExprId, LocalId, LocalKind, Pat,
    PatId, Root, Stmt, StmtId, UnaryOp, body, body_resolution, body_source_map,
};
use crate::inference::{Callee, Inference, infer};
use crate::items::{ValueMember, parse};
use crate::signature::signature;
use crate::ty::ParamMode;

/// A local function of a body and what it takes from the bodies around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFunctionCaptures {
    /// The statement that declares it.
    pub stmt: StmtId,
    /// The local its name declares.
    pub local: LocalId,
    /// The innermost local function it is declared in, by its position in
    /// the list [`local_functions`] gives.
    pub outer: Option<usize>,
    /// What it takes, each with the mode it takes it by, `in` or `ref`:
    /// `this` first, then the locals in the order of their declarations.
    pub captures: Vec<(Captured, ParamMode)>,
}

/// What a local function takes from the bodies around it, ordered as a
/// local function takes them: `this` first, then the locals in the order of
/// their declarations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Captured {
    /// The receiver of the method it is in.
    This,
    /// A local of a body around it.
    Local(LocalId),
}

/// The local functions of the body of `owner`, in the order of the text,
/// with what each takes from the bodies around it. `this` is taken `ref`
/// only where the function writes through it, in a `mut` method too: a
/// read with a `ref` borrow would conflict with an `in` borrow of a field
/// of `this` passed beside it (§10.4).
#[salsa::tracked(returns(ref))]
pub fn local_functions(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Vec<LocalFunctionCaptures> {
    captures(db, project, file, owner).functions.clone()
}

/// What the compiler knows about captures for `MR0182` fixes (§17.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapturedLocals {
    /// The captured locals, once each in declaration order.
    Known(Vec<LocalId>),
    /// Missing code, an unexpanded macro or a parse error anywhere in the
    /// body may hide a capture, so every reassignment fix requires review.
    Unknown,
}

/// The outer locals captured by local functions and lambdas (§17.6).
/// Uses in a body, a capture list or a lambda default count, except
/// inside `nameof`. In a local function's defaults only captures by
/// closures written there count. A missing expression, statement or
/// pattern, a macro call or a parse error anywhere in the owner's code
/// gives [`CapturedLocals::Unknown`].
#[salsa::tracked(returns(ref))]
pub fn captured_locals(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> CapturedLocals {
    captures(db, project, file, owner).locals.clone()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Captures {
    functions: Vec<LocalFunctionCaptures>,
    locals: CapturedLocals,
}

/// One walk supplies both [`local_functions`] and [`captured_locals`].
#[salsa::tracked(returns(ref))]
fn captures(db: &dyn Db, project: Project, file: SourceFile, owner: BodyOwner) -> Captures {
    let hir = body(db, file, owner);
    let mut walk = Walk {
        db,
        hir,
        resolution: body_resolution(db, project, file, owner),
        inference: infer(db, project, file, owner),
        open: Vec::new(),
        functions: Vec::new(),
        lambdas: Vec::new(),
        locals: BTreeSet::new(),
    };
    for root in hir.roots() {
        match root {
            Root::Default(_, expr) | Root::ThisCall(expr) => walk.captures_only(expr),
            Root::Body(expr) => walk.expr(expr),
        }
    }
    walk.finish(has_opaque_nodes(hir) || owner_has_parse_error(db, file, owner))
}

/// Merge overlapping errors in text order once per file so that each
/// owner can search by end position, even for errors inside other errors.
#[salsa::tracked(returns(ref))]
fn parse_error_ranges(db: &dyn Db, file: SourceFile) -> Vec<TextRange> {
    let mut ranges: Vec<TextRange> = Vec::new();
    for error in parse(db, file).errors() {
        if let Some(last) = ranges.last_mut()
            && last.intersect(error.range).is_some()
        {
            *last = last.cover(error.range);
        } else {
            ranges.push(error.range);
        }
    }
    ranges
}

fn owner_has_parse_error(db: &dyn Db, file: SourceFile, owner: BodyOwner) -> bool {
    let errors = parse_error_ranges(db, file);
    if errors.is_empty() {
        return false;
    }
    body_source_map(db, file, owner)
        .owner_ranges
        .iter()
        .any(|range| {
            let first = errors.partition_point(|error| error.end() < range.start());
            errors
                .get(first)
                .is_some_and(|error| error.intersect(*range).is_some())
        })
}

fn has_opaque_nodes(hir: &Body) -> bool {
    hir.exprs.iter().any(|(_, expr)| opaque_expr(expr))
        || hir.stmts.iter().any(|(_, stmt)| opaque_stmt(stmt))
        || hir.pats.iter().any(|(_, pat)| opaque_pat(pat))
}

fn opaque_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Missing | Expr::Macro => true,
        Expr::Literal(_)
        | Expr::Interpolated(_)
        | Expr::Local(_)
        | Expr::Path(_)
        | Expr::This
        | Expr::Type(_)
        | Expr::Tuple(_)
        | Expr::Discard
        | Expr::Collection(_)
        | Expr::Member { .. }
        | Expr::Call { .. }
        | Expr::Index { .. }
        | Expr::Unary { .. }
        | Expr::Postfix { .. }
        | Expr::Binary { .. }
        | Expr::Assign { .. }
        | Expr::Propagate(_)
        | Expr::Cast { .. }
        | Expr::Await(_)
        | Expr::Range { .. }
        | Expr::Match { .. }
        | Expr::With { .. }
        | Expr::Is { .. }
        | Expr::As { .. }
        | Expr::Conditional { .. }
        | Expr::Lambda(_)
        | Expr::New { .. }
        | Expr::NewArray { .. }
        | Expr::Default(_)
        | Expr::Nameof(_)
        | Expr::Sizeof(_)
        | Expr::Block(_) => false,
    }
}

fn opaque_stmt(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Missing => true,
        Stmt::Expr(_)
        | Stmt::Local { .. }
        | Stmt::Deconstruct { .. }
        | Stmt::Function(_)
        | Stmt::Block(_)
        | Stmt::If { .. }
        | Stmt::While { .. }
        | Stmt::DoWhile { .. }
        | Stmt::For { .. }
        | Stmt::Foreach { .. }
        | Stmt::Break
        | Stmt::Continue
        | Stmt::Return(_)
        | Stmt::Match { .. }
        | Stmt::Unsafe(_) => false,
    }
}

fn opaque_pat(pat: &Pat) -> bool {
    match pat {
        Pat::Missing => true,
        Pat::Constant(_)
        | Pat::Type { .. }
        | Pat::Bind(_)
        | Pat::Discard
        | Pat::Relational { .. }
        | Pat::Not(_)
        | Pat::And(..)
        | Pat::Or(..)
        | Pat::Case { .. }
        | Pat::Positional(_)
        | Pat::Member { .. }
        | Pat::List(_)
        | Pat::Slice(_) => false,
    }
}

/// A local function while the body is walked.
struct Found {
    stmt: StmtId,
    local: LocalId,
    outer: Option<usize>,
    /// The locals declared inside it.
    declared: FxHashSet<LocalId>,
    /// What it takes itself, in the order it takes them.
    captures: BTreeMap<Captured, ParamMode>,
    /// The local functions it calls that are not inside it.
    calls: Vec<LocalId>,
}

/// The walk over a body, in the order of the text.
struct Walk<'a> {
    db: &'a dyn Db,
    hir: &'a Body,
    resolution: &'a BodyResolution,
    inference: &'a Inference,
    /// The local functions the code being walked is in, outermost first,
    /// by their position in `functions`.
    open: Vec<usize>,
    functions: Vec<Found>,
    /// Locals declared in each open lambda, outermost first.
    lambdas: Vec<FxHashSet<LocalId>>,
    /// Locals captured by lambdas and local functions across all roots.
    locals: BTreeSet<LocalId>,
}

impl Walk<'_> {
    /// The local functions, each with what the ones it calls take too. A
    /// local function is in scope only from its declaration on (§7.10), so
    /// every function a caller's code calls, from the functions nested in
    /// it too, comes before the caller in the text or is the caller itself,
    /// and one pass in that order sees each callee finished.
    fn finish(mut self, unknown: bool) -> Captures {
        for caller in 0..self.functions.len() {
            for callee in self.functions[caller].calls.clone() {
                let Some(callee) = self.functions.iter().position(|f| f.local == callee) else {
                    continue;
                };
                let inherited: Vec<_> = self.functions[callee]
                    .captures
                    .iter()
                    .map(|(&captured, &mode)| (captured, mode))
                    .collect();
                let caller = &mut self.functions[caller];
                for (captured, mode) in inherited {
                    if let Captured::Local(local) = captured
                        && caller.declared.contains(&local)
                    {
                        continue;
                    }
                    capture(&mut caller.captures, captured, mode);
                }
            }
        }
        self.collect_locals();
        let functions = self
            .functions
            .into_iter()
            .map(|found| LocalFunctionCaptures {
                stmt: found.stmt,
                local: found.local,
                outer: found.outer,
                captures: found.captures.into_iter().collect(),
            })
            .collect();
        Captures {
            functions,
            locals: if unknown {
                CapturedLocals::Unknown
            } else {
                CapturedLocals::Known(self.locals.into_iter().collect())
            },
        }
    }

    /// Closures in defaults and constructor calls contribute captured
    /// locals, but no functions or captures to the enclosing MIR body.
    fn captures_only(&mut self, expr: ExprId) {
        let mut nested = Walk {
            open: Vec::new(),
            functions: Vec::new(),
            lambdas: Vec::new(),
            locals: std::mem::take(&mut self.locals),
            ..*self
        };
        nested.expr(expr);
        nested.collect_locals();
        self.locals = nested.locals;
    }

    fn collect_locals(&mut self) {
        for function in &self.functions {
            for &capture in function.captures.keys() {
                if let Captured::Local(local) = capture {
                    self.locals.insert(local);
                }
            }
        }
    }

    /// Records that `local` is declared in the code being walked.
    fn declare(&mut self, local: LocalId) {
        if let Some(declared) = self.lambdas.last_mut() {
            declared.insert(local);
        }
        for &open in &self.open {
            self.functions[open].declared.insert(local);
        }
    }

    /// Records a use of `local`, by `mode`, in the code being walked.
    fn local(&mut self, local: LocalId, mode: ParamMode) {
        let function = self.hir.locals[local].kind == LocalKind::Function;
        if !function
            && self
                .lambdas
                .last()
                .is_some_and(|declared| !declared.contains(&local))
        {
            self.locals.insert(local);
        }
        for &open in &self.open {
            let found = &mut self.functions[open];
            if found.declared.contains(&local) {
                continue;
            }
            if function {
                found.calls.push(local);
            } else {
                capture(&mut found.captures, Captured::Local(local), mode);
            }
        }
    }

    /// Records a use of `this`, which assigns through it when `assigned`.
    fn this(&mut self, assigned: bool) {
        let mode = if assigned {
            ParamMode::Ref
        } else {
            ParamMode::In
        };
        for &open in &self.open {
            capture(&mut self.functions[open].captures, Captured::This, mode);
        }
    }

    /// Records an assignment to the place `place`, or a `ref` borrow of it.
    fn assigned(&mut self, place: ExprId) {
        match &self.hir.exprs[place] {
            Expr::Local(local) => self.local(*local, ParamMode::Ref),
            Expr::This => self.this(true),
            Expr::Path(_) if self.names_field(place) => self.this(true),
            Expr::Member { receiver, .. } => self.assigned(*receiver),
            _ => {}
        }
    }

    /// Whether the path `path` names a field of `this`.
    fn names_field(&self, path: ExprId) -> bool {
        self.resolution
            .value_member(self.db, path)
            .is_some_and(ValueMember::is_instance_field)
    }

    fn stmts(&mut self, stmts: &[StmtId]) {
        for &stmt in stmts {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: StmtId) {
        let hir = self.hir;
        match &hir.stmts[stmt] {
            Stmt::Missing | Stmt::Break | Stmt::Continue | Stmt::Return(None) => {}
            Stmt::Expr(expr) | Stmt::Return(Some(expr)) => self.expr(*expr),
            Stmt::Local { local, init } => {
                self.declare(*local);
                if let Some(init) = init {
                    self.expr(*init);
                }
            }
            Stmt::Deconstruct { pat, init } => {
                self.expr(*init);
                self.pat(*pat);
            }
            Stmt::Function(function) => {
                self.declare(function.local);
                for &(_, default) in &function.defaults {
                    self.captures_only(default);
                }
                let index = self.functions.len();
                self.functions.push(Found {
                    stmt,
                    local: function.local,
                    outer: self.open.last().copied(),
                    declared: FxHashSet::default(),
                    captures: BTreeMap::new(),
                    calls: Vec::new(),
                });
                self.open.push(index);
                for &param in &function.params {
                    self.declare(param);
                }
                if let Some(body) = function.body {
                    self.expr(body);
                }
                self.open.pop();
            }
            Stmt::Block(stmts) => self.stmts(stmts),
            Stmt::If {
                condition,
                then,
                r#else,
            } => {
                self.expr(*condition);
                self.stmt(*then);
                if let Some(r#else) = r#else {
                    self.stmt(*r#else);
                }
            }
            Stmt::While { condition, body } | Stmt::DoWhile { body, condition } => {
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
                if let Some(condition) = condition {
                    self.expr(*condition);
                }
                for &update in update {
                    self.expr(update);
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
            Stmt::Match { scrutinee, arms } => self.r#match(*scrutinee, arms),
            Stmt::Unsafe(stmt) => self.stmt(*stmt),
        }
    }

    fn r#match(&mut self, scrutinee: ExprId, arms: &[crate::bodies::MatchArm]) {
        self.expr(scrutinee);
        for arm in arms {
            self.pat(arm.pat);
            if let Some(guard) = arm.guard {
                self.expr(guard);
            }
            self.expr(arm.body);
        }
    }

    fn pat(&mut self, pat: PatId) {
        let hir = self.hir;
        match &hir.pats[pat] {
            Pat::Missing | Pat::Discard | Pat::Slice(None) => {}
            Pat::Constant(expr) | Pat::Relational { value: expr, .. } => self.expr(*expr),
            Pat::Bind(local) => self.declare(*local),
            Pat::Type { binding, .. } => {
                if let Some(binding) = binding {
                    self.pat(*binding);
                }
            }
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
            Pat::List(pats) => {
                for &pat in pats {
                    self.pat(pat);
                }
            }
        }
    }

    fn exprs(&mut self, exprs: impl IntoIterator<Item = ExprId>) {
        for expr in exprs {
            self.expr(expr);
        }
    }

    fn expr(&mut self, expr: ExprId) {
        let hir = self.hir;
        let node = &hir.exprs[expr];
        match node {
            Expr::Missing
            | Expr::Macro
            | Expr::Literal(_)
            | Expr::Type(_)
            | Expr::Discard
            | Expr::Default(_)
            | Expr::Nameof(_)
            | Expr::Sizeof(_) => {}
            Expr::Local(local) => self.local(*local, ParamMode::In),
            Expr::This => self.this(false),
            Expr::Path(_) => {
                if self.names_field(expr) {
                    self.this(false);
                }
            }
            Expr::Interpolated(_)
            | Expr::Tuple(_)
            | Expr::Collection(_)
            | Expr::Member { .. }
            | Expr::Index { .. }
            | Expr::Binary { .. }
            | Expr::Propagate(_)
            | Expr::Cast { .. }
            | Expr::Await(_)
            | Expr::As { .. }
            | Expr::NewArray { .. }
            | Expr::Range { .. }
            | Expr::With { .. }
            | Expr::Conditional { .. }
            | Expr::New { .. } => node.for_each_child(|child| self.expr(child)),
            Expr::Call { callee, args } => {
                self.expr(*callee);
                self.exprs(args.iter().map(|arg| arg.expr));
                for arg in args.iter().filter(|arg| arg.mode == Some(ArgMode::Ref)) {
                    self.assigned(arg.expr);
                }
                self.receiver(expr, *callee);
            }
            Expr::Unary { op, expr: operand } => {
                self.expr(*operand);
                if matches!(op, UnaryOp::PreIncrement | UnaryOp::PreDecrement) {
                    self.assigned(*operand);
                }
            }
            Expr::Postfix { expr: operand, .. } => {
                self.expr(*operand);
                self.assigned(*operand);
            }
            Expr::Assign { op, lhs, rhs } => {
                self.exprs([*lhs, *rhs]);
                // Only `=` deconstructs a tuple of places (§7.11); a compound
                // assignment takes its place whole.
                if op.is_none() {
                    hir.for_each_place(*lhs, |place| self.assigned(place));
                } else {
                    self.assigned(*lhs);
                }
            }
            Expr::Match { scrutinee, arms } => self.r#match(*scrutinee, arms),
            Expr::Is { expr: value, pat } => {
                self.expr(*value);
                self.pat(*pat);
            }
            Expr::Lambda(lambda) => {
                self.lambdas.push(FxHashSet::default());
                for &param in &lambda.params {
                    self.declare(param);
                }
                for capture in &lambda.captures {
                    match capture.target {
                        CaptureTarget::This => self.this(false),
                        CaptureTarget::Local(local) => self.local(local, ParamMode::In),
                        CaptureTarget::Unresolved(_) => {}
                    }
                }
                self.exprs(lambda.defaults.iter().map(|&(_, default)| default));
                self.expr(lambda.body);
                self.lambdas.pop();
            }
            Expr::Block(stmts) => self.stmts(stmts),
        }
    }

    /// Records what the call `call` through `callee` does to its receiver:
    /// a method named alone uses `this`, and a `mut` method assigns
    /// through its receiver.
    fn receiver(&mut self, call: ExprId, callee: ExprId) {
        let Some(Callee::Item(item)) = self.inference.callee(call) else {
            return;
        };
        let Some(mode) = signature(self.db, item)
            .as_function()
            .and_then(|function| function.receiver)
        else {
            return;
        };
        match &self.hir.exprs[callee] {
            Expr::Member { receiver, .. } if mode == ParamMode::Ref => self.assigned(*receiver),
            Expr::Path(_) => self.this(mode == ParamMode::Ref),
            _ => {}
        }
    }
}

/// Records that a local function takes `captured` by `mode`: `ref` when
/// any use needs it.
fn capture(captures: &mut BTreeMap<Captured, ParamMode>, captured: Captured, mode: ParamMode) {
    let recorded = captures.entry(captured).or_insert(mode);
    if mode == ParamMode::Ref {
        *recorded = ParamMode::Ref;
    }
}

#[cfg(test)]
mod tests {
    use mora_span::Project;

    use crate::test_db::{TestDb, app, codes, file_named};
    use crate::*;

    /// Each local function of the owner `owner` of `text`, which the front
    /// end accepts, by name, with its enclosing local function and its
    /// captures as `name:mode`.
    fn summary(text: &str, owner: &str) -> Vec<(String, Option<usize>, Vec<String>)> {
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text)]);
        assert_eq!(
            codes(diagnostics(&db, project)),
            Vec::<String>::new(),
            "{text}"
        );
        summary_in(&db, project, owner)
    }

    /// [`summary`] of the owner `owner` of `src/Program.mr` in `project`,
    /// whatever the front end reports.
    fn summary_in(
        db: &TestDb,
        project: Project,
        owner: &str,
    ) -> Vec<(String, Option<usize>, Vec<String>)> {
        let file = file_named(db, project, "src/Program.mr");
        let tree = item_tree(db, file);
        let (item, _) = tree
            .items()
            .find(|(_, item)| item.name == owner)
            .expect("the owner");
        let owner = BodyOwner::Item(item);
        let body = body(db, file, owner);
        local_functions(db, project, file, owner)
            .iter()
            .map(|function| {
                let captures = function
                    .captures
                    .iter()
                    .map(|(captured, mode)| {
                        let name = match captured {
                            Captured::This => "this",
                            Captured::Local(local) => body.locals[*local].name.as_str(),
                        };
                        let mode = match mode {
                            ParamMode::Ref => "ref",
                            _ => "in",
                        };
                        format!("{name}:{mode}")
                    })
                    .collect();
                (
                    body.locals[function.local].name.clone(),
                    function.outer,
                    captures,
                )
            })
            .collect()
    }

    fn captured_names(text: &str) -> Vec<String> {
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text)]);
        assert_eq!(
            codes(diagnostics(&db, project)),
            Vec::<String>::new(),
            "{text}"
        );
        let file = file_named(&db, project, "src/Program.mr");
        let owner = body_owners(&db, file)[0];
        let body = body(&db, file, owner);
        let CapturedLocals::Known(locals) = captured_locals(&db, project, file, owner) else {
            panic!("expected known captures for {text}");
        };
        locals
            .iter()
            .map(|&local| body.locals[local].name.clone())
            .collect()
    }

    fn assert_unknown(text: &str, contains: fn(&Body) -> bool) {
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text)]);
        let file = file_named(&db, project, "src/Program.mr");
        let owner = body_owners(&db, file)[0];
        assert!(contains(body(&db, file, owner)), "{text}");
        let captured = captured_locals(&db, project, file, owner);
        assert_eq!(captured, &CapturedLocals::Unknown, "{text}");
    }

    #[test]
    fn captures_are_known_for_a_clean_reassignment() {
        assert!(captured_names("F() { let w = 1; w = 2; }\n").is_empty());
    }

    #[test]
    fn captures_are_unknown_with_a_missing_nameof_operand() {
        assert_unknown("F() { let w = 1; w = 2; let n = nameof(); }\n", |hir| {
            hir.exprs.iter().any(|(id, _)| hir.is_missing(id))
        });
    }

    #[test]
    fn captures_are_unknown_with_a_macro_in_nameof() {
        assert_unknown("F() { let w = 1; w = 2; let n = nameof(#M()); }\n", |hir| {
            hir.exprs
                .iter()
                .any(|(_, expr)| matches!(expr, Expr::Macro))
        });
    }

    #[test]
    fn captures_are_unknown_with_a_missing_expression_in_a_local_function_default() {
        assert_unknown("F() { let w = 1; w = 2; G(x: int = 1 + ) {} }\n", |hir| {
            hir.exprs.iter().any(|(id, _)| hir.is_missing(id))
        });
    }

    #[test]
    fn opaque_nodes_in_expressions() {
        for expr in [Expr::Missing, Expr::Macro] {
            let mut hir = Body::default();
            let id = hir.exprs.alloc(expr);
            assert!(super::opaque_expr(&hir.exprs[id]), "{:?}", hir.exprs[id]);
            assert!(super::has_opaque_nodes(&hir), "{:?}", hir.exprs[id]);
        }
    }

    #[test]
    fn opaque_nodes_in_statements() {
        let mut hir = Body::default();
        let id = hir.stmts.alloc(Stmt::Missing);
        assert!(super::opaque_stmt(&hir.stmts[id]));
        assert!(super::has_opaque_nodes(&hir));
    }

    #[test]
    fn opaque_nodes_in_patterns() {
        let mut hir = Body::default();
        let id = hir.pats.alloc(Pat::Missing);
        assert!(super::opaque_pat(&hir.pats[id]));
        assert!(super::has_opaque_nodes(&hir));
    }

    #[test]
    fn opaque_nodes_are_absent_from_a_clean_body() {
        let mut hir = Body::default();
        let expr = hir.exprs.alloc(Expr::Discard);
        let stmt = hir.stmts.alloc(Stmt::Expr(expr));
        let pat = hir.pats.alloc(Pat::Discard);
        assert!(!super::opaque_expr(&hir.exprs[expr]));
        assert!(!super::opaque_stmt(&hir.stmts[stmt]));
        assert!(!super::opaque_pat(&hir.pats[pat]));
        assert!(!super::has_opaque_nodes(&hir));
    }

    fn no_opaque_nodes(hir: &Body) -> bool {
        !super::has_opaque_nodes(hir)
    }

    #[test]
    fn captures_are_unknown_with_a_missing_sizeof_type() {
        assert_unknown(
            "F() { let w = 1; w = 2; let n = sizeof(); }\n",
            no_opaque_nodes,
        );
    }

    #[test]
    fn captures_are_unknown_with_a_missing_default_type() {
        assert_unknown(
            "F() { let w = 1; w = 2; let n = default(); }\n",
            no_opaque_nodes,
        );
    }

    #[test]
    fn captures_are_unknown_with_a_skipped_closure() {
        assert_unknown(
            "F() { let w = 1; w = 2; let k = 1 2 () => w; }\n",
            no_opaque_nodes,
        );
    }

    #[test]
    fn captures_are_unknown_with_a_closure_past_the_nesting_limit() {
        let text = format!(
            "F() {{ let w = 1; w = 2; {}let k = () => w; {} }}\n",
            "G() { ".repeat(300),
            " }".repeat(300)
        );
        assert_unknown(&text, no_opaque_nodes);
    }

    fn assert_captures_with_lone_crs(text: &str, ranges: &[&str], expected: CapturedLocals) {
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text)]);
        let file = file_named(&db, project, "src/Program.mr");
        let owner = body_owners(&db, file)[0];
        assert!(no_opaque_nodes(body(&db, file, owner)));
        let map = body_source_map(&db, file, owner);
        let parts: Vec<_> = map.owner_ranges.iter().map(|&range| &text[range]).collect();
        assert_eq!(parts, ranges);
        let errors: Vec<_> = super::parse_error_ranges(&db, file)
            .iter()
            .copied()
            .map(std::ops::Range::<usize>::from)
            .collect();
        let crs: Vec<_> = text.match_indices('\r').map(|(i, _)| i..i + 1).collect();
        assert_eq!(errors, crs);
        assert_eq!(captured_locals(&db, project, file, owner), &expected);
    }

    #[test]
    fn captures_are_unknown_with_errors_touching_the_start_and_inside() {
        let function = "F() { let w = 1;\rw = 2; }";
        assert_captures_with_lone_crs(
            &format!("\r{function}"),
            &[function],
            CapturedLocals::Unknown,
        );
    }

    #[test]
    fn an_error_inside_the_owner_counts_after_an_error_one_byte_before_it() {
        let function = "F() { let w = 1;\rw = 2; }";
        assert_captures_with_lone_crs(
            &format!("\r {function}"),
            &[function],
            CapturedLocals::Unknown,
        );
    }

    #[test]
    fn captures_are_known_with_only_an_error_one_byte_before_the_owner() {
        let function = "F() { let w = 1; w = 2; }";
        assert_captures_with_lone_crs(
            &format!("\r {function}"),
            &[function],
            CapturedLocals::Known(vec![]),
        );
    }

    #[test]
    fn captures_are_unknown_with_an_error_only_in_the_second_owner_range() {
        let first = "let w = 1;";
        let second = "w =\r2;";
        assert_captures_with_lone_crs(
            &format!("{first}\n{second}"),
            &[first, second],
            CapturedLocals::Unknown,
        );
    }

    #[test]
    fn captures_are_unknown_with_an_error_touching_the_start() {
        assert_unknown("\rF() { let w = 1; w = 2; }", no_opaque_nodes);
    }

    #[test]
    fn captures_are_unknown_with_an_error_touching_the_end() {
        assert_unknown("F() { let w = 1; w = 2; }\r", no_opaque_nodes);
    }

    #[test]
    fn captures_are_unknown_with_an_empty_error_at_the_end() {
        assert_unknown("F() { let w = 1; w = 2;", no_opaque_nodes);
    }

    #[test]
    fn nested_parse_errors_affect_only_their_owner() {
        let text = "F() { let w = 1; w = 2; }\nH() { let c = 'a\rb'; }\n";
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text)]);
        let file = file_named(&db, project, "src/Program.mr");
        let errors = parse(&db, file).errors();
        assert_eq!(errors.len(), 2);
        assert_eq!(&text[errors[0].range], "'a\rb'");
        assert_eq!(&text[errors[1].range], "\r");
        assert_eq!(super::parse_error_ranges(&db, file), &[errors[0].range]);

        let owners = body_owners(&db, file);
        assert_eq!(owners.len(), 2);
        assert!(no_opaque_nodes(body(&db, file, owners[1])));
        assert_eq!(
            captured_locals(&db, project, file, owners[1]),
            &CapturedLocals::Unknown
        );
        assert_eq!(
            captured_locals(&db, project, file, owners[0]),
            &CapturedLocals::Known(vec![])
        );
    }

    #[test]
    fn a_parse_error_affects_only_its_owner() {
        for text in [
            "F() { let w = 1; w = 2; }\nH() { let n = sizeof(); }\n",
            "let w = 1;\nH() { let n = sizeof(); }\nw = 2;\n",
            "class A { this[i: int]: int { get => i; set { let n = sizeof(); } } }\n",
            "extension (m: int) { H() { let n = sizeof(); } }\n",
        ] {
            let db = TestDb::new();
            let project = app(&db, &[("src/Program.mr", text)]);
            let file = file_named(&db, project, "src/Program.mr");
            let owners = body_owners(&db, file);
            assert_eq!(owners.len(), 2, "{text}");
            assert_eq!(
                captured_locals(&db, project, file, owners[0]),
                &CapturedLocals::Known(vec![]),
                "{text}"
            );
            assert_eq!(
                captured_locals(&db, project, file, owners[1]),
                &CapturedLocals::Unknown,
                "{text}"
            );
        }
    }

    #[test]
    fn captures_are_unknown_with_a_parse_error_before_the_block() {
        for text in [
            "F(x: int = sizeof()) { let w = 1; w = 2; }\n",
            "class A { A() : this(sizeof()) { let w = 1; w = 2; } }\n",
            "class A { this[i: int = sizeof()]: int { get => i; set {} } }\n",
        ] {
            assert_unknown(text, no_opaque_nodes);
        }
    }

    #[test]
    fn a_lambda_in_a_local_function_default_captures_an_outer_local() {
        let text = "F() { let w = 1; G(x: int = () => w) {} w = 2; }\n";
        assert_eq!(captured_names(text), ["w"]);
        assert_eq!(summary(text, "F"), [entry("G", None, &[])]);
    }

    #[test]
    fn a_lambda_in_a_local_function_default_keeps_the_enclosing_functions_captures() {
        let text = "F() { let w = 1; let y = 2; A() { G(x: int = () => w) {} let n = y; } }\n";
        assert_eq!(
            summary(text, "F"),
            [entry("A", None, &["y:in"]), entry("G", Some(0), &[])]
        );
        assert_eq!(captured_names(text), ["w", "y"]);
    }

    #[test]
    fn a_lambda_in_a_local_function_default_keeps_its_functions_out_of_mir() {
        let text = "F() { G(x: int = () => { let w = 1; H(): int => w; }) {} }\n";
        assert_eq!(summary(text, "F"), [entry("G", None, &[])]);
        assert_eq!(captured_names(text), ["w"]);
    }

    #[test]
    fn a_local_function_default_does_not_capture_for_an_enclosing_lambda() {
        let text = "F() { let w = 1; let k = () => { G(x: int = w) {} }; w = 2; }\n";
        assert!(captured_names(text).is_empty());
    }

    #[test]
    fn captures_are_unknown_with_a_macro_call() {
        assert_unknown("F() { let w = 1; w = 2; #M(); }\n", |hir| {
            hir.exprs
                .iter()
                .any(|(_, expr)| matches!(expr, Expr::Macro))
        });
    }

    #[test]
    fn captures_are_unknown_with_a_missing_expression() {
        assert_unknown("F() { let w = 1; w = 2; let x = 1 + ; }\n", |hir| {
            hir.exprs.iter().any(|(id, _)| hir.is_missing(id))
        });
    }

    #[test]
    fn captures_are_unknown_with_a_missing_statement() {
        assert_unknown("F() { let w = 1; w = 2; if (true) }\n", |hir| {
            hir.stmts
                .iter()
                .any(|(_, stmt)| matches!(stmt, Stmt::Missing))
        });
    }

    #[test]
    fn captures_are_unknown_with_a_missing_pattern() {
        assert_unknown("F() { let w = 1; w = 2; let x = w is ; }\n", |hir| {
            hir.pats.iter().any(|(_, pat)| matches!(pat, Pat::Missing))
        });
    }

    #[test]
    fn a_local_function_in_a_default_affects_captures_but_not_the_body_function_list() {
        let text = "F(x: int = () => { let w = 1; G(): int => w; }) { H() {} }\n";
        assert_eq!(captured_names(text), ["w"]);
        assert_eq!(summary(text, "F"), [entry("H", None, &[])]);
    }

    #[test]
    fn a_lambda_captures_a_local_in_an_owner_default() {
        let text = "F(x: int = () => { let w = 1; let k = () => w; w = 2; }) {}\n";
        assert_eq!(captured_names(text), ["w"]);
    }

    #[test]
    fn a_lambda_captures_a_local_in_a_this_call() {
        let text =
            "class C { public C() : this(() => { let w = 1; let k = () => w; w = 2; }) {} }\n";
        assert_eq!(captured_names(text), ["w"]);
    }

    #[test]
    fn a_lambda_captures_a_local_in_its_body() {
        assert_eq!(captured_names("F(w: int) { let k = () => w; }\n"), ["w"]);
    }

    #[test]
    fn a_lambda_captures_a_local_in_its_list_without_a_read() {
        assert_eq!(
            captured_names("F(w: int) { let k = [move w] () => 0; }\n"),
            ["w"]
        );
    }

    #[test]
    fn a_lambda_captures_a_local_in_a_default_value() {
        assert_eq!(
            captured_names("F(w: int) { let k = (x: int = w) => x; }\n"),
            ["w"]
        );
    }

    #[test]
    fn a_nested_lambda_captures_locals_of_both_enclosing_bodies() {
        let text = "F(w: int) { let k = () => { let q = 1; let g = () => q + w; return 0; }; }\n";
        assert_eq!(captured_names(text), ["w", "q"]);
    }

    #[test]
    fn a_lambda_takes_neither_its_own_locals_and_parameters_nor_a_nameof_operand() {
        let text =
            "F(w: int) { let k = (x: int) => { let q = x; let n = nameof(w); return q; }; }\n";
        assert!(captured_names(text).is_empty());
    }

    #[test]
    fn local_functions_and_lambdas_list_each_capture_once_in_declaration_order() {
        let text = "F(z: int, a: int) { G(): int => a; H(): int => G(); let k = () => z + a; }\n";
        assert_eq!(captured_names(text), ["z", "a"]);
    }

    #[test]
    fn a_local_function_alone_captures_a_local() {
        assert_eq!(captured_names("F(w: int) { G(): int => w; }\n"), ["w"]);
    }

    fn entry(
        name: &str,
        outer: Option<usize>,
        captures: &[&str],
    ) -> (String, Option<usize>, Vec<String>) {
        (
            name.to_owned(),
            outer,
            captures.iter().map(|&capture| capture.to_owned()).collect(),
        )
    }

    #[test]
    fn a_local_function_captures_what_it_reads_and_assigns() {
        let text = "F(n: int) {\n    var total = 0;\n    A() { total += n; }\n    B() { A(); }\n    \
                    E() {\n        let k = 1;\n        G(): int => k + n;\n        let j = G();\n    }\n    \
                    H() {\n        var count = 0;\n        count++;\n        H();\n    }\n}\n";
        assert_eq!(
            summary(text, "F"),
            [
                entry("A", None, &["n:in", "total:ref"]),
                entry("B", None, &["n:in", "total:ref"]),
                entry("E", None, &["n:in"]),
                entry("G", Some(2), &["n:in", "k:in"]),
                entry("H", None, &[]),
            ]
        );
    }

    #[test]
    fn a_local_function_of_a_method_captures_this() {
        let text = "struct P {\n    public mut X: int;\n    \
                    Get(): int {\n        G(): int => X;\n        return G();\n    }\n    \
                    mut Set() {\n        H() { X = 2; }\n        H();\n    }\n    \
                    mut Read(): int {\n        K(): int => this.X;\n        return K();\n    }\n    \
                    Twice(): int {\n        L(): int => Get();\n        M(): int => L();\n        \
                    return M();\n    }\n}\n";
        assert_eq!(summary(text, "Get"), [entry("G", None, &["this:in"])]);
        // An assignment through `this` in a method that is not `mut` takes
        // it by `ref`; a static is not reached through `this`.
        let assigns = "struct P {\n    public mut X: int;\n    public static mut S: int = 0;\n    \
                       A() {\n        G() { this.X = 1; }\n    }\n    \
                       B() {\n        H() { X = 1; }\n    }\n    \
                       C() {\n        K() { S = 1; }\n    }\n}\n";
        assert_eq!(summary(assigns, "A"), [entry("G", None, &["this:ref"])]);
        assert_eq!(summary(assigns, "B"), [entry("H", None, &["this:ref"])]);
        assert_eq!(summary(assigns, "C"), [entry("K", None, &[])]);
        assert_eq!(summary(text, "Set"), [entry("H", None, &["this:ref"])]);
        // In a `mut` method too, `this` is lifted as `ref` only where the
        // local function writes through it: reading a field takes `in`.
        assert_eq!(summary(text, "Read"), [entry("K", None, &["this:in"])]);
        assert_eq!(
            summary(text, "Twice"),
            [
                entry("L", None, &["this:in"]),
                entry("M", None, &["this:in"])
            ]
        );
    }

    #[test]
    fn a_capture_takes_ref_through_a_tuple_of_places() {
        let text = "struct P {\n    public mut X: int;\n}\nF() {\n    \
                    var a = 1;\n    var b = 2;\n    \
                    var p = new P { X = 1 };\n    var q = new P { X = 1 };\n    \
                    Swap() { (a, b) = (b, a); }\n    \
                    Nested() { ((a, _), b) = ((5, 6), 7); }\n    \
                    Grouped() { ((a), b) = (1, 2); }\n    \
                    N() { (x: a, y: b) = (x: 1, y: 2); }\n    \
                    Only() { (_, _) = (a, b); }\n    \
                    G() { (p.X, _) = (2, 3); }\n    \
                    H() { let (u, _) = (q.X, 1); }\n    \
                    A() { a = 5; }\n}\n";
        assert_eq!(
            summary(text, "F"),
            [
                entry("Swap", None, &["a:ref", "b:ref"]),
                entry("Nested", None, &["a:ref", "b:ref"]),
                entry("Grouped", None, &["a:ref", "b:ref"]),
                entry("N", None, &["a:ref", "b:ref"]),
                entry("Only", None, &["a:in", "b:in"]),
                entry("G", None, &["p:ref"]),
                entry("H", None, &["q:in"]),
                entry("A", None, &["a:ref"]),
            ]
        );

        let db = TestDb::new();
        let text = "F() {\n    var a = 1;\n    var b = 2;\n    C() { (a, b) += (1, 2); }\n}\n";
        let project = app(&db, &[("src/Program.mr", text)]);
        assert_eq!(codes(diagnostics(&db, project)), ["MR0204"]);
        assert_eq!(
            summary_in(&db, project, "F"),
            [entry("C", None, &["a:in", "b:in"])]
        );
    }

    #[test]
    fn a_local_function_of_a_method_takes_this_ref_through_a_tuple_of_places() {
        let text = "struct P {\n    public mut X: int;\n    public mut Y: int;\n    \
                    mut Set() { H() { (X, _) = (5, 6); } }\n    \
                    mut SetThis() { K() { (this.X, _) = (5, 6); } }\n    \
                    mut Both() { M() { (X, Y) = (Y, X); } }\n    \
                    Plain() { L() { (X, _) = (5, 6); } }\n}\n";
        for (owner, name) in [
            ("Set", "H"),
            ("SetThis", "K"),
            ("Both", "M"),
            ("Plain", "L"),
        ] {
            assert_eq!(
                summary(text, owner),
                [entry(name, None, &["this:ref"])],
                "{owner}"
            );
        }
    }

    #[test]
    fn a_capture_takes_ref_for_every_kind_of_assignment() {
        let text = "struct P {\n    public mut X: int;\n    public mut Scale(k: int) { X *= k; }\n    \
                    public Get(): int => X;\n}\nBump(ref n: int) { n += 1; }\nF() {\n    \
                    var a = 0;\n    var b = 0;\n    var c = 0;\n    let d = 0;\n    \
                    var p = new P { X = 1 };\n    var q = new P { X = 1 };\n    let r = new P { X = 1 };\n    \
                    G() {\n        a++;\n        --b;\n        Bump(ref c);\n        p.Scale(2);\n        \
                    q.X = 3;\n        let n = r.Get() + d;\n    }\n}\n";
        assert_eq!(
            summary(text, "F"),
            [entry(
                "G",
                None,
                &["a:ref", "b:ref", "c:ref", "d:in", "p:ref", "q:ref", "r:in"]
            )]
        );
    }

    #[test]
    fn a_capture_is_found_in_every_kind_of_code() {
        let text = "struct P {\n    public X: int;\n}\n\
                    F(a: int, b: bool, c: int, d: int, p: P, e: int, f: int, g: int, h: int, \
                    i: int, j: int, k: int, l: int, m: int, n: int, o: bool, q: int, r: bool) {\n    \
                    G(z: int = q) {\n        \
                    let s = $\"{a,c}\";\n        \
                    while (b) { break; }\n        \
                    do { } while (r);\n        \
                    for (var x = 0; x < d; x++) { }\n        \
                    let w = p with { X = e };\n        \
                    let t = p is P;\n        \
                    foreach (let y in [f]) { let yy = y; }\n        \
                    let u = match (g) { 0 => h, _ => 1 };\n        \
                    let v = [i] () => 1;\n        \
                    let nm = nameof(j);\n        \
                    let range = k..l;\n        \
                    let (o1, o2) = (m, m);\n        let oo = o1 + o2;\n        \
                    match (n) { 0 => { }, _ => { } }\n        \
                    if (o) { }\n        \
                    unsafe { let kk = (long)a; }\n        \
                    return;\n    }\n}\n";
        let all = [
            "a:in", "b:in", "c:in", "d:in", "p:in", "e:in", "f:in", "g:in", "h:in", "i:in", "k:in",
            "l:in", "m:in", "n:in", "o:in", "r:in",
        ];
        assert_eq!(summary(text, "F"), [entry("G", None, &all)]);
    }

    #[test]
    fn a_capture_is_found_in_every_kind_of_pattern() {
        let text = "struct P {\n    public X: int;\n    \
                    Get(): int {\n        G(): int {\n            let f = [weak this] () => 1;\n            \
                    return 0;\n        }\n        return G();\n    }\n}\n\
                    union S {\n    C(R: int),\n    D(W: int),\n}\n\
                    F(a: int, b: bool, c: int, d: int, e: int, g: int, p: P, s: S, xs: int[]) {\n    \
                    G() {\n        \
                    let t1 = match (a) { 0 when b => 1, _ => 2 };\n        \
                    let t2 = p is P { X: > c } q;\n        \
                    let t3 = s is S.C(R: let r);\n        \
                    let t4 = a is not 0 and (> d or < e);\n        \
                    let t5 = xs is [_, .. let rest];\n        \
                    let t6 = s is S ss;\n        \
                    let t7 = s is S.C(g);\n        let h = [move g] () => 1;\n    \
                    }\n}\n";
        assert_eq!(summary(text, "Get"), [entry("G", None, &["this:in"])]);
        let all = [
            "a:in", "b:in", "c:in", "d:in", "e:in", "g:in", "p:in", "s:in", "xs:in",
        ];
        assert_eq!(summary(text, "F"), [entry("G", None, &all)]);
    }

    #[test]
    fn a_capture_reaches_every_caller_through_nesting_and_recursion() {
        // `C` reads `x`; `D`, inside `B` inside `A`, calls `C` and `A`, so
        // `A` and `B` take `x` to pass it on, and so does `E`, which calls
        // `A`. `H` calls itself from inside `K`, which reads `x`.
        let text = "F(x: int) {\n    C(): int => x;\n    \
                    A(): int {\n        B(): int {\n            D(): int => C() + A();\n            \
                    return D();\n        }\n        return B();\n    }\n    \
                    E(): int => A();\n    \
                    H(n: int): int {\n        K(k: int): int => k == 0 ? x : H(k - 1);\n        \
                    return K(n);\n    }\n}\n";
        assert_eq!(
            summary(text, "F"),
            [
                entry("C", None, &["x:in"]),
                entry("A", None, &["x:in"]),
                entry("B", Some(1), &["x:in"]),
                entry("D", Some(2), &["x:in"]),
                entry("E", None, &["x:in"]),
                entry("H", None, &["x:in"]),
                entry("K", Some(5), &["x:in"]),
            ]
        );
    }

    #[test]
    fn a_local_function_is_called_only_after_its_declaration() {
        // What a call reaches is declared before it, so one pass in the
        // order of the text sees every callee finished: a call of a local
        // function declared later, a chain written backwards or two
        // functions that call each other, is not resolved.
        let db = TestDb::new();
        for text in [
            "F(x: int) {\n    A(): int => B();\n    B(): int => C();\n    C(): int => x;\n}\n",
            "F(x: int) {\n    A(n: int): int => n == 0 ? x : B(n - 1);\n    B(n: int): int => A(n);\n}\n",
            "F(x: int) {\n    A(): int {\n        B(): int => C();\n        return B();\n    }\n    \
             C(): int => x;\n}\n",
        ] {
            let project = app(&db, &[("src/Program.mr", text)]);
            assert!(
                codes(diagnostics(&db, project)).contains(&"MR0127".to_owned()),
                "{text}"
            );
        }
    }

    #[test]
    fn a_capture_that_names_nothing_is_not_taken() {
        // The front end reports the name that is not found; the walk still
        // finds what the rest of the local function uses.
        let db = TestDb::new();
        let text = "F(a: int) {\n    G() {\n        let f = [move missing] () => a;\n    }\n}\n";
        let project = app(&db, &[("src/Program.mr", text)]);
        assert_ne!(codes(diagnostics(&db, project)), Vec::<String>::new());
        assert_eq!(summary_in(&db, project, "F"), [entry("G", None, &["a:in"])]);
    }
}
