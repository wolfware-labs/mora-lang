//! Calls: which function a call calls, and its arguments checked against
//! that function's parameters (§6.9, §10.3).

use std::borrow::Cow;
use std::cmp::Ordering;

use la_arena::{Arena, RawIdx};
use mora_span::{Db, Project};
use rustc_hash::FxHashMap;

use super::{Check, Expect};
use crate::arena::arena_index;
use crate::bodies::{
    Arg, ArgMode, BodyOwner, Expr, ExprId, LocalId, LocalKind, Target, body, body_resolution,
};
use crate::defs::ItemId;
use crate::extensions::{ExtensionMemberId, extension_member, extension_signature};
use crate::inference::constant::{self, Value};
use crate::inference::{
    Callee, Context, Interpolation, NamedProblem, NewTarget, TypeError, converts, is_known,
    numeric, same, ty_name,
};
use crate::items::{ItemKind, ValueKind};
use crate::report::Declared;
use crate::resolve::{
    ExtensionLookup, Resolved, extension_candidates, is_visible, members_named, std_item,
};
use crate::signature::{instance_methods, signature};
use crate::ty::{FnSignature, ParamMode, Ty};

/// A function a call may call, borrowed from its signature.
struct Candidate<'a> {
    /// What it is.
    origin: Callee,
    /// Its name.
    name: &'a str,
    /// Its parameters, in order.
    params: Vec<Parameter<'a>>,
    /// What a call of it gives.
    ret: Cow<'a, Ty>,
    /// Whether its calls are not checked yet (D-137): a generic function,
    /// whose type arguments are inferred later (M3.8), one with a `params`
    /// parameter, or an `async` one, which takes every argument by `move`
    /// and gives a future (§10.3, §12).
    unchecked: bool,
    /// Whether a call of it never returns (`@NoReturn`, §11.4).
    no_return: bool,
}

impl<'a> Candidate<'a> {
    /// The function `origin`, named `name`, of the signature `function`:
    /// a function or a method, or an extension method, whose receiver is
    /// not among the parameters a call binds.
    fn of_function(origin: Callee, name: &'a str, function: &'a FnSignature) -> Self {
        Candidate {
            origin,
            name,
            params: function
                .params
                .iter()
                .map(|param| Parameter {
                    name: &param.name,
                    mode: param.mode,
                    has_default: param.has_default,
                    ty: Cow::Borrowed(&param.ty),
                })
                .collect(),
            ret: Cow::Borrowed(&function.ret),
            unchecked: function.is_generic || function.is_async || function.has_params(),
            no_return: function.no_return,
        }
    }

    /// The type of a call that calls it: its return type, or the never
    /// type when it never returns (§11.4).
    fn call_type(&self) -> Ty {
        if self.no_return {
            Ty::Never
        } else {
            Ty::clone(&self.ret)
        }
    }
}

/// A parameter of a [`Candidate`].
struct Parameter<'a> {
    /// Its name.
    name: &'a str,
    /// Its mode.
    mode: ParamMode,
    /// Whether it has a default value.
    has_default: bool,
    /// Its type.
    ty: Cow<'a, Ty>,
}

impl Parameter<'_> {
    /// What expects its argument's type: a `ref` argument has exactly the
    /// parameter's type (§10.3), any other converts to it.
    fn context(&self) -> Context {
        match self.mode {
            ParamMode::Ref => Context::Ref,
            ParamMode::In | ParamMode::Move => Context::Value,
        }
    }
}

/// What a callee is.
enum Callees<'a> {
    /// Something whose calls a later milestone checks.
    Unknown,
    /// A value of a known type that is not a function (`MR0208`).
    NotCallable(Ty),
    /// Methods of the name, none of them visible from the call (`MR0129`):
    /// the first, which the error names, and all of them, whose common
    /// return type the call keeps (D-158).
    Hidden {
        first: Declared,
        methods: Vec<Candidate<'a>>,
    },
    /// Functions, one of which the call calls.
    Functions(Vec<Candidate<'a>>),
}

/// The type of an argument before a function is chosen.
#[derive(Clone)]
enum Argument {
    /// An operation made only of literals, or a literal, which takes its
    /// parameter's type when its value fits (§3.5).
    Literal(Value),
    /// Any other argument, with its type.
    Typed(Option<Ty>),
}

impl Argument {
    /// Whether its type is not known yet, so that it fits any parameter,
    /// and a call it leaves more than one overload for is not resolved
    /// (D-137).
    fn is_unknown(&self) -> bool {
        matches!(self, Argument::Typed(ty) if !ty.as_ref().is_some_and(is_known))
    }

    /// The type it has without a target, which a conversion to is the
    /// identity (§6.9): its own type, or a literal's (`Value::natural`).
    fn natural(&self) -> Option<Cow<'_, Ty>> {
        match self {
            Argument::Typed(ty) => ty.as_ref().map(Cow::Borrowed),
            Argument::Literal(value) => value.natural().map(|ty| Cow::Owned(Ty::Primitive(ty))),
        }
    }
}

/// Why the arguments of a call do not go to a candidate's parameters.
enum Unbound {
    /// More arguments than parameters; the first extra one.
    TooMany(usize),
    /// A named argument with no parameter of its name.
    UnknownName(usize),
    /// A named argument for a parameter given by position too.
    AlreadyGiven(usize),
    /// A parameter without a default and without an argument.
    Missing(usize),
}

impl<'a> Check<'a> {
    /// A call: the function it calls, the arguments checked against its
    /// parameters, and its return type.
    pub(super) fn call(&mut self, expr: ExprId, callee: ExprId, args: &[Arg]) -> Option<Ty> {
        // The order of named arguments is a rule of every call, and so is
        // calling only what can be called.
        let ordered = self.named_arguments_in_order(args);
        let candidates = match self.callees(callee) {
            // A method of a value that never exists, as `Todo().M()`, is
            // never called either.
            Callees::Unknown if self.exprs[arena_index(callee)] == Some(Ty::Never) => {
                self.unchecked_call(args);
                return Some(Ty::Never);
            }
            // A callee that is a mistake, as a name that is not found, says
            // so itself; the call has the type expected of it (D-159).
            Callees::Unknown if self.exprs[arena_index(callee)] == Some(Ty::Error) => {
                self.unchecked_call(args);
                return Some(Ty::Error);
            }
            // Nothing gives an argument of a function the standard library
            // does not declare yet a target type.
            Callees::Unknown if self.is_external(callee) => return self.external_call(args),
            Callees::Unknown => return self.unchecked_call(args),
            Callees::NotCallable(ty) => {
                self.errors
                    .push(TypeError::NotCallable { expr: callee, ty });
                self.unchecked_call(args);
                return Some(Ty::Error);
            }
            Callees::Hidden { first, methods } => {
                self.errors.push(TypeError::NotVisible {
                    expr: callee,
                    declared: first,
                    from: self.scope,
                });
                self.unchecked_call(args);
                return Some(self.uncalled_return(callee, &methods));
            }
            Callees::Functions(candidates) => candidates,
        };
        // Named arguments out of order leave no function chosen; the call
        // keeps the type all its candidates return (D-158).
        if !ordered {
            self.unchecked_call(args);
            return Some(self.uncalled_return(callee, &candidates));
        }
        if candidates.is_empty() || candidates.iter().any(|candidate| candidate.unchecked) {
            let members: Vec<ExtensionMemberId> = candidates
                .iter()
                .filter_map(|candidate| match candidate.origin {
                    Callee::Extension(member) => Some(member),
                    Callee::Item(_) | Callee::Local(_) => None,
                })
                .collect();
            if !members.is_empty() {
                self.unchecked_extensions.insert(expr, members);
            }
            return self.unchecked_call(args);
        }
        // The parser reported an argument list it recovered from: its
        // arguments are not checked, and the call keeps the type that all
        // of its candidates return (D-158).
        if args.iter().any(|arg| self.body.is_missing(arg.expr)) {
            self.args(args);
            return Some(self.uncalled_return(callee, &candidates));
        }
        // The arguments that take no type from their parameter come first,
        // so that the overloads they cannot go to are ruled out before a
        // lambda or a `new` without a type takes its target type.
        let mut typed: Vec<Option<Argument>> = args
            .iter()
            .map(|arg| {
                if takes_target(&self.body.exprs, arg.expr) {
                    return None;
                }
                Some(match constant::value(&self.body.exprs, arg.expr) {
                    Some(value) => Argument::Literal(value),
                    None => Argument::Typed(self.infer(arg.expr)),
                })
            })
            .collect();
        // The parameter of each argument in each overload those arguments
        // can go to, by count, by name, by mode and, for those typed
        // already, by type.
        let bindings: Vec<_> = if candidates.len() > 1 && typed.iter().any(Option::is_none) {
            candidates
                .iter()
                .map(|candidate| {
                    let params = bind(candidate, args).ok()?;
                    takes_arguments(candidate, args, typed.iter().map(Option::as_ref), &params)
                        .then_some(params)
                })
                .collect()
        } else {
            Vec::new()
        };
        // An argument or a parameter of a type not known yet leaves a call
        // that the overloads do not agree on unresolved (D-137): a `new`
        // without a type there is not reported.
        let unresolved = typed.iter().flatten().any(Argument::is_unknown)
            || candidates.iter().zip(&bindings).any(|(candidate, params)| {
                params
                    .iter()
                    .flatten()
                    .any(|&param| !is_known(&candidate.params[param].ty))
            });
        // A static overload called through a value leaves the call to
        // statics (D-152), so its target types come then too.
        let static_overload = self.has_static_overload(callee);
        // Each `new` without a type that the overloads give no target type.
        let mut untargeted = Vec::new();
        for (position, (arg, argument)) in args.iter().zip(&mut typed).enumerate() {
            if argument.is_some() {
                continue;
            }
            let expect = match arg_target(&candidates, &bindings, arg, position) {
                _ if static_overload => Expect::Later,
                ArgTarget::Type(ty) => Expect::Target(ty),
                // A `new` is reported once the overloads are compared, and
                // any other argument is checked without a target type.
                ArgTarget::Differs if !unresolved => match self.body.exprs[arg.expr] {
                    Expr::New { .. } => {
                        untargeted.push(arg.expr);
                        Expect::Later
                    }
                    _ => Expect::None,
                },
                // A call left unresolved, or one that is an error because
                // the argument has no parameter, which says so itself.
                ArgTarget::Differs | ArgTarget::None => Expect::Later,
            };
            *argument = Some(Argument::Typed(self.expr(arg.expr, expect)));
        }
        let arguments: Vec<Argument> = typed.into_iter().flatten().collect();
        if let [candidate] = candidates.as_slice() {
            let reported = self.errors.len();
            let ty = self.call_one(expr, candidate, args, &arguments);
            return self.unless_static_overload(
                expr,
                callee,
                reported,
                &candidates,
                args,
                &arguments,
                ty,
            );
        }
        let reported = self.errors.len();
        let ty = self.call_overloads(expr, &candidates, args, &arguments);
        // A call that is an error already says what is wrong with it.
        let call_error = self.errors[reported..].iter().any(|error| {
            matches!(
                error,
                TypeError::NoOverload { .. }
                    | TypeError::Ambiguous { .. }
                    | TypeError::NamedArgument { .. }
            )
        });
        if !call_error {
            for expr in untargeted {
                self.errors.push(TypeError::NewTarget {
                    expr,
                    problem: NewTarget::Overloads {
                        name: candidates[0].name.to_owned(),
                    },
                });
            }
        }
        self.unless_static_overload(expr, callee, reported, &candidates, args, &arguments, ty)
    }

    /// The type `ty` of the call `expr`, unless a static method of the
    /// name may be what it calls through a value: that is a static member
    /// named through a value, which is not checked before statics (D-152).
    /// A static overload may take the call when the instance methods do
    /// not, as what the call reported since `reported` says, or when an
    /// argument or the parameter of `candidates` it goes to has a type not
    /// known yet, which fits anything (D-137). Then what the call reported
    /// is dropped, and it calls nothing, converts none of its `args` to an
    /// instance parameter, and has no type.
    #[expect(
        clippy::too_many_arguments,
        reason = "the call as `call` checked it, which this only finishes"
    )]
    fn unless_static_overload(
        &mut self,
        expr: ExprId,
        callee: ExprId,
        reported: usize,
        candidates: &[Candidate<'_>],
        args: &[Arg],
        arguments: &[Argument],
        ty: Option<Ty>,
    ) -> Option<Ty> {
        let instance_fails = self.errors.len() > reported;
        if !(instance_fails || self.takes_unknown(expr, candidates, arguments))
            || !self.has_static_overload(callee)
        {
            return ty;
        }
        self.errors.truncate(reported);
        self.calls.remove(&expr);
        self.arguments.remove(&expr);
        for arg in args {
            self.conversions.remove(&arg.expr);
        }
        None
    }

    /// Whether the call `expr` of `candidates`, which reported nothing,
    /// takes its `arguments` only through a type not known yet: one of
    /// them has one, or the parameter it goes to in the function called
    /// does. A call that calls nothing without a report is one that such a
    /// type leaves unresolved (D-137).
    fn takes_unknown(
        &self,
        expr: ExprId,
        candidates: &[Candidate<'_>],
        arguments: &[Argument],
    ) -> bool {
        if arguments.iter().any(Argument::is_unknown) {
            return true;
        }
        let Some(&called) = self.calls.get(&expr) else {
            return true;
        };
        self.arguments.get(&expr).is_some_and(|params| {
            candidates
                .iter()
                .filter(|candidate| candidate.origin == called)
                .any(|candidate| {
                    params
                        .iter()
                        .any(|&param| !is_known(&candidate.params[param].ty))
                })
        })
    }

    /// The type a call of `candidates` through `callee` that calls none of
    /// them keeps (D-158): the one they all return, or the error type when
    /// they do not agree, when one of them is not checked yet (D-137), since
    /// its call gives what its declared return type does not say, as an
    /// `async` function's future, or when a static overload may be what the
    /// call calls, which is not checked before statics (D-152).
    fn uncalled_return(&self, callee: ExprId, candidates: &[Candidate<'_>]) -> Ty {
        if candidates.iter().any(|candidate| candidate.unchecked)
            || self.has_static_overload(callee)
        {
            return Ty::Error;
        }
        common_return(candidates.iter()).unwrap_or(Ty::Error)
    }

    /// Whether `callee` names a method of a struct value that has a static
    /// overload.
    fn has_static_overload(&self, callee: ExprId) -> bool {
        self.struct_member(callee).is_some_and(|(ty, name)| {
            members_named(self.db, ty, name)
                .any(|(_, data)| data.kind == ItemKind::Function && data.is_static)
        })
    }

    /// The arguments of a call this milestone does not check, inferred so
    /// that nothing inside them is missed.
    fn unchecked_call(&mut self, args: &[Arg]) -> Option<Ty> {
        self.args(args);
        None
    }

    /// The arguments of a call of a function the standard library does not
    /// declare yet, which has no parameter types: each one is inferred
    /// without a target, so a `new` without a type among them is `MR0154`.
    fn external_call(&mut self, args: &[Arg]) -> Option<Ty> {
        for arg in args {
            self.infer(arg.expr);
        }
        None
    }

    /// Whether `callee` names a function of the standard library that it
    /// does not declare yet, by a path such as `Console.ReadLine` or a
    /// member of one, as `Console.Out.Flush`.
    fn is_external(&self, callee: ExprId) -> bool {
        match &self.body.exprs[callee] {
            Expr::Path(_) => self.resolution.is_external(callee),
            Expr::Member { receiver, .. } => {
                self.resolution.is_external(callee) || self.is_external(*receiver)
            }
            _ => false,
        }
    }

    /// The literal arguments, which [`Check::call`] leaves to be checked
    /// against their parameters, inferred without one.
    fn infer_literals(&mut self, args: &[Arg], arguments: &[Argument]) {
        for (arg, argument) in args.iter().zip(arguments) {
            if matches!(argument, Argument::Literal(_)) {
                self.infer(arg.expr);
            }
        }
    }

    /// Reports a named argument followed by a positional one, or a name
    /// given twice (`MR0207`), and says whether there is none.
    fn named_arguments_in_order(&mut self, args: &[Arg]) -> bool {
        let mut named = Vec::new();
        let mut ok = true;
        // A missing argument is the parser's to report.
        for arg in args.iter().filter(|arg| !self.body.is_missing(arg.expr)) {
            let problem = match &arg.name {
                None if !named.is_empty() => Some(NamedProblem::AfterNamed),
                None => None,
                Some(name) if named.contains(&name) => {
                    Some(NamedProblem::Duplicate { name: name.clone() })
                }
                Some(name) => {
                    named.push(name);
                    None
                }
            };
            if let Some(problem) = problem {
                self.errors.push(TypeError::NamedArgument {
                    arg: arg.expr,
                    problem,
                });
                ok = false;
            }
        }
        ok
    }

    /// What the callee of a call is. The callee's own type is recorded, as
    /// for any expression.
    fn callees(&mut self, callee: ExprId) -> Callees<'a> {
        let ty = self.infer(callee);
        let body = self.body;
        match &body.exprs[callee] {
            // A path names what it calls; a member of a value is an
            // `Expr::Member`.
            Expr::Path(_) => self
                .resolution
                .paths
                .get(&callee)
                .map_or(Callees::Unknown, |resolution| {
                    self.resolved(&resolution.target)
                }),
            Expr::Member {
                receiver,
                name,
                optional,
                ..
            } => {
                if let Some(resolution) = self.resolution.paths.get(&callee) {
                    return self.resolved(&resolution.target);
                }
                // `x?.M()` gives an option (§7.5).
                if *optional {
                    return Callees::Unknown;
                }
                self.methods(self.exprs[arena_index(*receiver)].as_ref(), name)
            }
            Expr::Local(local) if body.locals[*local].kind == LocalKind::Function => self
                .local_function(*local)
                .map_or(Callees::Unknown, |candidate| {
                    Callees::Functions(vec![candidate])
                }),
            _ => self.not_callable(ty),
        }
    }

    /// What a callee that name resolution resolved to `target` is.
    fn resolved(&self, target: &Target) -> Callees<'a> {
        match target {
            Target::Item(Resolved::Functions(items)) => self.functions(items),
            _ => self.not_callable(self.target(target)),
        }
    }

    /// `MR0208` for a callee of a known type, which is not a function type,
    /// since those are not known yet.
    fn not_callable(&self, ty: Option<Ty>) -> Callees<'a> {
        match ty {
            Some(ty) if is_known(&ty) => Callees::NotCallable(ty),
            _ => Callees::Unknown,
        }
    }

    /// The candidates of a call to `items`, a function or overloads.
    fn functions(&self, items: &[ItemId]) -> Callees<'a> {
        Callees::Functions(
            items
                .iter()
                .filter_map(|&item| self.item_candidate(item))
                .collect(),
        )
    }

    /// The non-static methods named `name` of a value of type `receiver`,
    /// when it is a struct; a generic struct's type is not `Ty::Struct`. A
    /// call through a value of any other type, or of a static method, is
    /// not checked yet (D-137).
    fn methods(&self, receiver: Option<&Ty>, name: &str) -> Callees<'a> {
        let Some(receiver) = receiver else {
            return Callees::Unknown;
        };
        let Some(ty) = receiver.as_struct() else {
            return self.extension_methods(receiver, name);
        };
        let named: Vec<_> = instance_methods(self.db, ty, name).collect();
        // A field or a getter of a type that is not a function type is not
        // callable (`MR0208`). A static field, a static getter or a constant
        // named through a value is `MR0155`, which statics check (D-152):
        // nothing is reported before them.
        let Some(&first) = named.first() else {
            if self.is_static_value(ty, name) {
                return Callees::Unknown;
            }
            let value = self
                .field(Some(receiver), name)
                .or_else(|| self.getter_type(ty, name));
            // A name the struct does not declare may be an extension
            // member's (§6.9).
            if value.is_none() && !self.declares(ty, name) {
                return self.extension_methods(receiver, name);
            }
            return self.not_callable(value);
        };
        // Only the methods visible from the call are candidates, as name
        // resolution sees only visible declarations (§4.5).
        let (visible, hidden): (Vec<_>, Vec<_>) = named
            .into_iter()
            .partition(|&method| is_visible(self.db, method, self.scope));
        let candidates = |methods: Vec<ItemId>| -> Vec<Candidate<'a>> {
            methods
                .into_iter()
                .filter_map(|method| self.item_candidate(method))
                .collect()
        };
        let methods = candidates(visible);
        if methods.is_empty() {
            return Callees::Hidden {
                first: Declared::Item(first),
                methods: candidates(hidden),
            };
        }
        Callees::Functions(methods)
    }

    /// The extension methods named `name` that a call through a value of
    /// type `receiver` may call; a getter of the name is not callable
    /// (`MR0208`). Blocks of two namespaces of one level are ambiguous, which the member
    /// access the callee is reports (`MR0128`).
    fn extension_methods(&self, receiver: &Ty, name: &str) -> Callees<'a> {
        let is_method = |&member: &ExtensionMemberId| extension_member(self.db, member).is_method;
        let found = match self.extensions(receiver, name) {
            ExtensionLookup::Found(found) => found,
            // A hidden method is reported at the call, which keeps the type
            // its methods return (D-158); a hidden getter at its read.
            ExtensionLookup::Hidden(hidden) => {
                let methods: Vec<_> = hidden.into_iter().filter(is_method).collect();
                let Some(&first) = methods.first() else {
                    return Callees::Unknown;
                };
                return Callees::Hidden {
                    first: Declared::Extension(first),
                    methods: methods
                        .into_iter()
                        .map(|member| self.extension_candidate(member))
                        .collect(),
                };
            }
            ExtensionLookup::Ambiguous(_) | ExtensionLookup::Missing => {
                return Callees::Unknown;
            }
        };
        let (methods, getters): (Vec<_>, Vec<_>) = found.into_iter().partition(is_method);
        if methods.is_empty() {
            let getter = getters.first();
            return self.not_callable(getter.map(|&getter| self.extension_type(getter)));
        }
        Callees::Functions(
            methods
                .into_iter()
                .map(|member| self.extension_candidate(member))
                .collect(),
        )
    }

    /// The extension members named `name` of a value of type `receiver`, at
    /// the first level of the lookup that has one (§6.9). A receiver is
    /// never converted. One of a type not known yet is not looked up: the
    /// milestone that brings its type checks the body (D-137).
    pub(super) fn extensions(&self, receiver: &Ty, name: &str) -> ExtensionLookup {
        if !is_known(receiver) || *receiver == Ty::Never {
            return ExtensionLookup::Missing;
        }
        extension_candidates(self.db, self.scope, name, receiver)
    }

    /// The type a read of the extension getter `getter` gives.
    pub(super) fn extension_type(&self, getter: ExtensionMemberId) -> Ty {
        extension_signature(self.db, getter).ret.clone()
    }

    /// Whether the struct `item` declares a member named `name`: a nested
    /// type, a method or a value member, `static` or not.
    pub(super) fn declares(&self, item: ItemId, name: &str) -> bool {
        members_named(self.db, item, name).next().is_some()
            || self
                .item_data(item)
                .values
                .iter()
                .any(|value| value.name == name)
    }

    /// Whether the struct `item` declares a static field, a static getter
    /// or a constant named `name`.
    fn is_static_value(&self, item: ItemId, name: &str) -> bool {
        self.item_data(item)
            .values
            .iter()
            .any(|value| value.name == name && value.is_static)
    }

    /// The type of the getter `name` of the struct `item`, which its body
    /// declares.
    pub(super) fn getter_type(&self, item: ItemId, name: &str) -> Option<Ty> {
        let (_, index) = self
            .item_data(item)
            .values
            .iter()
            .zip(0u32..)
            .find(|(value, _)| value.name == name && value.kind == ValueKind::Getter)?;
        let owner = BodyOwner::Value(item.item, index);
        let getter = body(self.db, item.file, owner);
        Some(body_resolution(self.db, item.project, item.file, owner).return_type(getter.ret))
    }

    /// A function or method as a candidate.
    fn item_candidate(&self, item: ItemId) -> Option<Candidate<'a>> {
        let function = self.signature(item).as_function()?;
        let name = &self.item_data(item).name;
        Some(Candidate::of_function(Callee::Item(item), name, function))
    }

    /// The extension method `member` as a candidate.
    fn extension_candidate(&self, member: ExtensionMemberId) -> Candidate<'a> {
        let function = extension_signature(self.db, member);
        let name = &extension_member(self.db, member).name;
        Candidate::of_function(Callee::Extension(member), name, function)
    }

    /// The local function `local` as a candidate.
    fn local_function(&mut self, local: LocalId) -> Option<Candidate<'a>> {
        let body = self.body;
        let functions = self.local_functions.get_or_insert_with(|| {
            body.stmts
                .iter()
                .filter_map(|(id, _)| Some((body.local_function(id)?.local, id)))
                .collect::<FxHashMap<_, _>>()
        });
        let function = body.local_function(*functions.get(&local)?)?;
        // A local function inside a generic one, or generic itself, has
        // type parameters among its types.
        let generic = function
            .params
            .iter()
            .filter_map(|&param| body.locals[param].ty)
            .chain(function.ret)
            .any(|ty| body.type_params.contains_key(&ty));
        let ret = self.resolution.return_type(function.ret);
        Some(Candidate {
            origin: Callee::Local(local),
            name: &body.locals[local].name,
            params: function
                .params
                .iter()
                .zip(&function.modes)
                .map(|(&param, &mode)| Parameter {
                    name: &body.locals[param].name,
                    mode,
                    has_default: function.defaults.iter().any(|&(at, _)| at == param),
                    ty: Cow::Owned(self.locals[arena_index(param)].clone().unwrap_or(Ty::Error)),
                })
                .collect(),
            ret: Cow::Owned(ret),
            unchecked: generic || function.is_async || function.has_params,
            no_return: function.no_return,
        })
    }

    /// A call of a single declaration: its problems are reported precisely,
    /// and the call has its return type.
    fn call_one(
        &mut self,
        expr: ExprId,
        candidate: &Candidate<'_>,
        args: &[Arg],
        arguments: &[Argument],
    ) -> Option<Ty> {
        let params = match bind(candidate, args) {
            Ok(params) => params,
            Err(unbound) => {
                self.infer_literals(args, arguments);
                self.errors.push(match unbound {
                    Unbound::TooMany(first) => TypeError::Arity {
                        expr: args[first].expr,
                        signature: self.signature_text(candidate),
                        missing: None,
                    },
                    Unbound::Missing(param) => TypeError::Arity {
                        expr,
                        signature: self.signature_text(candidate),
                        missing: Some(candidate.params[param].name.to_owned()),
                    },
                    Unbound::UnknownName(arg) => TypeError::NamedArgument {
                        arg: args[arg].expr,
                        problem: NamedProblem::Unknown {
                            name: args[arg].name.clone().unwrap_or_default(),
                            function: candidate.name.to_owned(),
                        },
                    },
                    Unbound::AlreadyGiven(arg) => already_given(args, arg),
                });
                return Some(candidate.call_type());
            }
        };
        for ((arg, argument), &param) in args.iter().zip(arguments).zip(&params) {
            let parameter = &candidate.params[param];
            if !mode_fits(parameter.mode, arg.mode) {
                // `ref` makes the call right only before a place of exactly
                // the parameter's type (§10.3), which must be known.
                let exact = matches!(argument, Argument::Typed(Some(found))
                    if is_known(found) && is_known(&parameter.ty) && same(found, &parameter.ty));
                let fixable = exact && self.is_place(arg.expr);
                self.errors.push(TypeError::Mode {
                    arg: arg.expr,
                    signature: self.signature_text(candidate),
                    param: parameter.name.to_owned(),
                    needs: parameter.mode,
                    given: arg.mode,
                    fixable,
                });
            }
            self.argument(arg.expr, argument, parameter);
        }
        self.record_call(expr, candidate.origin, params);
        Some(candidate.call_type())
    }

    /// A call of overloads: the best applicable one is called (§6.9).
    fn call_overloads(
        &mut self,
        expr: ExprId,
        candidates: &[Candidate<'_>],
        args: &[Arg],
        arguments: &[Argument],
    ) -> Option<Ty> {
        let bindings: Vec<_> = candidates
            .iter()
            .map(|candidate| bind(candidate, args))
            .collect();
        // Each applicable candidate, with the parameter of each argument.
        let applicable: Vec<(usize, &[usize])> = candidates
            .iter()
            .zip(&bindings)
            .enumerate()
            .filter_map(|(index, (candidate, binding))| {
                let params = binding.as_ref().ok()?;
                takes_arguments(candidate, args, arguments.iter().map(Some), params)
                    .then_some((index, params.as_slice()))
            })
            .collect();
        // Overloads are declarations, never local functions.
        let listed = |check: &Self, indexes: &mut dyn Iterator<Item = usize>| {
            indexes
                .filter_map(|index| {
                    let candidate = &candidates[index];
                    let declared = match candidate.origin {
                        Callee::Item(item) => Declared::Item(item),
                        Callee::Extension(member) => Declared::Extension(member),
                        Callee::Local(_) => return None,
                    };
                    Some((declared, check.signature_text(candidate)))
                })
                .collect::<Vec<_>>()
        };
        if applicable.is_empty() {
            self.infer_literals(args, arguments);
            // A name that every overload's parameters take by position too
            // is the one problem of the call (D-136).
            let given = match bindings.first() {
                Some(Err(Unbound::AlreadyGiven(arg))) => Some(*arg),
                _ => None,
            }
            .filter(|&arg| {
                bindings.iter().all(
                    |binding| matches!(binding, Err(Unbound::AlreadyGiven(other)) if *other == arg),
                )
            });
            self.errors.push(match given {
                Some(arg) => already_given(args, arg),
                None => TypeError::NoOverload {
                    expr,
                    name: candidates[0].name.to_owned(),
                    candidates: listed(self, &mut (0..candidates.len())),
                },
            });
            return Some(
                recovered_return(candidates, &bindings, args, arguments).unwrap_or(Ty::Error),
            );
        }
        // An argument or a parameter of a type not known yet may be what
        // decides between the overloads, so they are not ranked; the call
        // keeps a type only when they all return it (D-137). An argument of
        // the never type fits every overload alike, and the call never
        // happens, so it is not ranked either.
        let unknown_parameter = applicable.iter().any(|&(index, params)| {
            params
                .iter()
                .any(|&param| !is_known(&candidates[index].params[param].ty))
        });
        let never = arguments
            .iter()
            .any(|argument| matches!(argument, Argument::Typed(Some(Ty::Never))));
        if applicable.len() > 1
            && (unknown_parameter || never || arguments.iter().any(Argument::is_unknown))
        {
            self.infer_literals(args, arguments);
            return common_return(applicable.iter().map(|&(index, _)| &candidates[index]));
        }
        let beats = |&(a, a_params): &(usize, &[usize]), &(b, b_params): &(usize, &[usize])| {
            better(
                (&candidates[a], a_params),
                (&candidates[b], b_params),
                arguments,
            )
        };
        let best = applicable
            .iter()
            .find(|a| applicable.iter().all(|b| a.0 == b.0 || beats(a, b)));
        let Some(&(index, params)) = best else {
            self.infer_literals(args, arguments);
            // The tied overloads, those no other applicable one beats, are
            // the candidates of the error, and lead to the type they all
            // return (D-158). Overloads can beat each other in a cycle, as
            // types that do not convert either way compare equal: then
            // none is unbeaten, and every applicable one is tied.
            let mut tied: Vec<usize> = applicable
                .iter()
                .filter(|a| !applicable.iter().any(|b| a.0 != b.0 && beats(b, a)))
                .map(|&(index, _)| index)
                .collect();
            if tied.is_empty() {
                tied = applicable.iter().map(|&(index, _)| index).collect();
            }
            let tied_signatures = listed(self, &mut tied.iter().copied());
            self.errors.push(TypeError::Ambiguous {
                expr,
                name: candidates[0].name.to_owned(),
                candidates: tied_signatures,
            });
            let ret = common_return(tied.iter().map(|&index| &candidates[index]));
            return Some(ret.unwrap_or(Ty::Error));
        };
        let candidate = &candidates[index];
        for ((arg, argument), &param) in args.iter().zip(arguments).zip(params) {
            self.argument(arg.expr, argument, &candidate.params[param]);
        }
        self.record_call(expr, candidate.origin, params.to_vec());
        Some(candidate.call_type())
    }

    /// Records the calls of the standard library's `Formatter` that the
    /// interpolated string `expr` makes (§7.13), whose `holes` are each
    /// value with its type, in source order. Each hole is written by the
    /// `Write` overload that a call with it as the one argument would call
    /// (§6.9); a hole no overload takes is left for the milestone that
    /// lowers it, and reports nothing here. Nothing is recorded when the
    /// project sees no `Formatter`.
    pub(super) fn interpolation(&mut self, expr: ExprId, holes: &[(ExprId, Option<Ty>)]) {
        if let Some(interpolation) = self.formatter_calls(holes) {
            self.interpolations.insert(expr, interpolation);
        }
    }

    /// The calls of `Formatter` that [`Self::interpolation`] records for
    /// `expr`; `None` when the project sees no `Formatter`, or one without
    /// the members an interpolated string calls.
    fn formatter_calls(&self, holes: &[(ExprId, Option<Ty>)]) -> Option<Interpolation> {
        let project = self.scope.project;
        let &(begin, finish) = formatter(self.db, project).as_ref()?;
        let writer = |ty: Option<&Ty>| *formatter_write(self.db, project, ty?.clone());
        let text = writer(Some(&Ty::String))?;
        let holes = holes.iter().map(|(_, ty)| writer(ty.as_ref())).collect();
        Some(Interpolation {
            begin,
            text,
            holes,
            finish,
        })
    }

    /// Records that the call `expr` calls `callee`, each argument going to
    /// the parameter at its position in `params`.
    fn record_call(&mut self, expr: ExprId, callee: Callee, params: Vec<usize>) {
        self.calls.insert(expr, callee);
        self.arguments.insert(expr, params);
    }

    /// Checks an argument against its parameter's type: a literal takes the
    /// type now, and any other argument was inferred already. A `ref`
    /// argument has exactly the parameter's type (§10.3).
    fn argument(&mut self, expr: ExprId, argument: &Argument, parameter: &Parameter<'_>) {
        match argument {
            Argument::Literal(_) => self.check(expr, &parameter.ty),
            Argument::Typed(found) => {
                self.coerce(expr, found.as_ref(), &parameter.ty, parameter.context());
            }
        }
    }

    /// Whether `expr` is a place `ref` can pass: a local, a field, or an
    /// element. A path that names a constant or a function is not one.
    fn is_place(&self, expr: ExprId) -> bool {
        match &self.body.exprs[expr] {
            Expr::Local(_)
            | Expr::Member {
                optional: false, ..
            }
            | Expr::Index {
                optional: false, ..
            } => true,
            Expr::Path(_) => self
                .resolution
                .value_member(self.db, expr)
                .is_some_and(|member| member.kind == ValueKind::Field),
            _ => false,
        }
    }

    /// A candidate as code declares it, as `Add(a: int, b: int = ...): int`.
    fn signature_text(&self, candidate: &Candidate<'_>) -> String {
        let params: Vec<_> = candidate
            .params
            .iter()
            .map(|param| {
                let mode = match param.mode {
                    ParamMode::Ref => "ref ",
                    ParamMode::Move => "move ",
                    ParamMode::In => "",
                };
                let default = if param.has_default { " = ..." } else { "" };
                let ty = ty_name(self.db, &param.ty);
                format!("{mode}{}: {ty}{default}", param.name)
            })
            .collect();
        let ret = if *candidate.ret == Ty::UNIT {
            String::new()
        } else {
            format!(": {}", ty_name(self.db, &candidate.ret))
        };
        format!("{}({}){ret}", candidate.name, params.join(", "))
    }
}

/// The type that every one of `candidates` returns, `None` when they do
/// not agree, the names of tuple elements aside.
fn common_return<'c, 'a: 'c>(
    mut candidates: impl Iterator<Item = &'c Candidate<'a>>,
) -> Option<Ty> {
    let first = candidates.next()?;
    candidates
        .all(|candidate| same(&candidate.ret, &first.ret))
        .then(|| Ty::clone(&first.ret))
}

/// The type a call of `candidates` that none of them takes keeps (D-158):
/// the one shared by the overloads that take the call's count and names,
/// as `bindings` give them, and every argument that at least one of those
/// takes, or by all of `candidates` when none is left.
fn recovered_return(
    candidates: &[Candidate<'_>],
    bindings: &[Result<Vec<usize>, Unbound>],
    args: &[Arg],
    arguments: &[Argument],
) -> Option<Ty> {
    let bound: Vec<(&Candidate<'_>, &[usize])> = candidates
        .iter()
        .zip(bindings)
        .filter_map(|(candidate, binding)| Some((candidate, binding.as_ref().ok()?.as_slice())))
        .collect();
    let takes = |&(candidate, params): &(&Candidate<'_>, &[usize]), index: usize| {
        takes_argument(
            &candidate.params[params[index]],
            &args[index],
            Some(&arguments[index]),
        )
    };
    let correct: Vec<usize> = (0..args.len())
        .filter(|&index| bound.iter().any(|candidate| takes(candidate, index)))
        .collect();
    let mut left = bound
        .iter()
        .filter(|candidate| correct.iter().all(|&index| takes(candidate, index)))
        .map(|&(candidate, _)| candidate)
        .peekable();
    if left.peek().is_none() {
        return common_return(candidates.iter());
    }
    common_return(left)
}

/// `MR0207` for the named argument `arg`, whose parameter a positional
/// argument already gives.
fn already_given(args: &[Arg], arg: usize) -> TypeError {
    TypeError::NamedArgument {
        arg: args[arg].expr,
        problem: NamedProblem::AlreadyGiven {
            name: args[arg].name.clone().unwrap_or_default(),
        },
    }
}

/// Which parameter of `candidate` each argument goes to: by position, then
/// by name, with omitted parameters taking their defaults (§6.9).
fn bind(candidate: &Candidate<'_>, args: &[Arg]) -> Result<Vec<usize>, Unbound> {
    let mut given = vec![false; candidate.params.len()];
    let mut params = Vec::with_capacity(args.len());
    for (index, arg) in args.iter().enumerate() {
        let param = match &arg.name {
            None if index >= candidate.params.len() => return Err(Unbound::TooMany(index)),
            None => index,
            Some(name) => match candidate
                .params
                .iter()
                .position(|param| param.name == *name)
            {
                Some(param) if given[param] => return Err(Unbound::AlreadyGiven(index)),
                Some(param) => param,
                None => return Err(Unbound::UnknownName(index)),
            },
        };
        given[param] = true;
        params.push(param);
    }
    match candidate
        .params
        .iter()
        .zip(&given)
        .position(|(param, &given)| !given && !param.has_default)
    {
        Some(missing) => Err(Unbound::Missing(missing)),
        None => Ok(params),
    }
}

/// Whether an argument takes its type from its parameter: a lambda, a
/// `new` without a type, or a value with one of those where its own target
/// type goes, a branch of a conditional, an arm of a `match` or an element
/// of a tuple or a collection.
fn takes_target(exprs: &Arena<Expr>, expr: ExprId) -> bool {
    match &exprs[expr] {
        Expr::Lambda(_) | Expr::New { ty: None, .. } => true,
        Expr::Conditional { then, r#else, .. } => {
            takes_target(exprs, *then) || takes_target(exprs, *r#else)
        }
        Expr::Match { arms, .. } => arms.iter().any(|arm| takes_target(exprs, arm.body)),
        Expr::Tuple(elems) => elems.iter().any(|&(_, elem)| takes_target(exprs, elem)),
        Expr::Collection(elems) => elems.iter().any(|&(_, elem)| takes_target(exprs, elem)),
        _ => false,
    }
}

/// What the candidates of a call give an argument that takes its type
/// from its parameter.
enum ArgTarget<'a> {
    /// The type of the parameter it goes to.
    Type(&'a Ty),
    /// Overloads that can take the arguments have parameters of different
    /// types there.
    Differs,
    /// No parameter takes it.
    None,
}

/// The target type of the argument `arg` at `position`: with one function
/// to call, the type of its parameter of that name or at that position;
/// with overloads, the type that every one of them that can take the
/// arguments has there, as `bindings` give them, `None` for one that
/// cannot (§6.9).
fn arg_target<'a>(
    candidates: &'a [Candidate<'_>],
    bindings: &[Option<Vec<usize>>],
    arg: &Arg,
    position: usize,
) -> ArgTarget<'a> {
    if let [only] = candidates {
        let param = match &arg.name {
            Some(name) => only.params.iter().find(|p| p.name == name),
            None => only.params.get(position),
        };
        return param.map_or(ArgTarget::None, |param| ArgTarget::Type(&param.ty));
    }
    let mut types = candidates
        .iter()
        .zip(bindings)
        .filter_map(|(candidate, params)| {
            Some(&*candidate.params[*params.as_ref()?.get(position)?].ty)
        });
    match types.next() {
        Some(first) if types.all(|ty| same(ty, first)) => ArgTarget::Type(first),
        Some(_) => ArgTarget::Differs,
        None => ArgTarget::None,
    }
}

/// Whether `candidate` can take the arguments `args`, which `params` binds
/// to its parameters: each one fits its parameter's mode, and each one
/// whose type is known (`Some` in `arguments`) its type too. An argument
/// that takes its type from its parameter, not typed yet, fits any type.
fn takes_arguments<'b>(
    candidate: &Candidate<'_>,
    args: &[Arg],
    arguments: impl IntoIterator<Item = Option<&'b Argument>>,
    params: &[usize],
) -> bool {
    args.iter()
        .zip(arguments)
        .zip(params)
        .all(|((arg, argument), &param)| takes_argument(&candidate.params[param], arg, argument))
}

/// Whether `parameter` takes the argument `arg`, of type `argument` when it
/// is known: the argument fits the parameter's mode and, when typed, its
/// type.
fn takes_argument(parameter: &Parameter<'_>, arg: &Arg, argument: Option<&Argument>) -> bool {
    mode_fits(parameter.mode, arg.mode) && argument.is_none_or(|argument| fits(argument, parameter))
}

/// Whether an argument written with `given` before it suits a parameter of
/// mode `needs` (§10.3): `ref` exactly for a `ref` parameter, and `in` or
/// `move` only for a parameter of that mode.
fn mode_fits(needs: ParamMode, given: Option<ArgMode>) -> bool {
    match (needs, given) {
        (ParamMode::Ref, given) => given == Some(ArgMode::Ref),
        (_, None) => true,
        (ParamMode::In, Some(given)) => given == ArgMode::In,
        (ParamMode::Move, Some(given)) => given == ArgMode::Move,
    }
}

/// Whether an argument fits `parameter`: its type is exactly the
/// parameter's for `ref` and converts to it otherwise (`Context::accepts`),
/// it is a literal whose value the type holds (§3.5), or its type or the
/// parameter's is not known yet.
fn fits(argument: &Argument, parameter: &Parameter<'_>) -> bool {
    let ty = &parameter.ty;
    if !is_known(ty) || argument.is_unknown() {
        return true;
    }
    match argument {
        Argument::Typed(found) => found
            .as_ref()
            .is_some_and(|found| parameter.context().accepts(found, ty)),
        Argument::Literal(value) => literal_fits(*value, ty),
    }
}

/// Whether a literal, or an operation made only of literals, takes the
/// known type `ty`: a numeric type that holds its value, as for any target
/// (§3.5). The type it would have without a target converts to no other
/// type that does not hold the value, so this is also where it converts.
fn literal_fits(value: Value, ty: &Ty) -> bool {
    let Some(target) = numeric::as_numeric(ty) else {
        return false;
    };
    match value {
        Value::Int(_) | Value::Real(_) => value.of_type(target).is_some(),
        // Too large to compute: MR0010 says so once the call is chosen.
        Value::Overflow | Value::Infinity | Value::OverflowReal => true,
    }
}

/// `Begin` and `Finish` of the standard library's `Formatter` as `project`
/// sees it, which every interpolated string calls (§7.13); `None` when the
/// project sees no `Formatter`, or one without them.
#[salsa::tracked(returns(ref))]
fn formatter(db: &dyn Db, project: Project) -> Option<(ItemId, ItemId)> {
    let formatter = std_item(db, project, "Formatter")?;
    let member = |name| members_named(db, formatter, name).map(|(item, _)| item);
    Some((member("Begin").next()?, member("Finish").next()?))
}

/// The `Write` overload of the standard library's `Formatter`, as
/// `project` sees it, that writes a value of type `ty` (§7.13): the one a
/// call with that value as the one argument calls ([`write_overload`]).
/// The choice depends on the type alone, so a project makes it once for
/// each type its interpolated strings write.
#[salsa::tracked]
fn formatter_write(db: &dyn Db, project: Project, ty: Ty) -> Option<ItemId> {
    let formatter = std_item(db, project, "Formatter")?;
    let writes: Vec<Candidate<'_>> = members_named(db, formatter, "Write")
        .filter_map(|(item, data)| {
            let function = signature(db, item).as_function()?;
            Some(Candidate::of_function(
                Callee::Item(item),
                &data.name,
                function,
            ))
        })
        .collect();
    write_overload(&writes, &ty)
}

/// The overload of `overloads` that a call with one argument of type `ty`
/// calls (§6.9): the applicable one better than every other. `None` when
/// none is, and when `ty` is not known yet or is the never type, which
/// every overload takes alike.
fn write_overload(overloads: &[Candidate<'_>], ty: &Ty) -> Option<ItemId> {
    let argument = Argument::Typed(Some(ty.clone()));
    if argument.is_unknown() || *ty == Ty::Never {
        return None;
    }
    // A call the compiler adds has no expression of its own; binding and
    // applicability read only an argument's name and mode.
    let args = [Arg {
        name: None,
        mode: None,
        expr: ExprId::from_raw(RawIdx::from_u32(0)),
    }];
    let arguments = std::slice::from_ref(&argument);
    let applicable: Vec<(&Candidate<'_>, Vec<usize>)> = overloads
        .iter()
        .filter_map(|candidate| {
            let params = bind(candidate, &args).ok()?;
            takes_arguments(candidate, &args, [Some(&argument)], &params)
                .then_some((candidate, params))
        })
        .collect();
    let (best, _) = applicable.iter().find(|(a, a_params)| {
        applicable.iter().all(|(b, b_params)| {
            std::ptr::eq(*a, *b) || better((a, a_params), (b, b_params), arguments)
        })
    })?;
    best.origin.item()
}

/// Whether the applicable candidate `a` is better than `b` (§6.9): no
/// argument converts worse to it and one converts better, or, when neither
/// is better that way, it needs no default and the other does.
fn better(
    (a, a_params): (&Candidate<'_>, &[usize]),
    (b, b_params): (&Candidate<'_>, &[usize]),
    arguments: &[Argument],
) -> bool {
    let mut some_better = false;
    for (index, argument) in arguments.iter().enumerate() {
        let pa = &a.params[a_params[index]].ty;
        let pb = &b.params[b_params[index]].ty;
        match compare(argument, pa, pb) {
            Ordering::Less => return false,
            Ordering::Greater => some_better = true,
            Ordering::Equal => {}
        }
    }
    if some_better {
        return true;
    }
    let defaults =
        |candidate: &Candidate<'_>, params: &[usize]| candidate.params.len() > params.len();
    !defaults(a, a_params) && defaults(b, b_params)
}

/// Whether an argument's conversion to `pa` is better (`Greater`) than to
/// `pb`, or worse (§6.9). A literal takes any numeric type that holds its
/// value (§3.5), and a conversion of its natural type under §5.10 ranks
/// above taking a type only as a literal. Within a rank, a conversion to
/// `pa` is better when `pa` converts to `pb` and not back. That gives the
/// identity first too: the natural type converts to every type its rank
/// holds, and none of them converts back.
fn compare(argument: &Argument, pa: &Ty, pb: &Ty) -> Ordering {
    let natural = argument.natural();
    let rank = |ty: &Ty| match &natural {
        Some(natural) if converts(natural, ty) => 0,
        _ => 1,
    };
    match rank(pb).cmp(&rank(pa)) {
        Ordering::Equal => match (converts(pa, pb), converts(pb, pa)) {
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => Ordering::Equal,
        },
        order => order,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::Primitive;

    #[test]
    fn markers_suit_their_modes() {
        assert!(mode_fits(ParamMode::Ref, Some(ArgMode::Ref)));
        assert!(!mode_fits(ParamMode::Ref, None));
        assert!(!mode_fits(ParamMode::Ref, Some(ArgMode::In)));
        assert!(mode_fits(ParamMode::In, None));
        assert!(mode_fits(ParamMode::In, Some(ArgMode::In)));
        assert!(!mode_fits(ParamMode::In, Some(ArgMode::Ref)));
        assert!(!mode_fits(ParamMode::In, Some(ArgMode::Move)));
        assert!(mode_fits(ParamMode::Move, Some(ArgMode::Move)));
        assert!(mode_fits(ParamMode::Move, None));
        assert!(!mode_fits(ParamMode::Move, Some(ArgMode::In)));
    }

    #[test]
    fn a_literal_takes_a_type_that_holds_it() {
        let int = Ty::Primitive(Primitive::Int);
        let byte = Ty::Primitive(Primitive::Byte);
        let float = Ty::Primitive(Primitive::Float);
        let double = Ty::Primitive(Primitive::Double);
        let long = Ty::Primitive(Primitive::Long);
        assert!(literal_fits(Value::Int(1), &byte));
        assert!(!literal_fits(Value::Int(300), &byte));
        assert!(literal_fits(Value::Int(3_000_000_000), &long));
        assert!(literal_fits(Value::Real(1.5), &float));
        assert!(literal_fits(Value::Real(1.5), &double));
        assert!(!literal_fits(Value::Real(1.5), &int));
        assert!(!literal_fits(Value::Real(1e39), &float));
        assert!(literal_fits(Value::Overflow, &int));
        assert!(!literal_fits(Value::Int(1), &Ty::String));
        // An integer that is not exact in a `float` would be an `int`.
        assert!(!literal_fits(Value::Int(16_777_217), &float));
        assert!(literal_fits(Value::Int(16_777_217), &double));
    }

    #[test]
    fn only_a_declaration_has_an_item() {
        let local = LocalId::from_raw(la_arena::RawIdx::from_u32(0));
        assert_eq!(Callee::Local(local).item(), None);
    }
}
