//! The bodies that a later milestone of the roadmap lowers. [`mir`] stops
//! on one with an internal error that names the milestone, and
//! [`mir_dump`] writes a line in its place.
//!
//! A body comes later for what it is, as a getter; for a type it
//! declares, as a class type among its parameters or the type of a field;
//! for the type of one of its locals or expressions; for its `this`, of a
//! generic type, as in a method of `struct B<T>` or of a struct nested in
//! it, or of a struct whose fields come later; or for a local function in
//! it that comes later, since a local function is lowered with the body it
//! is declared in; or for a struct it creates with a constructor, declared
//! or the one of a positional struct; or for an operator it applies to a
//! struct, which may declare it; or for a lambda in it, or a call that
//! inference leaves unresolved because a generic or `async` function, or
//! one with a `params` parameter, could take it, because a type is not
//! known yet, or because it calls a member of a generic extension block;
//! or for an expression or a statement that a later milestone brings, as
//! a `match`.
//! A struct type comes as late as the types of its instance fields, which
//! its layout holds, and a struct nested in a generic type comes with
//! generic code. When several milestones apply, the latest of them lowers
//! the body.
//!
//! [`mir`]: super::mir
//! [`mir_dump`]: super::mir_dump

use std::collections::{HashMap, HashSet};
use std::fmt;

use mora_hir::{
    Arg, ArgMode, BinaryOp, Body, BodyKind, BodyOwner, BodyResolution, Callee, Construct, Creation,
    Expr, ExprId, ExtensionMemberId, FnSignature, Inference, InterpPart, Item, ItemId, ItemKind,
    LibraryRow, LibraryRowId, Literal, LocalKind, ParamMode, Primitive, Resolved, Signature, Stmt,
    Target, Ty, UnaryOp, ValueKind, ValueMember, body, body_resolution, creation, enclosing_types,
    extension_signature, generic_extension_member, infer, instance_fields, instance_methods,
    is_generic_type, item_tree, local_functions, same, signature, struct_field,
};
use mora_span::{Db, Project, SourceFile};

use super::calls::{Declared, default_of};
use super::expr::constant;
use crate::eval::{ConstKey, Evaluated, const_read, const_target, const_value};

/// A milestone of the roadmap, as `M3.9`. A later milestone compares
/// greater.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Milestone {
    /// The phase, as `3` in `M3.9`.
    phase: u8,
    /// The milestone within the phase, as `9` in `M3.9`.
    number: u8,
}

impl fmt::Display for Milestone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "M{}.{}", self.phase, self.number)
    }
}

/// M2.3, shared objects and reference counts in the runtime.
const SHARED_OBJECTS: Milestone = Milestone {
    phase: 2,
    number: 3,
};
/// M2.1, classes, fields, getters and constructors.
const CLASSES: Milestone = Milestone {
    phase: 2,
    number: 1,
};
/// M2.2, positional structs.
const POSITIONAL_STRUCTS: Milestone = Milestone {
    phase: 2,
    number: 2,
};
/// M2.4, parameter modes and `this`, which checks that what a `ref`
/// argument or a `mut` method's receiver names is a mutable place.
const PARAMETER_MODES: Milestone = Milestone {
    phase: 2,
    number: 4,
};
/// M2.6, destructors and drop order.
const DESTRUCTORS: Milestone = Milestone {
    phase: 2,
    number: 6,
};
/// M2.9, spans, views and memory slices, which collect the arguments of
/// a `params` parameter into a span.
const SPANS: Milestone = Milestone {
    phase: 2,
    number: 9,
};
/// M2.10, weak references.
const WEAK_REFERENCES: Milestone = Milestone {
    phase: 2,
    number: 10,
};
/// M2.11, closures and function types.
const CLOSURES: Milestone = Milestone {
    phase: 2,
    number: 11,
};
/// M3.1, unions.
const UNIONS: Milestone = Milestone {
    phase: 3,
    number: 1,
};
/// M3.2, enums.
const ENUMS: Milestone = Milestone {
    phase: 3,
    number: 2,
};
/// M3.3, patterns and `match`.
const PATTERNS: Milestone = Milestone {
    phase: 3,
    number: 3,
};
/// M3.5, options.
const OPTIONS: Milestone = Milestone {
    phase: 3,
    number: 5,
};
/// M3.6, operators, conversions and indexers.
const OPERATORS: Milestone = Milestone {
    phase: 3,
    number: 6,
};
/// M3.7, results and `?` propagation.
const RESULTS: Milestone = Milestone {
    phase: 3,
    number: 7,
};
/// M3.9, monomorphization, which lowers generic code.
const MONOMORPHIZATION: Milestone = Milestone {
    phase: 3,
    number: 9,
};
/// M3.10, interfaces and static dispatch.
const INTERFACES: Milestone = Milestone {
    phase: 3,
    number: 10,
};
/// M3.11, dynamic interface values.
const DYNAMIC_INTERFACES: Milestone = Milestone {
    phase: 3,
    number: 11,
};
/// M3.12, tuples, collection expressions and smaller expressions.
const SMALLER_EXPRESSIONS: Milestone = Milestone {
    phase: 3,
    number: 12,
};
/// M3.13, statics.
pub(super) const STATICS: Milestone = Milestone {
    phase: 3,
    number: 13,
};
/// M4.4, macro expansion, ordering and hygiene.
const EXPANSION: Milestone = Milestone {
    phase: 4,
    number: 4,
};
/// M5.2, strings, text and formatting.
const STRINGS: Milestone = Milestone {
    phase: 5,
    number: 2,
};
/// M5.6, the enumeration protocol and `foreach`.
const ENUMERATION: Milestone = Milestone {
    phase: 5,
    number: 6,
};
/// M6.2, async lowering.
const ASYNC: Milestone = Milestone {
    phase: 6,
    number: 2,
};

/// M2.5, move checking and drop elaboration.
const MOVE_CHECKING: Milestone = Milestone {
    phase: 2,
    number: 5,
};
/// M3.16, platform capabilities and standard library layers.
const LIBRARY_LAYERS: Milestone = Milestone {
    phase: 3,
    number: 16,
};
/// M3.17, interpolation handlers.
const INTERPOLATION_HANDLERS: Milestone = Milestone {
    phase: 3,
    number: 17,
};
/// M4.2, the `Std.Meta` model.
const META_MODEL: Milestone = Milestone {
    phase: 4,
    number: 2,
};
/// M5.1, standard library internals.
const LIBRARY_INTERNALS: Milestone = Milestone {
    phase: 5,
    number: 1,
};
/// M5.3, number parsing and formatting.
const NUMBERS: Milestone = Milestone {
    phase: 5,
    number: 3,
};
/// M5.4, `List`, arrays, spans and memory.
const LISTS: Milestone = Milestone {
    phase: 5,
    number: 4,
};
/// M5.5, `Dictionary`, `HashSet`, `Queue` and `Stack`.
const DICTIONARIES: Milestone = Milestone {
    phase: 5,
    number: 5,
};
/// M5.8, console, environment, time and random.
const CONSOLE_AND_TIME: Milestone = Milestone {
    phase: 5,
    number: 8,
};
/// M5.10, JSON values, parser and writer.
const JSON: Milestone = Milestone {
    phase: 5,
    number: 10,
};
/// M5.12, the testing library and `mora test`.
const TESTING: Milestone = Milestone {
    phase: 5,
    number: 12,
};
/// M5.14, `Html`, `Url` and `Literal`.
const HTML_AND_URLS: Milestone = Milestone {
    phase: 5,
    number: 14,
};
/// M5.15, logging and tracing.
const LOGGING: Milestone = Milestone {
    phase: 5,
    number: 15,
};
/// M5.16, `Secret<T>`.
const SECRETS: Milestone = Milestone {
    phase: 5,
    number: 16,
};
/// M5.17, `Report` and `Context`.
const REPORTS: Milestone = Milestone {
    phase: 5,
    number: 17,
};
/// M6.3, the executor, tasks and cancellation.
const TASKS: Milestone = Milestone {
    phase: 6,
    number: 3,
};
/// M6.6, HTTP/1.1 connections.
const HTTP: Milestone = Milestone {
    phase: 6,
    number: 6,
};
/// M6.9, dependency injection.
const DEPENDENCY_INJECTION: Milestone = Milestone {
    phase: 6,
    number: 9,
};

/// The milestone that declares `row`, a name the standard library promises
/// and does not declare yet ([`LIBRARY`](mora_hir::LIBRARY)).
///
/// # Panics
///
/// With an internal error for no row, which only a name under `Std` has
/// while the standard library is not loaded, and for a row of a milestone
/// that names no constant here: one this milestone declares, which is
/// never external with the library loaded.
pub(super) fn library_milestone(row: Option<&LibraryRow>) -> Milestone {
    let Some(row) = row else {
        panic!("internal error: an external name with no standard library");
    };
    match row.milestone {
        (2, 5) => MOVE_CHECKING,
        (2, 6) => DESTRUCTORS,
        (2, 9) => SPANS,
        (2, 11) => CLOSURES,
        (3, 5) => OPTIONS,
        (3, 7) => RESULTS,
        (3, 10) => INTERFACES,
        (3, 16) => LIBRARY_LAYERS,
        (3, 17) => INTERPOLATION_HANDLERS,
        (4, 2) => META_MODEL,
        (5, 1) => LIBRARY_INTERNALS,
        (5, 3) => NUMBERS,
        (5, 4) => LISTS,
        (5, 5) => DICTIONARIES,
        (5, 6) => ENUMERATION,
        (5, 8) => CONSOLE_AND_TIME,
        (5, 10) => JSON,
        (5, 12) => TESTING,
        (5, 14) => HTML_AND_URLS,
        (5, 15) => LOGGING,
        (5, 16) => SECRETS,
        (5, 17) => REPORTS,
        (6, 2) => ASYNC,
        (6, 3) => TASKS,
        (6, 6) => HTTP,
        (6, 9) => DEPENDENCY_INJECTION,
        (phase, number) => panic!(
            "internal error: `{}` waits for M{phase}.{number}, which names no milestone here",
            row.path
        ),
    }
}

/// A body that is not lowered yet: what it is and the milestone of the
/// roadmap that lowers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Later {
    /// What the body is, as `a getter`.
    pub(crate) what: String,
    /// The milestone, as `M2.1`.
    pub(crate) milestone: Milestone,
}

impl Later {
    /// A body that is `what` and that `milestone` lowers.
    fn new(what: impl Into<String>, milestone: Milestone) -> Self {
        Self {
            what: what.into(),
            milestone,
        }
    }
}

/// What a body is that a later milestone lowers.
fn later(what: impl Into<String>, milestone: Milestone) -> Option<Later> {
    Some(Later::new(what, milestone))
}

/// A kind of type, or of declaration a member is in, that a later
/// milestone lowers.
#[derive(Clone, Copy)]
struct Kind {
    /// How a message names it, as `a class type`.
    what: &'static str,
    /// The milestone.
    milestone: Milestone,
}

impl Kind {
    /// A body that comes later for this kind, which `phrase` names from
    /// the name of the kind.
    fn later(self, phrase: impl FnOnce(&str) -> String) -> Option<Later> {
        later(phrase(self.what), self.milestone)
    }

    /// A body that comes later for an expression whose type is of this
    /// kind, as `an expression with a class type`.
    fn of_expression(self) -> Option<Later> {
        self.later(|what| format!("an expression with {what}"))
    }
}

/// What a milestone of the roadmap lowers.
trait Due {
    /// The milestone that lowers it.
    fn milestone(&self) -> Milestone;
}

impl Due for Later {
    fn milestone(&self) -> Milestone {
        self.milestone
    }
}

impl Due for Kind {
    fn milestone(&self) -> Milestone {
        self.milestone
    }
}

/// The one of `candidates` that the latest milestone lowers, the first of
/// them on a tie: a body is lowered once every milestone that applies to
/// it is done.
fn latest<T: Due>(candidates: impl IntoIterator<Item = Option<T>>) -> Option<T> {
    candidates.into_iter().flatten().reduce(|latest, next| {
        if next.milestone() > latest.milestone() {
            next
        } else {
            latest
        }
    })
}

/// How the rules treat a path that reads a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConstReads {
    /// The body waits for what the constant's value waits for
    /// ([`const_value`]).
    Evaluated,
    /// The read decides nothing: the caller is constant evaluation, which
    /// follows each read its scan records itself, and asking for the value
    /// of the constant being evaluated would ask for it again.
    Skipped,
}

/// The milestone that lowers the body of `owner`, `None` when this one
/// does.
pub(crate) fn lowered_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Later> {
    let defaults = defaults_later(db, project, file, owner);
    later_with(db, project, file, owner, ConstReads::Evaluated, defaults)
}

/// The milestone that lowers the body of `owner` for constant evaluation,
/// which runs it: as [`lowered_later`], except that a read of a constant
/// decides nothing, since evaluation follows each read itself, and so do
/// the default values its calls leave out, since a call it runs is
/// `MR0460` and one it holds waits with its construct. `None` when this
/// one lowers it.
pub(crate) fn evaluation_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Later> {
    later_with(db, project, file, owner, ConstReads::Skipped, None)
}

/// The milestone that lowers the body of `owner`, with constant reads
/// treated as `reads` says, and its calls that leave out a default value
/// waiting for `defaults`. A rule that looks at one expression at a time
/// is also one of [`ExprRules`], which constant evaluation asks per
/// expression.
fn later_with(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
    reads: ConstReads,
    defaults: Option<Later>,
) -> Option<Later> {
    latest([
        owner_later(db, project, file, owner),
        local_functions_later(db, project, file, owner),
        this_later(db, project, file, owner),
        body_types_later(db, project, file, owner),
        creations_later(db, project, file, owner),
        operators_later(db, project, file, owner),
        lambdas_later(db, file, owner),
        calls_later(db, project, file, owner),
        defaults,
        expressions_later(db, project, file, owner, reads),
    ])
}

/// The milestone that lowers the body of `owner` for its calls of a
/// function, a method or a local function that leave out an argument whose
/// default value waits for a later milestone: the latest of those that the
/// defaults [`omitted_defaults`] lists wait for, the first on a tie. A
/// default with a value or an error decides nothing. `None` when no call
/// waits.
fn defaults_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Later> {
    let defaults = omitted_defaults(db, project, file, owner);
    latest(
        defaults
            .into_iter()
            .map(|(project, key)| match const_value(db, project, key) {
                Evaluated::Later(later) => Some(later.clone()),
                Evaluated::Value(_) | Evaluated::Failed(_) => None,
            }),
    )
    .map(|later| {
        Later::new(
            "a call that leaves out a default that needs evaluation",
            later.milestone,
        )
    })
}

/// The default values that constant evaluation computes and that the calls
/// of the body of `owner` leave out, each with its project: the calls in
/// the order of the expressions of the body, and the defaults of each in
/// the order of its parameters. A literal default is not among them.
fn omitted_defaults(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Vec<(Project, ConstKey)> {
    let here = Declared::of(db, project, file, owner);
    here.hir
        .exprs
        .iter()
        .flat_map(|(id, _)| call_omitted_defaults(db, here, id))
        .collect()
}

/// The default values that constant evaluation computes and that `call`
/// leaves out, `call` being a call that inference checked in the body
/// `here`, in the order of the callee's parameters. The callee's body is
/// read only when the call leaves out an argument, so an edit inside it
/// puts off only the callers that take a default.
fn call_omitted_defaults(
    db: &dyn Db,
    here: Declared<'_>,
    call: ExprId,
) -> Vec<(Project, ConstKey)> {
    let (hir, inference) = (here.hir, here.inference);
    let (Some(callee), Some(bound)) = (inference.callee(call), inference.arguments(call)) else {
        return Vec::new();
    };
    let local = |local| {
        hir.stmts.iter().find_map(|(_, stmt)| match stmt {
            Stmt::Function(function) if function.local == local => Some(function),
            _ => None,
        })
    };
    let count = match callee {
        Callee::Item(item) => signature(db, item).as_function().map(|f| f.params.len()),
        Callee::Local(id) => local(id).map(|function| function.params.len()),
        Callee::Extension(member) => Some(extension_signature(db, member).params.len()),
    };
    let omitted: Vec<usize> = (0..count.unwrap_or_default())
        .filter(|index| !bound.contains(index))
        .collect();
    if omitted.is_empty() {
        return Vec::new();
    }
    // The body that declares the defaults, and the callee's parameters
    // and their defaults.
    let (declared, params, defaults) = match callee {
        Callee::Item(item) => {
            let declared = Declared::of(db, item.project, item.file, BodyOwner::Item(item.item));
            (
                declared,
                declared.hir.params.as_slice(),
                declared.hir.defaults.as_slice(),
            )
        }
        // The receiver comes before the parameters a call binds.
        Callee::Extension(member) => {
            let declared = Declared::of(db, member.project, member.file, member.owner());
            let params = declared.hir.params.as_slice();
            let receivers = params.len().saturating_sub(count.unwrap_or_default());
            (
                declared,
                &params[receivers..],
                declared.hir.defaults.as_slice(),
            )
        }
        // A local function the body does not declare has no parameter, so
        // the call left none out and returned above.
        Callee::Local(id) => local(id).map_or((here, &[][..], &[][..]), |function| {
            (
                here,
                function.params.as_slice(),
                function.defaults.as_slice(),
            )
        }),
    };
    omitted
        .iter()
        .filter_map(|&index| params.get(index))
        .filter_map(|&param| default_of(param, defaults))
        .filter(|&default| constant(declared.hir, declared.inference, default).is_none())
        .map(|default| (declared.project, declared.default_key(default)))
        .collect()
}

/// The milestone that lowers the expressions `exprs` of the body of
/// `owner`, the latest of them, by the rules of [`ExprRules`]. `None` when
/// this one lowers them all.
pub(crate) fn exprs_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
    exprs: &[ExprId],
) -> Option<Later> {
    let mut rules = ExprRules::new(db, project, file, owner);
    latest(exprs.iter().map(|&id| rules.later(id)))
}

/// The rules that look at one expression of a body at a time: those of
/// [`expressions_later`], and the constructor calls, the operators on
/// structs, the calls without a callee and the types of expressions that
/// [`creations_later`], [`operators_later`], [`calls_later`] and
/// [`body_types_later`] count. A creation also waits for the type it
/// creates ([`ExprRules::creation_type_later`]), so a scan that stops at
/// the constructs that wait stops there too. A read of a constant decides
/// nothing, as for [`evaluation_later`]: their user is constant evaluation.
pub(crate) struct ExprRules<'a> {
    /// The database.
    db: &'a dyn Db,
    /// The body.
    hir: &'a Body,
    /// Its types and records.
    inference: &'a Inference,
    /// What its paths name.
    resolution: &'a BodyResolution,
    /// How its expressions are used.
    uses: Uses,
    /// The walk over the types of its expressions, which looks into each
    /// struct once.
    walk: TypeWalk<'a>,
}

impl<'a> ExprRules<'a> {
    /// The rules for the body of `owner`, in `file` of `project`.
    pub(crate) fn new(
        db: &'a dyn Db,
        project: Project,
        file: SourceFile,
        owner: BodyOwner,
    ) -> Self {
        let hir = body(db, file, owner);
        let inference = infer(db, project, file, owner);
        let resolution = body_resolution(db, project, file, owner);
        let uses = Uses::of(db, project, file, owner, hir, inference);
        Self {
            db,
            hir,
            inference,
            resolution,
            uses,
            walk: TypeWalk::new(db),
        }
    }

    /// The milestone that lowers the expression `id`, `None` when this one
    /// does: that of the construct it is ([`ExprRules::construct_later`]),
    /// or that of its type, unless that type was looked into before.
    pub(crate) fn later(&mut self, id: ExprId) -> Option<Later> {
        let ty = self
            .inference
            .expr(id)
            .and_then(|ty| self.walk.later(ty)?.of_expression());
        latest([self.construct_later(id), ty])
    }

    /// The milestone that lowers the construct the expression `id` is, as a
    /// constructor call, `with`, `match`, `is`, a call of a generic function
    /// or a creation of a type a later milestone lowers
    /// ([`ExprRules::creation_type_later`]); `None` when this one lowers it.
    /// The type of any other expression decides nothing here.
    pub(crate) fn construct_later(&self, id: ExprId) -> Option<Later> {
        let (db, hir, inference, resolution) = (self.db, self.hir, self.inference, self.resolution);
        let expr = &hir.exprs[id];
        latest([
            expression_later(
                db,
                hir,
                inference,
                resolution,
                &self.uses,
                ConstReads::Skipped,
                id,
                expr,
            ),
            creation_later(db, inference, id, expr),
            operator_on_struct(inference, expr).then(operator_later),
            unresolved_call_later(db, hir, inference, resolution, id, expr),
            self.creation_type_later(id),
        ])
    }

    /// The milestone that lowers what the expression `id` creates, when it
    /// is a creation: for `new` in any form, that of the created type, by
    /// the rule of the types of expressions; for a call of a union case,
    /// which inference does not type yet, that of the case it calls. `None`
    /// for any other expression, and for what this milestone lowers.
    fn creation_type_later(&self, id: ExprId) -> Option<Later> {
        match &self.hir.exprs[id] {
            Expr::New { .. } => {
                let ty = self.inference.expr(id)?;
                types_later(self.db, [ty])?.of_expression()
            }
            Expr::Call { callee, .. }
                if self
                    .resolution
                    .value_member(self.db, *callee)
                    .is_some_and(|member| member.kind == ValueKind::UnionCase) =>
            {
                self.construct_later(*callee)
            }
            _ => None,
        }
    }
}

/// The milestone that lowers the body of `owner` for an expression or a
/// statement that a later milestone brings. Statics bring a static member
/// named through a value, error `MR0155` then, or through its type or its
/// bare name, and a static declared in a namespace; enums bring an enum
/// member and unions a union case; classes bring getters; closures bring a
/// function used as a value; the standard library brings its own values,
/// the members of built-in types and of their values, and a call of its own
/// with an argument mode; generic code brings members of a generic
/// extension block, which a struct does not declare and inference does not
/// find. Options bring `?.`, `??`,
/// `none` and a call that converts a value to an option type, operators an
/// index of a number or a tuple and an element passed by `ref` or as a
/// `mut` receiver, dynamic interface values `as` and shared objects an
/// array creation; a constant comes when its value does. Positional
/// structs bring `with`, patterns `match` and `is`, results `?`, strings
/// an index of a string (`MR0130`) and the ordering of strings, interfaces
/// the ordering of structs, both through `IComparable<T>` (§8.5), and `==`
/// and `!=` that call the `Equals` of `IEquatable<T>` a struct declares
/// ([`calls_declared_equals`]), enumeration `foreach`, expansion a quote,
/// a splice or a macro call, and async
/// lowering `await`. Parameter modes bring a `ref` argument, and the
/// receiver of a `mut` method or of an extension member that takes it by
/// `ref`, that is not a place, which they report (§10.3). The smaller
/// expressions bring the rest: an element of a tuple read by name, a
/// comparison of two tuples of one shape whose element types differ, which
/// inference leaves to the rules of tuples (§5.5), a collection expression,
/// a range, an index from the end, `nameof`, `sizeof`, `default` and a
/// deconstruction, declared or assigned. On a tie the expressions name it
/// before the statements, each in the order of the arena; `None` when there
/// is none.
fn expressions_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
    reads: ConstReads,
) -> Option<Later> {
    let hir = body(db, file, owner);
    let inference = infer(db, project, file, owner);
    let resolution = body_resolution(db, project, file, owner);
    let uses = Uses::of(db, project, file, owner, hir, inference);
    let exprs = hir
        .exprs
        .iter()
        .map(|(id, expr)| expression_later(db, hir, inference, resolution, &uses, reads, id, expr));
    let stmts = hir.stmts.iter().map(|(_, stmt)| match stmt {
        Stmt::Match { .. } => later("a `match`", PATTERNS),
        Stmt::Deconstruct { .. } => later("a deconstruction", SMALLER_EXPRESSIONS),
        Stmt::Foreach { .. } => later("`foreach`", ENUMERATION),
        // This milestone lowers these.
        Stmt::Expr(_)
        | Stmt::Local { .. }
        | Stmt::Block(_)
        | Stmt::If { .. }
        | Stmt::While { .. }
        | Stmt::DoWhile { .. }
        | Stmt::For { .. }
        | Stmt::Break
        | Stmt::Continue
        | Stmt::Return(_)
        | Stmt::Unsafe(_) => None,
        // A local function is a body of its own; `local_functions_later`
        // decides when the body around it waits for it. A missing
        // statement is only in a body with a syntax error, which is never
        // lowered.
        Stmt::Function(_) | Stmt::Missing => None,
    });
    latest(exprs.chain(stmts))
}

/// What `expr`, the expression `id` of the body `hir`, is and the
/// milestone that lowers it, by the rules [`expressions_later`] states,
/// with constant reads treated as `reads` says; `None` when this one does.
#[expect(
    clippy::too_many_arguments,
    reason = "what the body's queries give, shared by every rule"
)]
fn expression_later(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    resolution: &BodyResolution,
    uses: &Uses,
    reads: ConstReads,
    id: ExprId,
    expr: &Expr,
) -> Option<Later> {
    let (what, milestone) = match expr {
        // Error `MR0155` from statics on.
        _ if static_through_value(db, hir, inference, uses, id) => {
            ("a static member named through a value", STATICS)
        }
        _ if let Some(found) = named_value_later(db, resolution, reads, uses, id) => found,
        _ if names_getter(db, hir, inference, resolution, id) => ("a getter", CLASSES),
        _ if uses.function_value(db, hir, inference, resolution, id) => {
            ("a function used as a value", CLOSURES)
        }
        _ if let Some(found) = uses.library_value(hir, inference, resolution, id) => found,
        // A member that inference found in an extension block lowers as a
        // call of it, whatever its receiver, before the rows of tuples and
        // of built-in types; the read of a getter that takes its receiver
        // by `ref` needs a place, as a call does (below).
        Expr::Member { .. } if uses.extensions.contains(&id) => {
            match extension_ref_receiver(db, hir, inference, id, id) {
                Some(receiver) if !is_place(db, hir, inference, resolution, receiver) => {
                    (EXTENSION_NOT_A_PLACE, PARAMETER_MODES)
                }
                _ => return None,
            }
        }
        // A member a struct does not declare and inference did not find
        // is one of a generic block, which is not looked up; so is a member
        // of a value of a built-in type that a generic block declares.
        Expr::Member { .. }
            if undeclared_member(db, hir, inference, id) || uses.generic_members.contains(&id) =>
        {
            ("a generic extension member", MONOMORPHIZATION)
        }
        // The members of a built-in type, and of its values, are declared
        // with what §15 puts them in.
        Expr::Type(ty) => (
            "a member of a built-in type",
            built_in_members(&resolution.written(*ty)),
        ),
        Expr::Member { receiver, name, .. }
            if let Some(ty @ (Ty::Primitive(_) | Ty::String)) = inference.expr(*receiver) =>
        {
            built_in_member(ty, name)
        }
        Expr::NewArray { .. } => ("an array creation", SHARED_OBJECTS),
        Expr::With { .. } => ("`with`", POSITIONAL_STRUCTS),
        // Inference types no member of a tuple yet.
        Expr::Member { receiver, .. }
            if matches!(inference.expr(*receiver), Some(Ty::Tuple(_))) =>
        {
            ("an element of a tuple", SMALLER_EXPRESSIONS)
        }
        Expr::Member { optional: true, .. } | Expr::Index { optional: true, .. } => {
            ("`?.`", OPTIONS)
        }
        Expr::Binary {
            op: BinaryOp::Coalesce,
            ..
        }
        | Expr::Assign {
            op: Some(BinaryOp::Coalesce),
            ..
        } => ("`??`", OPTIONS),
        Expr::Literal(Literal::None) => ("`none`", OPTIONS),
        // An interpolated string lowered to calls of `Formatter` (§7.13)
        // writes neither a format nor an alignment yet, and only the types
        // an overload of `Write` takes; a hole that never returns is done
        // before any of them.
        Expr::Interpolated(parts) if let Some(interpolation) = inference.interpolation(id) => {
            let holes = parts.iter().filter_map(|part| match part {
                InterpPart::Hole {
                    value,
                    alignment,
                    format,
                } => Some((*value, alignment.is_some() || format.is_some())),
                InterpPart::Text { .. } => None,
            });
            let holes: Vec<_> = holes.zip(&interpolation.holes).collect();
            if holes.iter().any(|&((_, formatted), _)| formatted) {
                ("a hole with an alignment or a format", STRINGS)
            } else if holes.iter().any(|&((value, _), writer)| {
                writer.is_none() && inference.expr(value) != Some(&Ty::Never)
            }) {
                ("a hole of a type no `Formatter.Write` takes", INTERFACES)
            } else {
                return None;
            }
        }
        Expr::Index { base, .. } if inference.expr(*base) == Some(&Ty::String) => {
            ("an index of a string", STRINGS)
        }
        // A number or a tuple has no indexer; indexers come with
        // operators, which report it.
        Expr::Index { base, .. }
            if matches!(inference.expr(*base), Some(Ty::Primitive(_) | Ty::Tuple(_))) =>
        {
            ("an index", OPERATORS)
        }
        Expr::Assign { op: None, lhs, .. } if matches!(hir.exprs[*lhs], Expr::Tuple(_)) => {
            ("a deconstruction", SMALLER_EXPRESSIONS)
        }
        Expr::Binary { op, lhs, rhs } if op.is_ordering() => {
            let operand = |ty: fn(&Ty) -> bool| {
                [lhs, rhs]
                    .iter()
                    .any(|operand| inference.expr(**operand).is_some_and(ty))
            };
            if operand(|ty| *ty == Ty::String) {
                ("an ordering of strings", STRINGS)
            } else if operand(|ty| matches!(ty, Ty::Struct(_))) {
                ("an ordering of structs", INTERFACES)
            } else {
                return None;
            }
        }
        // Before a declared `Equals`, which comes earlier: tuples of
        // different types that hold one wait for this one.
        Expr::Binary {
            op: BinaryOp::Eq | BinaryOp::Ne,
            lhs,
            rhs,
        } if inference.expr(id).is_none()
            && [lhs, rhs]
                .iter()
                .all(|operand| matches!(inference.expr(**operand), Some(Ty::Tuple(_)))) =>
        {
            (
                "a comparison of tuples of different types",
                SMALLER_EXPRESSIONS,
            )
        }
        // `==` and `!=` call the `Equals` a struct declares (§6.9), which
        // comes with static dispatch, in constant evaluation too.
        Expr::Binary {
            op: BinaryOp::Eq | BinaryOp::Ne,
            lhs,
            rhs,
        } if [lhs, rhs].iter().any(|operand| {
            inference
                .expr(**operand)
                .is_some_and(|ty| calls_declared_equals(db, ty))
        }) =>
        {
            ("a comparison that calls a declared `Equals`", INTERFACES)
        }
        // Before the parameter modes, which come earlier: a call that
        // also borrows a value that is not a place waits for this one.
        Expr::Call { callee, args } if borrows_element(db, hir, inference, id, *callee, args) => (
            "a `ref` argument or a `mut` receiver that is an element",
            OPERATORS,
        ),
        // Before the parameter modes too: a call that also has a `ref`
        // argument that is not a place waits for options.
        Expr::Call { .. } if converts_to_option(db, inference, id) => {
            ("a conversion to an option type", OPTIONS)
        }
        Expr::Call { args, .. }
            if args.iter().any(|arg| {
                arg.mode == Some(ArgMode::Ref)
                    && !is_place(db, hir, inference, resolution, arg.expr)
            }) =>
        {
            ("a `ref` argument that is not a place", PARAMETER_MODES)
        }
        Expr::Call { callee, .. }
            if mut_receiver(db, hir, inference, id, *callee)
                .is_some_and(|receiver| !is_place(db, hir, inference, resolution, receiver)) =>
        {
            (
                "a `mut` method called on a value that is not a place",
                PARAMETER_MODES,
            )
        }
        Expr::Call { callee, .. }
            if extension_ref_receiver(db, hir, inference, id, *callee)
                .is_some_and(|receiver| !is_place(db, hir, inference, resolution, receiver)) =>
        {
            (EXTENSION_NOT_A_PLACE, PARAMETER_MODES)
        }
        Expr::Await(_) => ("`await`", ASYNC),
        Expr::As { .. } => ("`as`", DYNAMIC_INTERFACES),
        Expr::Macro => ("a quote, a splice or a macro call", EXPANSION),
        Expr::Match { .. } => ("a `match`", PATTERNS),
        Expr::Is { .. } => ("an `is` test", PATTERNS),
        Expr::Propagate(_) => ("`?`", RESULTS),
        Expr::Collection(_) => ("a collection expression", SMALLER_EXPRESSIONS),
        Expr::Range { .. } => ("a range", SMALLER_EXPRESSIONS),
        Expr::Unary {
            op: UnaryOp::FromEnd,
            ..
        } => ("an index from the end", SMALLER_EXPRESSIONS),
        Expr::Nameof(_) => ("`nameof`", SMALLER_EXPRESSIONS),
        Expr::Sizeof(_) => ("`sizeof`", SMALLER_EXPRESSIONS),
        Expr::Default(_) => ("`default`", SMALLER_EXPRESSIONS),
        // This milestone lowers these, in the forms the rows above let
        // through. A discard is the place of an assignment, and a block
        // the body of a function or a local function.
        Expr::Literal(_)
        | Expr::Interpolated(_)
        | Expr::Local(_)
        | Expr::Path(_)
        | Expr::This
        | Expr::Tuple(_)
        | Expr::Discard
        | Expr::Member { .. }
        | Expr::Call { .. }
        | Expr::Unary { .. }
        | Expr::Postfix { .. }
        | Expr::Binary { .. }
        | Expr::Assign { .. }
        | Expr::Cast { .. }
        | Expr::Conditional { .. }
        | Expr::Block(_) => return None,
        // Other rules decide these: a lambda comes with closures
        // (`lambdas_later`); a creation with `new` with its constructor
        // (`creations_later`) and with the type it creates
        // (`body_types_later`, and `ExprRules::creation_type_later` for
        // constant evaluation); an index of a struct with operators
        // (`operators_later`), and of an array or any other type a later
        // milestone brings with that type (`body_types_later`). A missing
        // expression is only in a body with a syntax error, which is never
        // lowered.
        Expr::Lambda(_) | Expr::New { .. } | Expr::Index { .. } | Expr::Missing => return None,
    };
    later(what, milestone)
}

/// Whether `expr` names a place, by its shape: a local, `this`, a path,
/// an element, or a field of a place (§7.11), but not a constant, the read
/// of an extension getter, or a field of either, which is a value. What a
/// path or a member names that is not a place otherwise, as a struct's
/// getter, comes later for what it is. Lowering has no place for an
/// element yet, so a borrow of one comes later too ([`borrows_element`]).
fn is_place(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    resolution: &BodyResolution,
    expr: ExprId,
) -> bool {
    !member_chain(hir, expr).any(|part| {
        const_read(db, resolution, part).is_some()
            || matches!(inference.callee(part), Some(Callee::Extension(_)))
    }) && matches!(
        member_root(hir, expr),
        // `borrows_element` holds every element back until M3.6, so
        // `Index` decides nothing yet.
        Expr::Local(_) | Expr::This | Expr::Path(_) | Expr::Index { .. }
    )
}

/// Whether `expr` is an element or a field of one, by its shape.
fn is_element(hir: &Body, expr: ExprId) -> bool {
    matches!(member_root(hir, expr), Expr::Index { .. })
}

/// The expression a chain of members starts from, as `xs[0]` in
/// `xs[0].P.X`, or `expr` itself when it is not a member.
fn member_root(hir: &Body, expr: ExprId) -> &Expr {
    let root = member_chain(hir, expr).last().unwrap_or(expr);
    &hir.exprs[root]
}

/// `expr` and, while the last one is a member, its receiver: `xs[0].P.X`,
/// `xs[0].P` and `xs[0]` for `xs[0].P.X`, the root of the chain last.
fn member_chain(hir: &Body, expr: ExprId) -> impl Iterator<Item = ExprId> + '_ {
    std::iter::successors(Some(expr), |&part| match hir.exprs[part] {
        Expr::Member { receiver, .. } => Some(receiver),
        _ => None,
    })
}

/// The receiver, as `p` in `p.Inc()`, when the call `call` of `callee`
/// calls a `mut` method through a member: such a method takes its
/// receiver by `ref`.
fn mut_receiver(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    call: ExprId,
    callee: ExprId,
) -> Option<ExprId> {
    let Expr::Member { receiver, .. } = hir.exprs[callee] else {
        return None;
    };
    let Some(Callee::Item(item)) = inference.callee(call) else {
        return None;
    };
    signature(db, item)
        .as_function()
        .is_some_and(|function| function.receiver == Some(ParamMode::Ref))
        .then_some(receiver)
}

/// The receiver, as `p` in `p.Shift()`, when the call `call` of `callee`
/// calls an extension member, or reads an extension getter, whose block
/// takes its receiver by `ref` (§6.9). For a getter, `call` and `callee`
/// are the member access.
fn extension_ref_receiver(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    call: ExprId,
    callee: ExprId,
) -> Option<ExprId> {
    let Expr::Member { receiver, .. } = hir.exprs[callee] else {
        return None;
    };
    let Some(Callee::Extension(member)) = inference.callee(call) else {
        return None;
    };
    (extension_signature(db, member).receiver == Some(ParamMode::Ref)).then_some(receiver)
}

/// What the row of an extension member with a `ref` receiver that is not a
/// place says.
const EXTENSION_NOT_A_PLACE: &str =
    "an extension member with a `ref` receiver called on a value that is not a place";

/// Whether the call `call` passes a value to a parameter whose type holds
/// an option type, as `string?` or `(int, int?)`: an argument of another
/// type, or a default the call leaves out, converts to the option type,
/// which comes with options. An argument that has the option type already
/// puts the body there by its own type, so only the parameter decides. A
/// local function with such a parameter waits for options already, and so
/// does the body that declares it.
fn converts_to_option(db: &dyn Db, inference: &Inference, call: ExprId) -> bool {
    let function = match inference.callee(call) {
        Some(Callee::Item(item)) => signature(db, item).as_function(),
        Some(Callee::Extension(member)) => Some(extension_signature(db, member)),
        Some(Callee::Local(_)) | None => None,
    };
    function.is_some_and(|function| function.params.iter().any(|param| holds_option(&param.ty)))
}

/// Whether `ty` is an option type or a tuple that holds one.
fn holds_option(ty: &Ty) -> bool {
    let mut stack = vec![ty];
    while let Some(ty) = stack.pop() {
        match ty {
            Ty::Unsupported(ty) if ty.construct == Construct::Optional => return true,
            Ty::Tuple(elems) => stack.extend(elems.iter().map(|elem| &elem.ty)),
            _ => {}
        }
    }
    false
}

/// Whether the call `call` of `callee` with `args` borrows an element or
/// a field of one by `ref`, as an argument or as the receiver of a `mut`
/// method or of an extension member that takes it by `ref`. An element
/// is a place (§7.11), but MIR has no place for one until indexers and
/// their elements are lowered, with operators.
fn borrows_element(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    call: ExprId,
    callee: ExprId,
    args: &[Arg],
) -> bool {
    args.iter()
        .any(|arg| arg.mode == Some(ArgMode::Ref) && is_element(hir, arg.expr))
        || mut_receiver(db, hir, inference, call, callee)
            .or_else(|| extension_ref_receiver(db, hir, inference, call, callee))
            .is_some_and(|receiver| is_element(hir, receiver))
}

/// What the path `expr` names, as `a union case`, and the milestone that
/// lowers it, when it names a value that comes later: a constant, declared
/// in a namespace or in a type, comes when its value does
/// ([`const_value`]), unless `reads` skips constants or the constant is
/// named by `nameof`, which never reads it; through its type or by its
/// bare name, a static field
/// or a static getter comes with statics, and so does a static declared in
/// a namespace; an enum member and a union case come with their kinds of
/// type.
fn named_value_later(
    db: &dyn Db,
    resolution: &BodyResolution,
    reads: ConstReads,
    uses: &Uses,
    expr: ExprId,
) -> Option<(&'static str, Milestone)> {
    let target = &resolution.paths.get(&expr)?.target;
    if let Some((project, key)) = const_target(db, target) {
        if reads == ConstReads::Skipped || uses.named.contains(&expr) {
            return None;
        }
        return match const_value(db, project, key) {
            Evaluated::Later(later) => Some(("a constant", later.milestone)),
            Evaluated::Value(_) | Evaluated::Failed(_) => None,
        };
    }
    match target {
        Target::Value(value) => {
            let member = value.member(db)?;
            match member.kind {
                ValueKind::Field | ValueKind::Getter if member.is_static => {
                    Some(("a static member", STATICS))
                }
                ValueKind::Field | ValueKind::Getter | ValueKind::Const => None,
                ValueKind::EnumMember => Some(("an enum member", ENUMS)),
                ValueKind::UnionCase => Some(("a union case", UNIONS)),
            }
        }
        Target::Item(Resolved::Item(item)) => {
            let data = item_tree(db, item.file).item(item.item);
            // Constants returned above, so a field at namespace level here is
            // a static.
            (data.kind == ItemKind::Field).then_some(("a static", STATICS))
        }
        _ => None,
    }
}

/// How the expressions of a body are used, for the rules of
/// [`expressions_later`] that depend on it.
struct Uses {
    /// The callees of calls, each with whether inference resolved the call
    /// to a static function, `None` when it did not resolve it.
    callees: HashMap<ExprId, Option<bool>>,
    /// The receivers of members.
    receivers: HashSet<ExprId>,
    /// The member accesses that name an extension member: a getter they
    /// read, a method their call calls, or the members their call could
    /// call, which leave it unchecked ([`Inference::unchecked_extensions`]).
    extensions: HashSet<ExprId>,
    /// The operands of `nameof` and the receivers they are members of,
    /// which are named, never evaluated.
    named: HashSet<ExprId>,
    /// The members of values of built-in types that a generic extension
    /// block the body sees declares, which the lookup does not find until
    /// generics.
    generic_members: HashSet<ExprId>,
}

impl Uses {
    /// The uses in the body `hir` of `owner`, in `file` of `project`.
    fn of(
        db: &dyn Db,
        project: Project,
        file: SourceFile,
        owner: BodyOwner,
        hir: &Body,
        inference: &Inference,
    ) -> Self {
        let mut callees = HashMap::new();
        let mut receivers = HashSet::new();
        let mut named = HashSet::new();
        let mut extensions = HashSet::new();
        let mut generic_members = HashSet::new();
        for (id, expr) in hir.exprs.iter() {
            if let Some(Callee::Extension(_)) = inference.callee(id) {
                extensions.insert(match expr {
                    Expr::Call { callee, .. } => *callee,
                    _ => id,
                });
            }
            if let Expr::Call { callee, .. } = expr
                && !inference.unchecked_extensions(id).is_empty()
            {
                extensions.insert(*callee);
            }
            match expr {
                Expr::Call { callee, args } => {
                    // An argument without a type, as one that holds a `new`
                    // left for statics by a static overload of the name
                    // (D-152), leaves the call to the name, as an
                    // unresolved call is (D-137).
                    let untyped = args.iter().any(|arg| inference.expr(arg.expr).is_none());
                    let resolved = match inference.callee(id) {
                        _ if untyped => None,
                        Some(Callee::Item(item)) => {
                            Some(item_tree(db, item.file).item(item.item).is_static)
                        }
                        Some(Callee::Local(_) | Callee::Extension(_)) => Some(false),
                        None => None,
                    };
                    callees.insert(*callee, resolved);
                }
                Expr::Member { receiver, name, .. } => {
                    receivers.insert(*receiver);
                    if matches!(
                        inference.expr(*receiver),
                        Some(Ty::Primitive(_) | Ty::String)
                    ) && inference.callee(id).is_none()
                        && generic_extension_member(db, project, file, owner, name)
                    {
                        generic_members.insert(id);
                    }
                }
                Expr::Nameof(operand) => named.extend(member_chain(hir, *operand)),
                _ => {}
            }
        }
        Self {
            callees,
            receivers,
            extensions,
            named,
            generic_members,
        }
    }

    /// Whether `expr` is a function used as a value, not called: a path to
    /// a function, a method of a struct value, or a local function.
    fn function_value(
        &self,
        db: &dyn Db,
        hir: &Body,
        inference: &Inference,
        resolution: &BodyResolution,
        expr: ExprId,
    ) -> bool {
        if self.callees.contains_key(&expr) {
            return false;
        }
        let names_functions = resolution
            .paths
            .get(&expr)
            .is_some_and(|path| matches!(path.target, Target::Item(Resolved::Functions(_))));
        let method = struct_member(hir, inference, expr).is_some_and(|(ty, name)| {
            declarations(db, ty, name).any(|declaration| {
                matches!(declaration, Declaration::Item(item) if item.kind == ItemKind::Function)
            })
        });
        let local = matches!(hir.exprs[expr], Expr::Local(local)
            if hir.locals[local].kind == LocalKind::Function);
        names_functions || method || local
    }

    /// What `expr` is when it is something of the standard library that it
    /// does not declare yet, and the milestone of the row it waits for
    /// ([`library_milestone`]): a call of one of its functions, wherever it
    /// stands, or a path into it, or a member of one, that is neither called
    /// nor the receiver of a member, which the call or the member around it
    /// names. A call that never returns is none, since it has no value.
    fn library_value(
        &self,
        hir: &Body,
        inference: &Inference,
        resolution: &BodyResolution,
        expr: ExprId,
    ) -> Option<(&'static str, Milestone)> {
        let row = library_row_of(hir, resolution, expr)?;
        // A value that never exists is never used.
        if inference.expr(expr) == Some(&Ty::Never) {
            return None;
        }
        let what = match hir.exprs[expr] {
            Expr::Call { .. } => "a call of the standard library",
            _ if self.callees.contains_key(&expr) || self.receivers.contains(&expr) => {
                return None;
            }
            _ => "a value of the standard library",
        };
        Some((what, library_milestone(row)))
    }
}

/// Whether `expr` is a member of a struct value whose name is a static
/// member of the struct, a method, a field, a getter or a constant, which
/// is named through the type (`MR0155`, D-152).
fn static_through_value(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    uses: &Uses,
    expr: ExprId,
) -> bool {
    struct_member(hir, inference, expr).is_some_and(|(ty, name)| {
        // The callee of a call inference resolved names what it calls,
        // whatever overloads share its name.
        if let Some(&Some(is_static)) = uses.callees.get(&expr) {
            return is_static;
        }
        declarations(db, ty, name).any(|declaration| match declaration {
            Declaration::Item(item) => item.kind == ItemKind::Function && item.is_static,
            Declaration::Value(value) => value.is_static,
        })
    })
}

/// Whether `expr` reads or calls a getter of a struct: a name or a path
/// that names one, as `G` in a method or `S.K`, or a member of a struct
/// value that names one, as `s.G`.
fn names_getter(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    resolution: &BodyResolution,
    expr: ExprId,
) -> bool {
    let getter = |member: &ValueMember| member.kind == ValueKind::Getter;
    resolution.value_member(db, expr).is_some_and(getter)
        || struct_member(hir, inference, expr).is_some_and(|(ty, name)| {
            declarations(db, ty, name).any(
                |declaration| matches!(declaration, Declaration::Value(value) if getter(value)),
            )
        })
}

/// A declaration of a struct, found by its name.
#[derive(Clone, Copy)]
enum Declaration<'a> {
    /// A nested type or a function, among the struct's `members`.
    Item(&'a Item),
    /// A field, a getter or a constant, among the struct's `values`.
    Value(&'a ValueMember),
}

/// The declarations named `name` of the struct `ty`: its nested types and
/// functions, then its value members, each in the order of the text.
fn declarations<'a>(
    db: &'a dyn Db,
    ty: ItemId,
    name: &'a str,
) -> impl Iterator<Item = Declaration<'a>> + 'a {
    let tree = item_tree(db, ty.file);
    let data = tree.item(ty.item);
    let items = data
        .members
        .iter()
        .map(|&member| tree.item(member))
        .filter(move |item| item.name == name)
        .map(Declaration::Item);
    let values = data
        .values
        .iter()
        .filter(move |value| value.name == name)
        .map(Declaration::Value);
    items.chain(values)
}

/// The milestone that lowers the body of `owner` for a lambda in it:
/// closures and function types. `None` when it has none.
fn lambdas_later(db: &dyn Db, file: SourceFile, owner: BodyOwner) -> Option<Later> {
    let hir = body(db, file, owner);
    hir.exprs
        .iter()
        .any(|(_, expr)| matches!(expr, Expr::Lambda(_)))
        .then(|| Later::new("a lambda", CLOSURES))
}

/// The milestone that lowers the body of `owner` for the calls inference
/// leaves without a callee because an overload of the called name is
/// generic, `async` or has a `params` parameter, or because a type not
/// known yet leaves the overloads unresolved (D-137), or that call a
/// member of a generic extension block: the latest of those that apply to
/// each call, the first call on a tie. A call of a local function comes as late as the
/// local function, which [`local_functions_later`] counts. `None` when
/// every call has its callee; a static method called through a value
/// comes with statics through its callee ([`expressions_later`]).
fn calls_later(db: &dyn Db, project: Project, file: SourceFile, owner: BodyOwner) -> Option<Later> {
    let hir = body(db, file, owner);
    let inference = infer(db, project, file, owner);
    let resolution = body_resolution(db, project, file, owner);
    latest(
        hir.exprs
            .iter()
            .map(|(id, expr)| unresolved_call_later(db, hir, inference, resolution, id, expr)),
    )
}

/// The milestone that lowers `expr`, the expression `id` of the body
/// `hir`, when it is a call that [`calls_later`] counts; `None` otherwise.
fn unresolved_call_later(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    resolution: &BodyResolution,
    id: ExprId,
    expr: &Expr,
) -> Option<Later> {
    let Expr::Call { callee, args } = expr else {
        return None;
    };
    if inference.callee(id).is_some() {
        return None;
    }
    let functions: Vec<ItemId> = match resolution.paths.get(callee).map(|path| &path.target) {
        Some(Target::Item(Resolved::Functions(items))) => items.clone(),
        _ => methods(db, hir, inference, *callee).collect(),
    };
    if functions.is_empty() {
        // Extension members that leave the call unchecked come as late as
        // they do, as functions would.
        let members = inference.unchecked_extensions(id);
        if !members.is_empty() {
            return call_later(
                members
                    .iter()
                    .map(|&member| Some(extension_signature(db, member))),
            );
        }
        return extension_call_later(db, hir, inference, *callee);
    }
    latest([
        call_later(
            functions
                .iter()
                .map(|&item| signature(db, item).as_function()),
        ),
        unresolved_later(db, hir, resolution, args, &functions),
    ])
}

/// The milestone that lowers a call of overloads that a type not known
/// yet leaves unresolved (D-137): that of a parameter type of one of
/// `functions`, and that of the row of an argument that is a value the
/// library does not declare yet, which has no type until it does. An
/// argument of a type that comes later already puts the body there, as
/// every expression's type does ([`body_types_later`]). The first of them
/// names it on a tie; `None` when every type is known.
fn unresolved_later(
    db: &dyn Db,
    hir: &Body,
    resolution: &BodyResolution,
    args: &[Arg],
    functions: &[ItemId],
) -> Option<Later> {
    let params = functions.iter().map(|&item| {
        let function = signature(db, item).as_function()?;
        types_later(db, function.params.iter().map(|param| &param.ty))?
            .later(|what| format!("a call of an overload with {what}"))
    });
    let arguments = args.iter().map(|arg| {
        let row = library_row_of(hir, resolution, arg.expr)?;
        Some(Later::new(
            "a call with an argument from the standard library",
            library_milestone(row),
        ))
    });
    latest(params.chain(arguments))
}

/// Whether `expr` is a value of the standard library that it does not
/// declare yet ([`library_row_of`]).
pub(super) fn from_library(hir: &Body, resolution: &BodyResolution, expr: ExprId) -> bool {
    library_row_of(hir, resolution, expr).is_some()
}

/// The row `expr` waits for when it is a value of the standard library
/// that it does not declare yet: a path into it, a member of one or such a
/// member of a type it declares, as `Console.ReadLine`, or a call of one of
/// its functions. The row is `None` while the standard library is not
/// loaded; the result is `None` for any other expression.
fn library_row_of(
    hir: &Body,
    resolution: &BodyResolution,
    expr: ExprId,
) -> Option<Option<&'static LibraryRow>> {
    let own = || match resolution.paths.get(&expr)?.target {
        Target::Item(Resolved::External(row)) => Some(row),
        _ => None,
    };
    match &hir.exprs[expr] {
        Expr::Path(_) => own(),
        Expr::Member { receiver, .. } => {
            own().or_else(|| library_row_of(hir, resolution, *receiver))
        }
        Expr::Call { callee, .. } => library_row_of(hir, resolution, *callee),
        _ => None,
    }
}

/// The instance members §8.5 gives a built-in type through the interfaces
/// it implements: `IEquatable`, `IComparable`, `IHashable`, `IDisplay` and
/// `IClone`.
const INTERFACE_MEMBERS: &[&str] = &["Clone", "CompareTo", "Equals", "Format", "Hash", "ToString"];

/// The members of `string` §15.2 lists.
const STRING_MEMBERS: &[&str] = &[
    "AsBytes",
    "AsSpan",
    "Chars",
    "CompareTo",
    "Concat",
    "Contains",
    "EndsWith",
    "Equals",
    "FromUtf8",
    "IndexOf",
    "IsEmpty",
    "IsNullOrEmpty",
    "Join",
    "Length",
    "PadLeft",
    "PadRight",
    "Repeat",
    "Replace",
    "Split",
    "StartsWith",
    "Substring",
    "ToLower",
    "ToUpper",
    "Trim",
    "TrimEnd",
    "TrimStart",
];

/// The members of `char` §15.2 lists.
const CHAR_MEMBERS: &[&str] = &[
    "IsDigit",
    "IsLetter",
    "IsLower",
    "IsUpper",
    "IsWhiteSpace",
    "ToLower",
    "ToString",
    "ToUpper",
    "Utf8Length",
];

/// The milestone that declares the members of the built-in type `ty`: text
/// for `string` and `char` (§15.2), numbers for the other primitive types,
/// whose static members and parsing §15.1 lists with them, `bool`
/// included.
fn built_in_members(ty: &Ty) -> Milestone {
    match ty {
        Ty::String | Ty::Primitive(Primitive::Char) => STRINGS,
        _ => NUMBERS,
    }
}

/// What a member `name` of a value of the built-in type `ty` is that no
/// extension block declares, and the milestone that declares it: a member
/// §15.2 lists on `string` or `char` comes with text, a member of an
/// interface §8.5 gives the type with interfaces, and any other member
/// with the type's members ([`built_in_members`]).
fn built_in_member(ty: &Ty, name: &str) -> (&'static str, Milestone) {
    let listed = match ty {
        Ty::String => STRING_MEMBERS,
        Ty::Primitive(Primitive::Char) => CHAR_MEMBERS,
        _ => &[],
    };
    if !listed.contains(&name) && INTERFACE_MEMBERS.contains(&name) {
        return ("a member of a built-in interface", INTERFACES);
    }
    (
        "a member of a value of a built-in type",
        built_in_members(ty),
    )
}

/// The milestone that lowers a call through a value of a struct type of a
/// name that the struct does not declare and inference did not find: a
/// member of a generic extension block, which comes with generic code.
/// `None` for a name the struct declares: a static
/// method called through a value and a getter, which [`expressions_later`]
/// defers with statics and with classes, and a field, whose type puts the
/// body where it belongs ([`body_types_later`]); and for any other callee.
fn extension_call_later(
    db: &dyn Db,
    hir: &Body,
    inference: &Inference,
    callee: ExprId,
) -> Option<Later> {
    undeclared_member(db, hir, inference, callee)
        .then(|| Later::new("a call of a generic extension member", MONOMORPHIZATION))
}

/// Whether `==` on two values of `ty` calls an `Equals` that a struct
/// declares ([`declares_equality`]): `ty` is such a struct, or a struct or
/// a tuple that holds one in a field or an element, at any depth, since
/// the equality of a struct or a tuple compares each field or element with
/// `==`. It keeps a stack rather than recursing, as [`TypeWalk`] does.
fn calls_declared_equals(db: &dyn Db, ty: &Ty) -> bool {
    let mut seen = HashSet::new();
    let mut stack = vec![ty];
    while let Some(ty) = stack.pop() {
        match ty {
            Ty::Struct(item) if seen.insert(*item) => {
                if declares_equality(db, *item) {
                    return true;
                }
                stack.extend(instance_fields(db, *item).map(|(_, field)| &field.ty));
            }
            Ty::Tuple(elems) => stack.extend(elems.iter().map(|elem| &elem.ty)),
            _ => {}
        }
    }
    false
}

/// Whether the struct `item` declares the method of `IEquatable<T>`
/// (§8.5): an instance `Equals` with one parameter of the struct's type,
/// in any mode, that returns `bool`. Another method named `Equals` is an
/// overload that `==` never calls.
fn declares_equality(db: &dyn Db, item: ItemId) -> bool {
    let this = Ty::Struct(item);
    instance_methods(db, item, "Equals").any(|method| {
        signature(db, method).as_function().is_some_and(|function| {
            matches!(function.params.as_slice(), [param] if same(&param.ty, &this))
                && function.ret == Ty::Primitive(Primitive::Bool)
        })
    })
}

/// Whether `expr` is a member of a struct value that the struct does not
/// declare: an extension member, which inference may have found.
fn undeclared_member(db: &dyn Db, hir: &Body, inference: &Inference, expr: ExprId) -> bool {
    struct_member(hir, inference, expr)
        .is_some_and(|(ty, name)| declarations(db, ty, name).next().is_none())
}

/// The methods that a call through a value of a struct type calls by the
/// name of `callee`, a member; none for any other callee.
fn methods<'a>(
    db: &'a dyn Db,
    hir: &'a Body,
    inference: &Inference,
    callee: ExprId,
) -> impl Iterator<Item = ItemId> + 'a {
    struct_member(hir, inference, callee)
        .into_iter()
        .flat_map(move |(ty, name)| instance_methods(db, ty, name))
}

/// The struct and the name of `callee` when it is a member of a value of
/// a struct type, as `p.Scale`; `None` for any other callee.
fn struct_member<'a>(
    hir: &'a Body,
    inference: &Inference,
    callee: ExprId,
) -> Option<(ItemId, &'a str)> {
    let Expr::Member { receiver, name, .. } = &hir.exprs[callee] else {
        return None;
    };
    let item = inference.expr(*receiver)?.as_struct()?;
    Some((item, name.as_str()))
}

/// The milestone that checks and lowers a call that one of `functions`,
/// the signatures of functions, methods or extension members, could take,
/// as late as [`function_later`] lowers that function: a generic one comes
/// with generic code, an `async` one with async lowering and one with a
/// `params` parameter with spans. The first of them names it on a tie;
/// `None` when none of them comes later.
fn call_later<'a>(functions: impl IntoIterator<Item = Option<&'a FnSignature>>) -> Option<Later> {
    latest(functions.into_iter().map(|function| {
        let later = function_later(function?)?;
        Some(Later::new(
            format!("a call of {}", later.what),
            later.milestone,
        ))
    }))
}

/// The milestone that lowers the body of `owner` for an operator it
/// applies to a struct, which a struct may declare (§6.9) and which
/// operators and conversions look up: arithmetic, bitwise and shift
/// operators, compound assignments, `!`, unary `+`, `-` and `~`, `++`
/// and `--`, and an indexer. Comparisons, `&&`, `||` and `??` are not
/// counted. `None` when it applies none.
fn operators_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Later> {
    let hir = body(db, file, owner);
    let inference = infer(db, project, file, owner);
    hir.exprs
        .iter()
        .any(|(_, expr)| operator_on_struct(inference, expr))
        .then(operator_later)
}

/// Whether `expr` applies an operator to a struct, as [`operators_later`]
/// counts it.
fn operator_on_struct(inference: &Inference, expr: &Expr) -> bool {
    let on_struct = |expr| matches!(inference.expr(expr), Some(Ty::Struct(_)));
    match expr {
        Expr::Binary { op, lhs, rhs }
        | Expr::Assign {
            op: Some(op),
            lhs,
            rhs,
        } => declarable(*op) && (on_struct(*lhs) || on_struct(*rhs)),
        Expr::Unary { op, expr } => *op != UnaryOp::FromEnd && on_struct(*expr),
        Expr::Postfix { expr, .. } => on_struct(*expr),
        Expr::Index { base, .. } => on_struct(*base),
        _ => false,
    }
}

/// An operator applied to a struct, which comes with operators.
fn operator_later() -> Later {
    Later::new("an operator on a struct", OPERATORS)
}

/// Whether a struct may declare the binary operator `op` (§6.9).
fn declarable(op: BinaryOp) -> bool {
    !op.is_comparison() && !matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce)
}

/// The milestone that lowers the body of `owner` for the structs it
/// creates with a constructor: a call of a declared constructor comes with
/// constructors, and the creation of a positional struct with positional
/// structs. `None` when it creates every struct memberwise. The first in
/// the order of the body names it on a tie.
fn creations_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Later> {
    let hir = body(db, file, owner);
    let inference = infer(db, project, file, owner);
    latest(
        hir.exprs
            .iter()
            .map(|(id, expr)| creation_later(db, inference, id, expr)),
    )
}

/// The milestone that lowers `expr`, the expression `id`, when it creates
/// a struct with a constructor, as [`creations_later`] counts it.
fn creation_later(db: &dyn Db, inference: &Inference, id: ExprId, expr: &Expr) -> Option<Later> {
    let Expr::New { args, .. } = expr else {
        return None;
    };
    let item = inference.expr(id)?.as_struct()?;
    match creation(db, item, args.as_deref()) {
        Creation::Constructor => later("a constructor call", CLASSES),
        Creation::Positional => later("the creation of a positional struct", POSITIONAL_STRUCTS),
        Creation::Memberwise | Creation::MemberwiseOff | Creation::NoConstructor => None,
    }
}

/// The milestone that lowers the body of `owner` for its `this`: a method,
/// a getter or a field initializer that is not `static`, a constructor, a
/// destructor, an indexer or an interface implementation. Generic code
/// when it is in a type with type parameters or nested in one; in a struct,
/// as late as the struct's instance fields, which `this` holds. `None` for
/// any other body: a static member of a generic type is lowered for what it
/// is, and a type parameter in its signature comes later for that type. A
/// `static` interface implementation is counted too, as it comes later
/// still for what it is.
fn this_later(db: &dyn Db, project: Project, file: SourceFile, owner: BodyOwner) -> Option<Later> {
    let tree = item_tree(db, file);
    let id = |item| ItemId {
        project,
        file,
        item,
    };
    let (ty, what) = match owner {
        BodyOwner::Item(item) => {
            signature(db, id(item)).as_function()?.receiver?;
            (tree.item(item).parent?, "a method")
        }
        BodyOwner::Value(ty, index) => {
            let value = tree.item(ty).values.get(index as usize)?;
            if value.is_static {
                return None;
            }
            match value.kind {
                ValueKind::Field => (ty, "the initializer of a field"),
                ValueKind::Getter => (ty, "a getter"),
                ValueKind::Const | ValueKind::EnumMember | ValueKind::UnionCase => return None,
            }
        }
        BodyOwner::Member(ty, _) => {
            let kind = body(db, file, owner).kind;
            // An operator is static: it takes no `this`.
            if kind == BodyKind::Operator {
                return None;
            }
            (ty, member_later(kind)?.0)
        }
        BodyOwner::TopLevel | BodyOwner::Extension(..) => return None,
    };
    let ty = id(ty);
    let generic = in_generic_type(db, ty)
        .then(|| later(format!("{what} of a generic type"), MONOMORPHIZATION))
        .flatten();
    // The layout of a struct's `this` can hold a type that comes even
    // later than monomorphization, so both count.
    let layout = (tree.item(ty.item).kind == ItemKind::Struct)
        .then(|| {
            TypeWalk::new(db)
                .later(&Ty::Struct(ty))?
                .later(|kind| format!("{what} whose `this` holds {kind}"))
        })
        .flatten();
    latest([generic, layout])
}

/// Whether the type `item` declares type parameters or is nested in a type
/// that does, whose type parameters it can use: its layout and its members
/// are generic code either way.
fn in_generic_type(db: &dyn Db, item: ItemId) -> bool {
    enclosing_types(item_tree(db, item.file), Some(item.item))
        .any(|idx| is_generic_type(db, ItemId { item: idx, ..item }))
}

/// The milestone that lowers the body of `owner` for what it is or for a
/// type it declares, `None` when this one does.
fn owner_later(db: &dyn Db, project: Project, file: SourceFile, owner: BodyOwner) -> Option<Later> {
    owner_later_by(db, project, file, owner, DeclaredTypes::Counted)
}

/// The milestone that lowers the body of `owner` for what it is alone, as
/// a constant of a class or a field of a union, leaving out the types it
/// declares; `None` when this one does. A constant or a field initializer
/// whose container waits is never scanned for constant evaluation
/// (`const_scan`): it waits unread and unchecked (§14.6).
pub(crate) fn container_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Later> {
    owner_later_by(db, project, file, owner, DeclaredTypes::Skipped)
}

/// Whether [`owner_later_by`] counts the types a body declares.
#[derive(Clone, Copy)]
enum DeclaredTypes {
    /// They decide too ([`owner_later`]).
    Counted,
    /// They decide nothing ([`container_later`]).
    Skipped,
}

/// The milestone that lowers the body of `owner` for what it is, and for
/// a type it declares unless `types_decide` skips them.
fn owner_later_by(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
    types_decide: DeclaredTypes,
) -> Option<Later> {
    let tree = item_tree(db, file);
    let id = |item| ItemId {
        project,
        file,
        item,
    };
    let declared = || declared_types(db, project, file, owner);
    // The milestone of the types the body declares, when they decide.
    let typed = |what: &str, types: &[Ty]| match types_decide {
        DeclaredTypes::Counted => {
            types_later(db, types).and_then(|kind| kind.later(|ty| format!("{what} with {ty}")))
        }
        DeclaredTypes::Skipped => None,
    };
    let (what, own, types) = match owner {
        BodyOwner::TopLevel => return None,
        BodyOwner::Item(item) => {
            let data = tree.item(item);
            let sig = signature(db, id(item));
            let (what, own) = match sig {
                Signature::Function(function) => {
                    let method = function
                        .receiver
                        .and(data.parent)
                        .and_then(|parent| parent_later(tree.item(parent).kind))
                        .and_then(|kind| kind.later(|what| format!("a method of {what}")));
                    return latest([
                        function_later(function),
                        method,
                        signature_later(db, function),
                    ]);
                }
                // Besides functions, only a constant or a static at
                // namespace level owns an item body.
                _ if data.is_static => ("the initializer of a static".to_owned(), Some(STATICS)),
                _ => ("the initializer of a constant".to_owned(), None),
            };
            let types = sig.as_value().cloned().into_iter().collect();
            (what, own, types)
        }
        BodyOwner::Value(ty, index) => {
            let data = tree.item(ty);
            let value = data.values.get(index as usize)?;
            let (what, own) = match value.kind {
                ValueKind::Field if value.is_static => (
                    "the initializer of a static field".to_owned(),
                    Some(STATICS),
                ),
                ValueKind::Field => match parent_later(data.kind) {
                    Some(parent) => (
                        format!("the initializer of a field of {}", parent.what),
                        Some(parent.milestone),
                    ),
                    None => ("the initializer of a field".to_owned(), None),
                },
                ValueKind::Const => match parent_later(data.kind) {
                    Some(parent) => (
                        format!("the initializer of a constant of {}", parent.what),
                        Some(parent.milestone),
                    ),
                    None => ("the initializer of a constant".to_owned(), None),
                },
                ValueKind::Getter => match parent_later(data.kind) {
                    Some(parent) if data.kind != ItemKind::Class => (
                        format!("a getter of {}", parent.what),
                        Some(parent.milestone),
                    ),
                    _ => ("a getter".to_owned(), Some(CLASSES)),
                },
                ValueKind::EnumMember => ("the value of an enum member".to_owned(), Some(ENUMS)),
                ValueKind::UnionCase => ("a union case".to_owned(), Some(UNIONS)),
            };
            // A struct's fields are in its signature, a getter's type and
            // any other type's fields with the body.
            let field = struct_field(db, id(ty), index).map(|(_, field)| field.ty.clone());
            (what, own, field.into_iter().chain(declared()).collect())
        }
        BodyOwner::Member(..) => {
            let (what, own) = member_later(body(db, file, owner).kind)?;
            (what.to_owned(), Some(own), declared())
        }
        BodyOwner::Extension(_, 0) => (
            "an extension block".to_owned(),
            Some(SMALLER_EXPRESSIONS),
            declared(),
        ),
        // A member of a generic block waits for generic code; any other
        // lowers as a function does.
        BodyOwner::Extension(block, member) => {
            let what = "an extension member";
            let generic = tree
                .extensions()
                .get(block as usize)
                .is_some_and(|decl| decl.is_generic);
            if generic {
                (
                    format!("{what} of a generic block"),
                    Some(MONOMORPHIZATION),
                    declared(),
                )
            } else {
                let id = ExtensionMemberId {
                    project,
                    file,
                    block,
                    member,
                };
                let function = extension_signature(db, id);
                return latest([function_later(function), typed(what, &declared())]);
            }
        }
    };
    let typed = typed(&what, &types);
    latest([own.map(|own| Later::new(what, own)), typed])
}

/// What a member body of the kind `kind` is, as `a constructor`, and the
/// milestone that lowers it; `None` for a kind that is not a member's.
fn member_later(kind: BodyKind) -> Option<(&'static str, Milestone)> {
    match kind {
        BodyKind::Constructor => Some(("a constructor", CLASSES)),
        BodyKind::Destructor => Some(("a destructor", DESTRUCTORS)),
        BodyKind::Operator => Some(("an operator", OPERATORS)),
        BodyKind::Get | BodyKind::Set => Some(("an indexer", OPERATORS)),
        BodyKind::Function | BodyKind::Getter => {
            Some(("an explicit interface implementation", INTERFACES))
        }
        BodyKind::TopLevel | BodyKind::Initializer | BodyKind::Extension | BodyKind::Case => None,
    }
}

/// The parameter, return, getter and field types that the body of `owner`
/// declares and checks itself, because the item tree does not hold them.
/// An accessor of an indexer after the first declares none: the first
/// one checks the indexer's types, so they are taken from it.
fn declared_types(db: &dyn Db, project: Project, file: SourceFile, owner: BodyOwner) -> Vec<Ty> {
    let mut owner = owner;
    let mut hir = body(db, file, owner);
    while let BodyOwner::Member(ty, member @ 1..) = owner
        && matches!(hir.kind, BodyKind::Get | BodyKind::Set)
        && hir.signature_types.is_empty()
    {
        owner = BodyOwner::Member(ty, member - 1);
        hir = body(db, file, owner);
    }
    let resolution = body_resolution(db, project, file, owner);
    hir.signature_types
        .iter()
        .map(|&ty| resolution.written(ty))
        .collect()
}

/// The milestone that lowers a function with the signature `function`,
/// `None` when this one does: generic and async functions come later, and
/// so does one with a `params` parameter, whose arguments a span holds.
fn function_later(function: &FnSignature) -> Option<Later> {
    latest([
        function
            .has_params()
            .then(|| Later::new("a function with `params`", SPANS)),
        function
            .is_generic
            .then(|| Later::new("a generic function", MONOMORPHIZATION)),
        function
            .is_async
            .then(|| Later::new("an async function", ASYNC)),
    ])
}

/// The milestone that lowers the members of a type of the kind `kind`,
/// `None` for a struct, whose members this one lowers, and for what is
/// not a type.
fn parent_later(kind: ItemKind) -> Option<Kind> {
    let (what, milestone) = match kind {
        ItemKind::Class => ("a class", CLASSES),
        ItemKind::Union => ("a union", UNIONS),
        ItemKind::Enum => ("an enum", ENUMS),
        ItemKind::Interface => ("an interface", INTERFACES),
        ItemKind::Struct | ItemKind::Function | ItemKind::Macro | ItemKind::Field => return None,
    };
    Some(Kind { what, milestone })
}

/// The milestone that lowers a function with the signature `function` for
/// the types of its parameters and its return type, `None` when this one
/// does.
fn signature_later(db: &dyn Db, function: &FnSignature) -> Option<Later> {
    let types = function.params.iter().map(|param| &param.ty);
    types_later(db, types.chain([&function.ret]))?.later(|what| format!("a signature with {what}"))
}

/// The milestone that lowers the local functions of the body of `owner`,
/// generic and async ones, those with a `params` parameter and those with
/// a type in their signature that comes later; the first in the order of
/// the text names it on a tie. `None` when this one lowers them all.
fn local_functions_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Later> {
    let functions = local_functions(db, project, file, owner);
    let hir = body(db, file, owner);
    let inference = infer(db, project, file, owner);
    let resolution = body_resolution(db, project, file, owner);
    latest(functions.iter().map(|function| {
        let def = hir.local_function(function.stmt)?;
        let name = &hir.locals[def.local].name;
        let ret = resolution.return_type(def.ret);
        let types = def
            .params
            .iter()
            .filter_map(|&param| inference.local(param));
        let signature = types_later(db, types.chain([&ret])).and_then(|kind| {
            kind.later(|what| format!("the local function `{name}` with {what} in its signature"))
        });
        latest([
            def.is_generic.then(|| {
                Later::new(
                    format!("the generic local function `{name}`"),
                    MONOMORPHIZATION,
                )
            }),
            def.is_async
                .then(|| Later::new(format!("the async local function `{name}`"), ASYNC)),
            def.has_params
                .then(|| Later::new(format!("the local function `{name}` with `params`"), SPANS)),
            signature,
        ])
    }))
}

/// The milestone that lowers the body of `owner` for the types of its
/// locals and of its expressions, temporaries included; `None` when this
/// one does. On a tie the locals name it before the expressions, each in
/// the order of the body. The name of a local function has no type:
/// [`local_functions_later`] looks into its signature.
fn body_types_later(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Later> {
    let hir = body(db, file, owner);
    let inference = infer(db, project, file, owner);
    let mut walk = TypeWalk::new(db);
    let locals = latest(hir.locals.iter().map(|(id, local)| {
        walk.later(inference.local(id)?)?
            .later(|what| format!("the local `{}` with {what}", local.name))
    }));
    let exprs = latest(
        hir.exprs
            .iter()
            .map(|(id, _)| walk.later(inference.expr(id)?)?.of_expression()),
    );
    latest([locals, exprs])
}

/// The milestone that lowers a body with `types` in it, `None` when this
/// one does; the first of them names it on a tie.
fn types_later<'a>(db: &'a dyn Db, types: impl IntoIterator<Item = &'a Ty>) -> Option<Kind> {
    let mut walk = TypeWalk::new(db);
    latest(types.into_iter().map(|ty| walk.later(ty)))
}

/// A walk over types for the milestone that lowers them. A type inside
/// another one decides when its milestone is later, as for `B<int>[]`, an
/// array of a generic type, and so do the types of a struct's instance
/// fields, which its layout holds. A struct nested in a generic type is
/// generic code. It keeps a stack rather than recursing, since a chain of
/// structs that each hold the next is as long as the program makes it.
struct TypeWalk<'a> {
    /// The database the fields of structs come from.
    db: &'a dyn Db,
    /// The structs already looked into, so that each is looked into once,
    /// one whose fields lead back to it included.
    seen: HashSet<ItemId>,
    /// The types still to look into, the next one last.
    stack: Vec<&'a Ty>,
}

impl<'a> TypeWalk<'a> {
    /// A walk that has looked into no struct yet.
    fn new(db: &'a dyn Db) -> Self {
        Self {
            db,
            seen: HashSet::new(),
            stack: Vec::new(),
        }
    }

    /// The milestone that lowers a body with the type `ty` in it, `None`
    /// when this one does or when every struct in it was looked into
    /// before. On a tie the outer type names it, then the first part.
    fn later(&mut self, ty: &'a Ty) -> Option<Kind> {
        let mut found = None;
        self.stack.push(ty);
        while let Some(ty) = self.stack.pop() {
            let start = self.stack.len();
            match ty {
                Ty::Primitive(_) | Ty::String | Ty::Never | Ty::Error => {}
                Ty::Struct(item) => {
                    if self.seen.insert(*item) {
                        if in_generic_type(self.db, *item) {
                            let generic = type_construct_later(Construct::Generic);
                            found = latest([found, Some(generic)]);
                        }
                        let fields = instance_fields(self.db, *item);
                        self.stack.extend(fields.map(|(_, field)| &field.ty));
                    }
                }
                Ty::Tuple(elems) => self.stack.extend(elems.iter().map(|elem| &elem.ty)),
                Ty::Unsupported(ty) => {
                    found = latest([found, Some(type_construct_later(ty.construct))]);
                    self.stack.extend(&ty.parts);
                }
            }
            // Parts are pushed in order and taken from the end: reversed,
            // the first of them is looked into first.
            self.stack[start..].reverse();
        }
        found
    }
}

/// The milestone that lowers a type made with `construct`.
fn type_construct_later(construct: Construct) -> Kind {
    let milestone = match construct {
        Construct::Array => SHARED_OBJECTS,
        Construct::External(row) => library_milestone(row.map(LibraryRowId::row)),
        Construct::Class => CLASSES,
        Construct::Weak => WEAK_REFERENCES,
        Construct::Function => CLOSURES,
        Construct::Union => UNIONS,
        Construct::Enum => ENUMS,
        Construct::Optional => OPTIONS,
        Construct::TypeParam | Construct::Generic => MONOMORPHIZATION,
        Construct::Interface => INTERFACES,
        Construct::Any => DYNAMIC_INTERFACES,
        Construct::Splice => EXPANSION,
    };
    Kind {
        what: construct.description(),
        milestone,
    }
}
