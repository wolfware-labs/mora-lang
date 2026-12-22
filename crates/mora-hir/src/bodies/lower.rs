//! Lowering of syntax to [`Body`], with the scopes of §7.10.

use std::sync::Arc;

use mora_span::TextRange;
use mora_syntax::ast::{self, AstNode};
use mora_syntax::lexer::literal::{interp_text_value, raw_interp_text_values};
use mora_syntax::{SyntaxKind, SyntaxToken};

use super::{
    Arg, ArgMode, BinaryOp, Body, BodyKind, BodySourceMap, Capture, CaptureTarget, Expr, ExprId,
    InitRanges, InterpPart, Lambda, Literal, Local, LocalFunction, LocalId, LocalKind, Lowered,
    MatchArm, Pat, PatId, Path, RefDefaultRanges, ScopeData, ScopeId, Stmt, StmtId, TypeId,
    UnaryOp,
};
use crate::items::{Written, has_no_return};
use crate::name::{name_ref_of, token_name};
use crate::ty::ParamMode;
use crate::type_ref::{LowerTypes, TypeRef, is_params, param_mode, predefined, type_param_names};

/// Lowers one body.
pub(super) struct Lower {
    /// The body so far.
    pub(super) body: Body,
    /// Where the parts of the body are.
    map: BodySourceMap,
    /// Lowers the types written in the body and keeps where their paths are.
    types: LowerTypes,
    /// The innermost scope.
    scope: ScopeId,
    /// The type parameters of the local functions around the code being
    /// lowered, innermost last.
    type_params: Vec<String>,
}

impl Lower {
    pub(super) fn new(kind: BodyKind, name: String) -> Self {
        let mut body = Body {
            kind,
            name,
            ..Body::default()
        };
        let scope = body.scopes.alloc(ScopeData {
            parent: None,
            local: None,
        });
        Self {
            body,
            map: BodySourceMap::default(),
            types: LowerTypes::default(),
            scope,
            type_params: Vec::new(),
        }
    }

    pub(super) fn finish(mut self) -> Lowered {
        self.map.type_paths = self.types.into_paths();
        (Arc::new(self.body), Arc::new(self.map))
    }

    pub(super) fn alloc_expr(&mut self, expr: Expr, range: TextRange) -> ExprId {
        self.map.exprs.push(range);
        self.body.exprs.alloc(expr)
    }

    fn alloc_stmt(&mut self, stmt: Stmt) -> StmtId {
        self.body.stmts.alloc(stmt)
    }

    fn alloc_pat(&mut self, pat: Pat) -> PatId {
        self.body.pats.alloc(pat)
    }

    pub(super) fn ty(&mut self, ty: Option<ast::Type>) -> TypeId {
        let ty = self.types.optional(ty.as_ref());
        let id = self.body.types.alloc(ty);
        if !self.type_params.is_empty() {
            self.body.type_params.insert(id, self.type_params.clone());
        }
        id
    }

    fn opt_ty(&mut self, ty: Option<ast::Type>) -> Option<TypeId> {
        ty.map(|ty| self.ty(Some(ty)))
    }

    /// The local named `name` in scope, the innermost first.
    fn lookup(&self, name: &str) -> Option<LocalId> {
        self.body
            .locals_in_scope(self.scope)
            .find(|&local| self.body.locals[local].name == name)
    }

    /// Declares a local in a new scope inside the current one. A local that
    /// takes the name of one in scope is recorded for `MR0180`. A name the
    /// parser recovered from declares nothing.
    fn declare(
        &mut self,
        name: Option<ast::Name>,
        kind: LocalKind,
        ty: Option<TypeId>,
    ) -> Option<LocalId> {
        let token = name?.ident_token()?;
        Some(self.declare_named(token_name(token), token.text_range(), kind, ty))
    }

    /// Declares a local whose name the code does not write, such as a
    /// `set` accessor's `value`, at `range`.
    pub(super) fn declare_named(
        &mut self,
        name: String,
        range: TextRange,
        kind: LocalKind,
        ty: Option<TypeId>,
    ) -> LocalId {
        let earlier = self.lookup(&name);
        let local = self.body.locals.alloc(Local { name, kind, ty });
        self.map.locals.push(range);
        if let Some(earlier) = earlier {
            self.body.shadows.push((local, earlier));
        }
        self.scope = self.body.scopes.alloc(ScopeData {
            parent: Some(self.scope),
            local: Some(local),
        });
        local
    }

    /// Puts the type parameters of `list` in scope for the types lowered
    /// after it.
    pub(super) fn push_type_params(&mut self, list: Option<ast::TypeParamList>) {
        self.type_params.extend(type_param_names(list));
    }

    /// Declares the parameters of the body: an extension member's
    /// receiver first, then `params`. Their default values are lowered
    /// first, so a default reads no parameter, and only with
    /// `with_defaults`, so a parameter shared by several bodies, as an
    /// indexer's, has its default lowered once. With `check_types` the
    /// parameter types are lowered too, for a signature the item tree does
    /// not hold.
    pub(super) fn params(
        &mut self,
        receiver: Option<&ast::Param>,
        params: &[ast::Param],
        check_types: bool,
        with_defaults: bool,
    ) {
        let defaults: Vec<_> = params
            .iter()
            .map(|param| {
                let default = param.default().filter(|_| with_defaults)?;
                let range = default.syntax().text_range();
                Some(self.scoped(|this| this.expr(Some(default), range)))
            })
            .collect();
        if let Some(receiver) = receiver
            && let Some(local) = self.declare(receiver.name(), LocalKind::Param, None)
        {
            self.body.params.push(local);
            self.body.modes.push(param_mode(receiver));
            self.body.is_params.push(false);
        }
        for (param, default) in params.iter().zip(defaults) {
            let ty = if check_types {
                let ty = self.ty(param.ty());
                self.body.signature_types.push(ty);
                Some(ty)
            } else {
                None
            };
            if let Some(local) = self.declare(param.name(), LocalKind::Param, ty) {
                self.body.params.push(local);
                self.body.modes.push(param_mode(param));
                self.body.is_params.push(is_params(param));
                if let Some(default) = default {
                    self.body.defaults.push((local, default));
                    if let Some(written) = ref_default_of(param) {
                        self.record_ref_default(local, written);
                    }
                }
            }
        }
    }

    /// Records that the parameter `local` is `ref` and has a default.
    fn record_ref_default(&mut self, local: LocalId, written: RefDefaultRanges) {
        self.body.ref_defaults.push(local);
        self.map.ref_defaults.insert(local, written);
    }

    /// Declares the parameters of a lambda or a local function, with their
    /// written types; defaults are lowered first, as [`Lower::params`] does.
    fn local_params(&mut self, params: Vec<WrittenParam<'_>>) -> LocalParams {
        let mut declared = Vec::new();
        let mut modes = Vec::new();
        let mut defaults = Vec::new();
        let lowered: Vec<_> = params
            .into_iter()
            .map(|(name, ty, default, mode, written)| {
                let default = default.map(|default| {
                    let range = default.syntax().text_range();
                    self.scoped(|this| this.expr(Some(default), range))
                });
                (name, ty, default, mode, written)
            })
            .collect();
        // A parameter whose name the parser recovered from declares no
        // local, and has no mode either.
        for (name, ty, default, mode, written) in lowered {
            let ty = self.opt_ty(ty);
            if let Some(local) = self.declare(name, LocalKind::Param, ty) {
                declared.push(local);
                modes.push(mode);
                if let Some(default) = default {
                    defaults.push((local, default));
                    if let Some(written) = written {
                        self.record_ref_default(local, written);
                    }
                }
            }
        }
        LocalParams {
            params: declared,
            modes,
            defaults,
        }
    }

    /// Runs `f` and then leaves the scopes it opened.
    fn scoped<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.scope;
        let result = f(self);
        self.scope = saved;
        result
    }

    pub(super) fn function_body(
        &mut self,
        block: Option<ast::Block>,
        expr: Option<ast::ExprBody>,
    ) -> Option<ExprId> {
        if let Some(block) = block {
            let id = self.block_expr(&block);
            if let Some(brace) = block.r_brace_token() {
                self.map.ends.insert(id, brace.text_range());
            }
            return Some(id);
        }
        let expr = expr?;
        Some(self.expr(expr.expr(), expr.syntax().text_range()))
    }

    fn block_expr(&mut self, block: &ast::Block) -> ExprId {
        let stmts = self.block_stmts(block);
        self.alloc_expr(Expr::Block(stmts), block.syntax().text_range())
    }

    fn block_stmts(&mut self, block: &ast::Block) -> Vec<StmtId> {
        self.scoped(|this| block.stmts().map(|stmt| this.stmt(&stmt)).collect())
    }

    fn opt_stmt(&mut self, stmt: Option<ast::Stmt>) -> StmtId {
        match stmt {
            Some(stmt) => self.stmt(&stmt),
            None => self.alloc_stmt(Stmt::Missing),
        }
    }

    /// A statement. The locals it declares stay in scope after it; the
    /// bindings of `is` patterns in it do not (D-132).
    pub(super) fn stmt(&mut self, stmt: &ast::Stmt) -> StmtId {
        let lowered = match stmt {
            ast::Stmt::LocalDeclStmt(it) => return self.local_decl(it.local_decl()),
            ast::Stmt::DeconstructStmt(it) => {
                let init = self.scoped(|this| this.expr(it.expr(), it.syntax().text_range()));
                let kind = binding_kind(it.kw());
                let pat = match it.tuple_designation() {
                    Some(tuple) => self.tuple_designation(&tuple, kind),
                    None => self.alloc_pat(Pat::Missing),
                };
                Stmt::Deconstruct { pat, init }
            }
            ast::Stmt::LocalFunctionStmt(it) => match it.function_decl() {
                Some(function) => Stmt::Function(self.local_function(&function)),
                None => Stmt::Missing,
            },
            ast::Stmt::AttributedStmt(it) => {
                let id = self.opt_stmt(it.stmt());
                // The attributes of a local function are the statement's.
                if let Stmt::Function(function) = &mut self.body.stmts[id] {
                    function.no_return = has_no_return(it.syntax());
                }
                return id;
            }
            _ => self.scoped(|this| this.scoped_stmt(stmt)),
        };
        let id = self.alloc_stmt(lowered);
        self.map.stmts.insert(id, stmt.syntax().text_range());
        let end = match stmt {
            ast::Stmt::Block(block) => block.r_brace_token(),
            ast::Stmt::EmptyStmt(it) => it.semicolon_token(),
            _ => None,
        };
        if let Some(end) = end {
            self.map.block_ends.insert(id, end.text_range());
        }
        id
    }

    /// A statement that declares nothing after itself.
    fn scoped_stmt(&mut self, stmt: &ast::Stmt) -> Stmt {
        let range = stmt.syntax().text_range();
        match stmt {
            ast::Stmt::Block(block) => Stmt::Block(self.block_stmts(block)),
            ast::Stmt::ExprStmt(it) => Stmt::Expr(self.expr(it.expr(), range)),
            ast::Stmt::EmptyStmt(_) => Stmt::Block(Vec::new()),
            ast::Stmt::IfStmt(it) => {
                let condition = self.expr(it.condition(), range);
                let then = self.opt_stmt(it.then());
                let r#else = it.else_clause().map(|clause| self.opt_stmt(clause.stmt()));
                Stmt::If {
                    condition,
                    then,
                    r#else,
                }
            }
            ast::Stmt::WhileStmt(it) => {
                let condition = self.expr(it.condition(), range);
                let body = self.opt_stmt(it.body());
                Stmt::While { condition, body }
            }
            ast::Stmt::DoWhileStmt(it) => {
                let body = self.opt_stmt(it.body());
                let condition = self.expr(it.condition(), range);
                Stmt::DoWhile { body, condition }
            }
            ast::Stmt::ForStmt(it) => {
                let init = match it.for_init() {
                    Some(ast::ForInit::LocalDecl(decl)) => vec![self.local_decl(Some(decl))],
                    Some(ast::ForInit::ForInitExprs(exprs)) => exprs
                        .exprs()
                        .map(|expr| {
                            let range = expr.syntax().text_range();
                            let expr = self.expr(Some(expr), range);
                            self.alloc_stmt(Stmt::Expr(expr))
                        })
                        .collect(),
                    None => Vec::new(),
                };
                let condition = it.condition().map(|expr| self.expr(Some(expr), range));
                let update = it
                    .for_update()
                    .iter()
                    .flat_map(|update| update.exprs())
                    .map(|expr| self.expr(Some(expr), range))
                    .collect();
                let body = self.opt_stmt(it.body());
                Stmt::For {
                    init,
                    condition,
                    update,
                    body,
                }
            }
            ast::Stmt::ForeachStmt(it) => {
                let iterable = self.expr(it.iterable(), range);
                let pat = match it.designation() {
                    Some(designation) => self.keyword_designation(it.kw(), &designation),
                    None => self.alloc_pat(Pat::Missing),
                };
                let body = self.opt_stmt(it.body());
                Stmt::Foreach {
                    pat,
                    by_ref: it.ref_token().is_some(),
                    iterable,
                    body,
                }
            }
            ast::Stmt::BreakStmt(_) => Stmt::Break,
            ast::Stmt::ContinueStmt(_) => Stmt::Continue,
            // A `return` the parser recovered from, with neither a value nor
            // `;`, has a missing value rather than none.
            ast::Stmt::ReturnStmt(it) => match (it.expr(), it.semicolon_token()) {
                (None, Some(_)) => Stmt::Return(None),
                (expr, _) => Stmt::Return(Some(self.expr(expr, range))),
            },
            ast::Stmt::MatchStmt(it) => {
                let scrutinee = self.expr(it.scrutinee(), range);
                let arms = self.match_arms(it.match_arm_list());
                Stmt::Match { scrutinee, arms }
            }
            ast::Stmt::UnsafeStmt(it) => {
                let block = match it.block() {
                    Some(block) => {
                        let stmts = self.block_stmts(&block);
                        let id = self.alloc_stmt(Stmt::Block(stmts));
                        if let Some(brace) = block.r_brace_token() {
                            self.map.block_ends.insert(id, brace.text_range());
                        }
                        id
                    }
                    None => self.alloc_stmt(Stmt::Missing),
                };
                Stmt::Unsafe(block)
            }
            // Lowered by `stmt`.
            ast::Stmt::LocalDeclStmt(_)
            | ast::Stmt::DeconstructStmt(_)
            | ast::Stmt::LocalFunctionStmt(_)
            | ast::Stmt::AttributedStmt(_) => Stmt::Missing,
        }
    }

    /// `let x: T = e`: the initializer is lowered before the local is
    /// declared, so it cannot see it.
    fn local_decl(&mut self, decl: Option<ast::LocalDecl>) -> StmtId {
        let Some(decl) = decl else {
            return self.alloc_stmt(Stmt::Missing);
        };
        let kw = decl.kw();
        let kind = binding_kind(kw);
        let declarator = decl.variable_declarator();
        let ty = self.opt_ty(declarator.as_ref().and_then(|it| it.ty()));
        let init = declarator.as_ref().and_then(|it| it.init()).map(|init| {
            let range = init.syntax().text_range();
            self.scoped(|this| this.expr(Some(init), range))
        });
        let local = self.declare(declarator.and_then(|it| it.name()), kind, ty);
        if let Some(local) = local {
            self.record_let(kw, local);
        }
        match local {
            Some(local) => self.alloc_stmt(Stmt::Local { local, init }),
            None => match init {
                Some(init) => self.alloc_stmt(Stmt::Expr(init)),
                None => self.alloc_stmt(Stmt::Missing),
            },
        }
    }

    /// A local function: its name is in scope after it and in its own body.
    fn local_function(&mut self, function: &ast::FunctionDecl) -> LocalFunction {
        let outer = self.type_params.len();
        self.push_type_params(function.type_param_list());
        let function = self.local_function_inner(function);
        self.type_params.truncate(outer);
        function
    }

    fn local_function_inner(&mut self, function: &ast::FunctionDecl) -> LocalFunction {
        let ret = self.opt_ty(function.ret());
        let local = self.declare(function.name(), LocalKind::Function, None);
        let local = local.unwrap_or_else(|| {
            // A local function the parser recovered from still has a body
            // to lower; its name is the empty string, which no use matches.
            self.map.locals.push(function.syntax().text_range());
            self.body.locals.alloc(Local {
                name: String::new(),
                kind: LocalKind::Function,
                ty: None,
            })
        });
        let is_async = Written::of(function.modifiers()).is_async;
        let is_generic = !self.type_params.is_empty();
        let has_params = function
            .param_list()
            .iter()
            .flat_map(|list| list.params())
            .any(|param| is_params(&param));
        self.scoped(|this| {
            let params: Vec<_> = function
                .param_list()
                .iter()
                .flat_map(|list| list.params())
                .map(|param| {
                    let mode = param_mode(&param);
                    let written = ref_default_of(&param);
                    (param.name(), param.ty(), param.default(), mode, written)
                })
                .collect();
            let LocalParams {
                params,
                modes,
                defaults,
            } = this.local_params(params);
            let body = this.function_body(function.block(), function.expr_body());
            LocalFunction {
                local,
                params,
                modes,
                defaults,
                ret,
                is_async,
                has_params,
                is_generic,
                // Read from the statement around it, when it has
                // attributes.
                no_return: false,
                body,
            }
        })
    }

    fn match_arms(&mut self, list: Option<ast::MatchArmList>) -> Vec<MatchArm> {
        let Some(list) = list else {
            return Vec::new();
        };
        let mut arms = Vec::new();
        for child in list.syntax().children() {
            if let Some(arm) = ast::MatchArm::cast(child) {
                let range = arm.syntax().text_range();
                arms.push(self.arm(arm.pattern(), arm.when_clause(), |this| {
                    this.expr(arm.expr(), range)
                }));
            } else if let Some(arm) = ast::MatchBlockArm::cast(child) {
                let range = arm.syntax().text_range();
                arms.push(
                    self.arm(arm.pattern(), arm.when_clause(), |this| match arm.block() {
                        Some(block) => this.block_expr(&block),
                        None => this.alloc_expr(Expr::Missing, range),
                    }),
                );
            }
        }
        arms
    }

    /// One arm of a `match`: the bindings of its pattern are in scope in
    /// its guard and in the body that `body` lowers, and not after it.
    fn arm(
        &mut self,
        pattern: Option<ast::Pattern>,
        guard: Option<ast::WhenClause>,
        body: impl FnOnce(&mut Self) -> ExprId,
    ) -> MatchArm {
        self.scoped(|this| {
            let pat = this.opt_pattern(pattern);
            let guard = this.guard(guard);
            let body = body(this);
            MatchArm { pat, guard, body }
        })
    }

    fn guard(&mut self, clause: Option<ast::WhenClause>) -> Option<ExprId> {
        let clause = clause?;
        let range = clause.syntax().text_range();
        Some(self.expr(clause.expr(), range))
    }

    /// An expression; `range` is where a missing one would have been.
    pub(super) fn expr(&mut self, expr: Option<ast::Expr>, range: TextRange) -> ExprId {
        match expr {
            Some(expr) => self.lower_expr(&expr),
            None => self.alloc_expr(Expr::Missing, range),
        }
    }

    fn lower_expr(&mut self, expr: &ast::Expr) -> ExprId {
        let range = expr.syntax().text_range();
        let lowered = match expr {
            // The token is what makes the node a literal.
            ast::Expr::LiteralExpr(it) => it
                .value()
                .map_or(Expr::Missing, |token| Expr::Literal(literal(token))),
            ast::Expr::InterpString(it) => {
                let mut parts: Vec<InterpPart> = it
                    .interp_parts()
                    .map(|part| match part {
                        ast::InterpPart::InterpTextPart(text) => InterpPart::Text {
                            text: text.syntax().text(),
                            value: None,
                        },
                        ast::InterpPart::InterpHole(hole) => {
                            let at = hole.syntax().text_range();
                            InterpPart::Hole {
                                value: self.expr(hole.value(), at),
                                alignment: hole.alignment().map(|e| self.expr(Some(e), at)),
                                // The token holds the colon before the format.
                                format: hole.hole_format_token().map(|token| {
                                    let text = token.text();
                                    text.strip_prefix(':').unwrap_or(text).to_owned()
                                }),
                            }
                        }
                    })
                    .collect();
                let raw = it
                    .interp_start_token()
                    .is_some_and(|start| start.text().contains('`'));
                interp_values(&mut parts, raw);
                Expr::Interpolated(parts)
            }
            ast::Expr::PathExpr(it) => return self.path_expr(it.path(), range),
            ast::Expr::PredefinedTypeExpr(it) => {
                let ty = it
                    .predefined_type()
                    .and_then(|ty| ty.kind())
                    .map_or(TypeRef::Missing, |token| predefined(token.kind()));
                Expr::Type(self.body.types.alloc(ty))
            }
            ast::Expr::ThisExpr(_) => Expr::This,
            ast::Expr::ParenExpr(it) => return self.expr(it.expr(), range),
            ast::Expr::TupleExpr(it) => Expr::Tuple(
                it.tuple_elems()
                    .map(|elem| (name_ref_of(elem.name_ref()), self.expr(elem.expr(), range)))
                    .collect(),
            ),
            ast::Expr::CollectionExpr(it) => Expr::Collection(
                it.collection_elems()
                    .map(|elem| {
                        let spread = elem.dot_dot_token().is_some();
                        (spread, self.expr(elem.expr(), range))
                    })
                    .collect(),
            ),
            ast::Expr::MemberExpr(it) => {
                let receiver = self.expr(it.receiver(), range);
                let optional = it
                    .op()
                    .is_some_and(|op| op.kind() == SyntaxKind::QuestionDot);
                let args = self.generic_args(it.generic_arg_list());
                let Some(token) = it.name_ref().and_then(|name| name.ident_token()) else {
                    // `x.$name` inside a quote, or a name the parser
                    // recovered from.
                    return self.alloc_expr(Expr::Macro, range);
                };
                let member = Expr::Member {
                    receiver,
                    name: token_name(token),
                    optional,
                    args,
                };
                let id = self.alloc_expr(member, range);
                self.map.member_names.insert(id, token.text_range());
                return id;
            }
            ast::Expr::CallExpr(it) => {
                let callee = self.expr(it.callee(), range);
                let list = it.arg_list();
                let mut args = self.args(list.iter().flat_map(|list| list.args()));
                // A list the parser recovered from without its `)`, or one
                // that holds rejected text, which the parser left out so that
                // the list may look shorter than it was written, ends with a
                // missing argument, so that no check counts its arguments.
                let unclosed = list.is_none_or(|list| list.r_paren_token().is_none());
                let rejected = list.is_some_and(|list| {
                    list.syntax()
                        .children()
                        .any(|child| child.kind() == SyntaxKind::Error)
                });
                if (unclosed || rejected)
                    && !args
                        .last()
                        .is_some_and(|arg| self.body.is_missing(arg.expr))
                {
                    let end = TextRange::empty(range.end());
                    args.push(Arg {
                        name: None,
                        mode: None,
                        expr: self.alloc_expr(Expr::Missing, end),
                    });
                }
                Expr::Call { callee, args }
            }
            ast::Expr::IndexExpr(it) => {
                let base = self.expr(it.base(), range);
                let optional = it
                    .op()
                    .is_some_and(|op| op.kind() == SyntaxKind::QuestionLBracket);
                let args = self.args(it.args());
                Expr::Index {
                    base,
                    args,
                    optional,
                }
            }
            ast::Expr::PostfixExpr(it) => Expr::Postfix {
                increment: it.op().is_some_and(|op| op.kind() == SyntaxKind::PlusPlus),
                expr: self.single_place(it.expr(), range),
            },
            ast::Expr::PropagateExpr(it) => Expr::Propagate(self.expr(it.expr(), range)),
            ast::Expr::PrefixExpr(it) => {
                // The operator is what makes the node a prefix expression.
                let op = it.op().and_then(|op| unary_op(op.kind()));
                let expr = match op {
                    Some(UnaryOp::PreIncrement | UnaryOp::PreDecrement) => {
                        self.single_place(it.expr(), range)
                    }
                    _ => self.expr(it.expr(), range),
                };
                op.map_or(Expr::Missing, |op| Expr::Unary { op, expr })
            }
            ast::Expr::CastExpr(it) => Expr::Cast {
                ty: self.ty(it.ty()),
                expr: self.expr(it.expr(), range),
            },
            ast::Expr::AwaitExpr(it) => Expr::Await(self.expr(it.expr(), range)),
            ast::Expr::RangeExpr(it) => Expr::Range {
                start: it.start().map(|e| self.expr(Some(e), range)),
                end: it.end().map(|e| self.expr(Some(e), range)),
            },
            ast::Expr::MatchExpr(it) => {
                let scrutinee = self.expr(it.scrutinee(), range);
                let arms = self.match_arms(it.match_arm_list());
                Expr::Match { scrutinee, arms }
            }
            ast::Expr::WithExpr(it) => {
                let expr = self.expr(it.expr(), range);
                let inits = self.inits(it.object_initializer()).unwrap_or_default();
                Expr::With { expr, inits }
            }
            ast::Expr::BinExpr(it) => {
                let lhs = self.expr(it.lhs(), range);
                let rhs = self.expr(it.rhs(), range);
                // The operator is what makes the node a binary expression.
                match it.op().and_then(|op| binary_op(op.kind())) {
                    Some(op) => Expr::Binary { op, lhs, rhs },
                    None => Expr::Missing,
                }
            }
            ast::Expr::IsExpr(it) => {
                let expr = self.expr(it.expr(), range);
                // The bindings stay in scope to the end of the statement.
                let pat = self.opt_pattern(it.pattern());
                Expr::Is { expr, pat }
            }
            ast::Expr::AsExpr(it) => Expr::As {
                expr: self.expr(it.expr(), range),
                ty: self.ty(it.ty()),
            },
            ast::Expr::ConditionalExpr(it) => Expr::Conditional {
                condition: self.expr(it.condition(), range),
                then: self.expr(it.then(), range),
                r#else: self.expr(it.r#else(), range),
            },
            ast::Expr::AssignExpr(it) => {
                let op = it.op().and_then(|op| assign_op(op.kind()));
                let lhs = self.place(it.lhs(), range);
                let rhs = self.expr(it.rhs(), range);
                Expr::Assign { op, lhs, rhs }
            }
            ast::Expr::LambdaExpr(it) => {
                // The capture list names locals of the enclosing scope, so
                // it is lowered before the parameters.
                // A capture without a name declares nothing; the parser has
                // reported it.
                let (captures, names): (Vec<_>, Vec<_>) = it
                    .capture_list()
                    .iter()
                    .flat_map(|list| list.captures())
                    .filter_map(|capture| self.capture(&capture))
                    .unzip();
                let written = Written::of(it.modifiers());
                let ((params, defaults), body) = self.scoped(|this| {
                    let params: Vec<_> = it
                        .lambda_param()
                        .into_iter()
                        .chain(
                            it.lambda_param_list()
                                .into_iter()
                                .flat_map(|list| list.lambda_params()),
                        )
                        .map(|param| {
                            (
                                param.name(),
                                param.ty(),
                                param.default(),
                                ParamMode::In,
                                None,
                            )
                        })
                        .collect();
                    let LocalParams {
                        params, defaults, ..
                    } = this.local_params(params);
                    let params = (params, defaults);
                    let body = match it.block() {
                        Some(block) => this.block_expr(&block),
                        None => this.expr(it.expr(), range),
                    };
                    (params, body)
                });
                let lambda = Lambda {
                    params,
                    defaults,
                    captures,
                    is_async: written.is_async,
                    is_static: written.is_static,
                    body,
                };
                let id = self.alloc_expr(Expr::Lambda(lambda), range);
                for (index, at) in names.into_iter().enumerate() {
                    self.map.captures.insert((id, index), at);
                }
                return id;
            }
            ast::Expr::NewExpr(it) => Expr::New {
                ty: self.opt_ty(it.ty()),
                args: it.arg_list().map(|list| self.args(list.args())),
                inits: self.inits(it.object_initializer()),
            },
            ast::Expr::NewArrayExpr(it) => Expr::NewArray {
                ty: self.ty(it.elem()),
                size: self.expr(it.size(), range),
                stack: false,
            },
            ast::Expr::StackallocExpr(it) => Expr::NewArray {
                ty: self.ty(it.elem()),
                size: self.expr(it.size(), range),
                stack: true,
            },
            ast::Expr::DefaultExpr(it) => Expr::Default(self.opt_ty(it.ty())),
            ast::Expr::NameofExpr(it) => Expr::Nameof(self.expr(it.expr(), range)),
            ast::Expr::SizeofExpr(it) => Expr::Sizeof(self.ty(it.ty())),
            ast::Expr::QuoteExpr(_) | ast::Expr::MacroCallExpr(_) | ast::Expr::SpliceExpr(_) => {
                Expr::Macro
            }
        };
        self.alloc_expr(lowered, range)
    }

    /// A place that is not a tuple of places, as the operand of `++` and
    /// `--`: `_` alone is a discard, and parentheses around the place only
    /// group it. Type checking reports `_` anywhere but on the left of `=`
    /// (§7.11).
    fn single_place(&mut self, place: Option<ast::Expr>, range: TextRange) -> ExprId {
        match unparen(place) {
            Some(expr) if is_discard(&expr) => {
                self.alloc_expr(Expr::Discard, expr.syntax().text_range())
            }
            place => self.expr(place, range),
        }
    }

    /// The place an assignment assigns: `_` alone discards the value of `=`
    /// (§5.7), a tuple of places deconstructs it, and `_` among them
    /// discards its element (§5.5); parentheses around a place only group
    /// it. Type checking reports `_` on the left of anything but `=`.
    fn place(&mut self, place: Option<ast::Expr>, range: TextRange) -> ExprId {
        let place = unparen(place);
        let Some(ast::Expr::TupleExpr(tuple)) = place else {
            return self.single_place(place, range);
        };
        let elems = tuple
            .tuple_elems()
            .map(|elem| (name_ref_of(elem.name_ref()), self.place(elem.expr(), range)))
            .collect();
        self.alloc_expr(Expr::Tuple(elems), tuple.syntax().text_range())
    }

    /// A path whose first segment is a local in scope is that local and
    /// member accesses on it; any other path is left for
    /// [`crate::body_resolution`].
    fn path_expr(&mut self, path: Option<ast::Path>, range: TextRange) -> ExprId {
        let mut segments = Vec::new();
        let mut ranges = Vec::new();
        let mut args = Vec::new();
        for segment in path.iter().flat_map(|path| path.path_segments()) {
            let Some(token) = segment.name_ref().and_then(|name| name.ident_token()) else {
                break;
            };
            segments.push(token_name(token));
            ranges.push(token.text_range());
            args.push(self.generic_args(segment.generic_arg_list()));
        }
        let Some(first) = segments.first() else {
            return self.alloc_expr(Expr::Missing, range);
        };
        let Some(local) = self.lookup(first) else {
            let path = Path {
                segments,
                args,
                scope: self.scope,
            };
            let id = self.alloc_expr(Expr::Path(path), range);
            self.map.path_segments.insert(id, ranges);
            return id;
        };
        let start = range.start();
        let mut expr = self.alloc_expr(Expr::Local(local), ranges[0]);
        for ((name, args), at) in segments.into_iter().zip(args).zip(ranges).skip(1) {
            let member = Expr::Member {
                receiver: expr,
                name,
                optional: false,
                args,
            };
            expr = self.alloc_expr(member, TextRange::new(start, at.end()));
            self.map.member_names.insert(expr, at);
        }
        expr
    }

    fn generic_args(&mut self, list: Option<ast::GenericArgList>) -> Vec<TypeId> {
        list.iter()
            .flat_map(|list| list.types())
            .map(|ty| self.ty(Some(ty)))
            .collect()
    }

    pub(super) fn args<'a>(&mut self, args: impl Iterator<Item = ast::Arg<'a>>) -> Vec<Arg> {
        args.map(|arg| {
            let marker = arg.mode();
            let mode = marker.as_ref().and_then(|mode| match mode.kind() {
                SyntaxKind::RefKw => Some(ArgMode::Ref),
                SyntaxKind::InKw => Some(ArgMode::In),
                SyntaxKind::MoveKw => Some(ArgMode::Move),
                _ => None,
            });
            let range = arg.syntax().text_range();
            let expr = self.expr(arg.expr(), range);
            if let Some(marker) = marker {
                self.map.markers.insert(expr, marker.text_range());
            }
            Arg {
                name: name_ref_of(arg.name()),
                mode,
                expr,
            }
        })
        .collect()
    }

    fn inits(&mut self, list: Option<ast::ObjectInitializer>) -> Option<Vec<(String, ExprId)>> {
        let list = list?;
        Some(
            list.member_inits()
                .map(|init| {
                    let range = init.syntax().text_range();
                    let name_ref = init.name_ref();
                    let written = name_ref.as_ref().map(|name| InitRanges {
                        name: name.syntax().text_range(),
                        init: range,
                    });
                    let name = name_ref_of(name_ref).unwrap_or_default();
                    let value = self.expr(init.expr(), range);
                    if let Some(written) = written {
                        self.map.inits.insert(value, written);
                    }
                    (name, value)
                })
                .collect(),
        )
    }

    /// A capture, and where its name is when it names no local in scope;
    /// `None` for a capture the parser recovered from.
    fn capture(&mut self, capture: &ast::Capture) -> Option<(Capture, TextRange)> {
        let weak = capture
            .mode()
            .is_some_and(|mode| mode.kind() == SyntaxKind::WeakKw);
        if let Some(this) = capture.this_token() {
            let target = CaptureTarget::This;
            return Some((Capture { weak, target }, this.text_range()));
        }
        let token = capture.name_ref()?.ident_token()?;
        let name = token_name(token);
        let target = match self.lookup(&name) {
            Some(local) => CaptureTarget::Local(local),
            None => CaptureTarget::Unresolved(name),
        };
        Some((Capture { weak, target }, token.text_range()))
    }

    fn opt_pattern(&mut self, pattern: Option<ast::Pattern>) -> PatId {
        match pattern {
            Some(pattern) => self.pattern(&pattern),
            None => self.alloc_pat(Pat::Missing),
        }
    }

    fn pattern(&mut self, pattern: &ast::Pattern) -> PatId {
        let range = pattern.syntax().text_range();
        let lowered = match pattern {
            ast::Pattern::ConstantPattern(it) => Pat::Constant(self.expr(it.expr(), range)),
            ast::Pattern::TypePattern(it) => Pat::Type {
                ty: self.ty(it.ty()),
                binding: None,
            },
            ast::Pattern::DeclarationPattern(it) => {
                let ty = self.ty(it.ty());
                let binding = it
                    .designation()
                    .map(|designation| self.designation(&designation, LocalKind::Let));
                Pat::Type { ty, binding }
            }
            ast::Pattern::BindingPattern(it) => {
                return match it.designation() {
                    Some(designation) => self.keyword_designation(it.kw(), &designation),
                    None => self.alloc_pat(Pat::Missing),
                };
            }
            ast::Pattern::DiscardPattern(_) => Pat::Discard,
            ast::Pattern::RelationalPattern(it) => {
                let value = self.expr(it.expr(), range);
                match it.op().and_then(|op| binary_op(op.kind())) {
                    Some(op) => Pat::Relational { op, value },
                    None => Pat::Missing,
                }
            }
            ast::Pattern::NotPattern(it) => Pat::Not(self.opt_pattern(it.pattern())),
            ast::Pattern::BinPattern(it) => {
                let lhs = self.opt_pattern(it.lhs());
                let rhs = self.opt_pattern(it.rhs());
                if it.op().is_some_and(|op| op.kind() == SyntaxKind::OrKw) {
                    Pat::Or(lhs, rhs)
                } else {
                    Pat::And(lhs, rhs)
                }
            }
            ast::Pattern::ParenPattern(it) => return self.opt_pattern(it.pattern()),
            ast::Pattern::CasePattern(it) => {
                let path = self.path_expr(it.path(), range);
                let fields = self.fields(
                    it.positional_pattern()
                        .iter()
                        .flat_map(|p| p.pattern_fields()),
                );
                Pat::Case { path, fields }
            }
            ast::Pattern::PositionalPattern(it) => {
                Pat::Positional(self.fields(it.pattern_fields()))
            }
            ast::Pattern::PropertyPattern(it) => {
                let ty = self.opt_ty(it.ty());
                let fields = self.fields(it.pattern_fields());
                let binding = it
                    .designation()
                    .map(|designation| self.designation(&designation, LocalKind::Let));
                Pat::Member {
                    ty,
                    fields,
                    binding,
                }
            }
            ast::Pattern::ListPattern(it) => {
                Pat::List(it.patterns().map(|p| self.pattern(&p)).collect())
            }
            ast::Pattern::SlicePattern(it) => Pat::Slice(it.pattern().map(|p| self.pattern(&p))),
        };
        self.alloc_pat(lowered)
    }

    fn fields<'a>(
        &mut self,
        fields: impl Iterator<Item = ast::PatternField<'a>>,
    ) -> Vec<(Option<String>, PatId)> {
        fields
            .map(|field| {
                (
                    name_ref_of(field.name_ref()),
                    self.opt_pattern(field.pattern()),
                )
            })
            .collect()
    }

    /// A designation after `let` or `var` (`kw`): a single name keeps
    /// where its `let` is.
    fn keyword_designation(
        &mut self,
        kw: Option<SyntaxToken>,
        designation: &ast::Designation,
    ) -> PatId {
        let pat = self.designation(designation, binding_kind(kw));
        if let Pat::Bind(local) = self.body.pats[pat] {
            self.record_let(kw, local);
        }
        pat
    }

    /// Records `kw` as the `let` of `local` when it is one.
    fn record_let(&mut self, kw: Option<SyntaxToken>, local: LocalId) {
        if let Some(kw) = kw.filter(|kw| kw.kind() == SyntaxKind::LetKw) {
            self.map.lets.insert(local, kw.text_range());
        }
    }

    fn designation(&mut self, designation: &ast::Designation, kind: LocalKind) -> PatId {
        match designation {
            ast::Designation::NameDesignation(it) => {
                let ty = self.opt_ty(it.ty());
                match self.declare(it.name(), kind, ty) {
                    Some(local) => self.alloc_pat(Pat::Bind(local)),
                    None => self.alloc_pat(Pat::Missing),
                }
            }
            ast::Designation::TupleDesignation(it) => self.tuple_designation(it, kind),
            ast::Designation::DiscardDesignation(_) => self.alloc_pat(Pat::Discard),
        }
    }

    fn tuple_designation(&mut self, tuple: &ast::TupleDesignation, kind: LocalKind) -> PatId {
        let elems = tuple
            .designations()
            .map(|designation| (None, self.designation(&designation, kind)))
            .collect();
        self.alloc_pat(Pat::Positional(elems))
    }
}

/// `var` binds a mutable local; `let`, or no keyword, an immutable one.
fn binding_kind(kw: Option<SyntaxToken>) -> LocalKind {
    match kw.map(|kw| kw.kind()) {
        Some(SyntaxKind::VarKw) => LocalKind::Var,
        _ => LocalKind::Let,
    }
}

fn literal(token: SyntaxToken) -> Literal {
    let text = token.text().to_owned();
    match token.kind() {
        SyntaxKind::IntNumber => Literal::Int(text),
        SyntaxKind::RealNumber => Literal::Real(text),
        SyntaxKind::Char => Literal::Char(text),
        SyntaxKind::TrueKw => Literal::Bool(true),
        SyntaxKind::FalseKw => Literal::Bool(false),
        SyntaxKind::NoneKw => Literal::None,
        _ => Literal::String(text),
    }
}

fn unary_op(kind: SyntaxKind) -> Option<UnaryOp> {
    use SyntaxKind as K;
    use UnaryOp as U;
    Some(match kind {
        K::Plus => U::Plus,
        K::Minus => U::Neg,
        K::Bang => U::Not,
        K::Tilde => U::BitNot,
        K::PlusPlus => U::PreIncrement,
        K::MinusMinus => U::PreDecrement,
        K::Caret => U::FromEnd,
        _ => return None,
    })
}

fn binary_op(kind: SyntaxKind) -> Option<BinaryOp> {
    use BinaryOp as B;
    use SyntaxKind as K;
    Some(match kind {
        K::Star => B::Mul,
        K::Slash => B::Div,
        K::Percent => B::Rem,
        K::StarPercent => B::WrappingMul,
        K::Plus => B::Add,
        K::Minus => B::Sub,
        K::PlusPercent => B::WrappingAdd,
        K::MinusPercent => B::WrappingSub,
        K::Shl => B::Shl,
        K::Shr => B::Shr,
        K::UShr => B::UShr,
        K::Lt => B::Lt,
        K::Gt => B::Gt,
        K::LtEq => B::Le,
        K::GtEq => B::Ge,
        K::EqEq => B::Eq,
        K::BangEq => B::Ne,
        K::Amp => B::BitAnd,
        K::Caret => B::BitXor,
        K::Pipe => B::BitOr,
        K::AmpAmp => B::And,
        K::PipePipe => B::Or,
        K::QuestionQuestion => B::Coalesce,
        _ => return None,
    })
}

/// `expr` without the parentheses around it.
fn unparen(mut expr: Option<ast::Expr>) -> Option<ast::Expr> {
    while let Some(ast::Expr::ParenExpr(it)) = expr {
        expr = it.expr();
    }
    expr
}

/// Whether `expr` is `_` alone.
fn is_discard(expr: &ast::Expr) -> bool {
    let ast::Expr::PathExpr(it) = expr else {
        return false;
    };
    let mut segments = it.path().into_iter().flat_map(|path| path.path_segments());
    let (Some(segment), None) = (segments.next(), segments.next()) else {
        return false;
    };
    segment.generic_arg_list().is_none()
        && segment
            .name_ref()
            .and_then(|name| name.ident_token())
            .is_some_and(|token| token.text() == "_")
}

/// The operator of a compound assignment; `None` for `=`.
fn assign_op(kind: SyntaxKind) -> Option<BinaryOp> {
    use BinaryOp as B;
    use SyntaxKind as K;
    Some(match kind {
        K::PlusEq => B::Add,
        K::MinusEq => B::Sub,
        K::StarEq => B::Mul,
        K::SlashEq => B::Div,
        K::PercentEq => B::Rem,
        K::AmpEq => B::BitAnd,
        K::PipeEq => B::BitOr,
        K::CaretEq => B::BitXor,
        K::ShlEq => B::Shl,
        K::ShrEq => B::Shr,
        K::UShrEq => B::UShr,
        K::QuestionQuestionEq => B::Coalesce,
        K::PlusPercentEq => B::WrappingAdd,
        K::MinusPercentEq => B::WrappingSub,
        K::StarPercentEq => B::WrappingMul,
        _ => return None,
    })
}

/// Sets the value of each text of an interpolated string, raw or not,
/// from the text as written (§3.5); a text whose value cannot be read,
/// which the lexer reports, keeps none.
fn interp_values(parts: &mut [InterpPart], raw: bool) {
    let values: Vec<Option<String>> = if raw {
        let texts: Vec<Option<&str>> = parts
            .iter()
            .map(|part| match part {
                InterpPart::Text { text, .. } => Some(text.as_str()),
                InterpPart::Hole { .. } => None,
            })
            .collect();
        match raw_interp_text_values(&texts) {
            Some(values) => values.into_iter().map(Some).collect(),
            None => return,
        }
    } else {
        parts
            .iter()
            .filter_map(|part| match part {
                InterpPart::Text { text, .. } => Some(interp_text_value(text)),
                InterpPart::Hole { .. } => None,
            })
            .collect()
    };
    let texts = parts.iter_mut().filter_map(|part| match part {
        InterpPart::Text { value, .. } => Some(value),
        InterpPart::Hole { .. } => None,
    });
    for (slot, value) in texts.zip(values) {
        *slot = value;
    }
}

/// A parameter of a lambda or a local function as written: its name, its
/// type, its default value, its mode, and where a `ref` and a default are
/// written when it has both.
type WrittenParam<'a> = (
    Option<ast::Name<'a>>,
    Option<ast::Type<'a>>,
    Option<ast::Expr<'a>>,
    ParamMode,
    Option<RefDefaultRanges>,
);

/// Where the `ref` and the default of `param` are written, when it has both
/// and a type.
fn ref_default_of(param: &ast::Param) -> Option<RefDefaultRanges> {
    if param_mode(param) != ParamMode::Ref {
        return None;
    }
    let default = param.default()?;
    let ty = param.ty()?;
    let keyword = param
        .modifiers()
        .filter_map(|modifier| modifier.kind())
        .filter(|token| token.kind() == SyntaxKind::RefKw)
        .last()?;
    Some(RefDefaultRanges {
        keyword: keyword.text_range(),
        value: default.syntax().text_range(),
        default: TextRange::new(
            ty.syntax().text_range().end(),
            default.syntax().text_range().end(),
        ),
    })
}

/// The parameters of a lambda or a local function, as
/// `Lower::local_params` declares them.
struct LocalParams {
    /// The local of each parameter that has a name.
    params: Vec<LocalId>,
    /// The mode of each of those parameters, as written.
    modes: Vec<ParamMode>,
    /// The default value of each parameter that has one.
    defaults: Vec<(LocalId, ExprId)>,
}
