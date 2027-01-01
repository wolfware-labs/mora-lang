//! The types of a body's expressions and locals (§5.10, §7, §14.5).
//!
//! [`infer`] checks one body bidirectionally: a declared type, a parameter
//! type, a return type or a condition is the expected type of the
//! expression it applies to, and flows into literals, tuples and `c ? a : b`;
//! every other expression gets its type from its parts. A value converts to
//! the type expected of it only as §5.10 allows; until the standard library
//! brings `IFrom`, the numeric rows of §5.10 are a table in the checker
//! (D-135).
//!
//! What a later milestone gives meaning to (calls, lambdas, `new`, `match`,
//! patterns, collections, options, names of the standard library, and the
//! types of [`Ty::Unsupported`]) has no type yet: [`Inference::expr`] gives
//! `None` for it. An expression of unknown type, or of [`Ty::Error`], is
//! never the cause of a diagnostic, so nothing is reported twice and
//! nothing is reported about code this milestone does not check.
//!
//! An expression with a mistake keeps its diagnostic and gets a recovered
//! type when one is known without guessing (§14.5, D-158, D-159): the type
//! its call's candidates lead to, or else the type expected at its
//! position; with neither it has [`Ty::Error`]. A member, an operator or
//! a call of a member built on the mistake, as `cout.Length` or
//! `n + cout`, has no type, while a call of a function keeps its return
//! type and a tuple or a conditional takes its target type. A recovered
//! type is never the cause of a diagnostic of its own either: what it
//! leads to would be reported once the first mistake is fixed.

mod check;
mod constant;
mod diagnostic;
mod numeric;

use la_arena::ArenaMap;
use mora_span::{Db, Project, SourceFile};
use rustc_hash::FxHashMap;

use crate::arena::arena_index;
use crate::bodies::{ArgMode, BinaryOp, BodyOwner, ExprId, LocalId, StmtId, TypeId, UnaryOp};
use crate::defs::ItemId;
use crate::extensions::ExtensionMemberId;
use crate::items::Visibility;
use crate::report::Declared;
use crate::resolve::{Resolved, Scope, item_data};
use crate::ty::{Construct, FnSignature, ParamMode, Primitive, TupleElem, Ty, Unsupported};

pub use constant::literal_constant;
pub(crate) use diagnostic::{Source, type_error};

/// The types of a body's expressions and locals, and what is wrong with
/// them. It holds no text range, so an edit in another body leaves it
/// equal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inference {
    /// The type of each expression, indexed like [`crate::Body::exprs`].
    exprs: Vec<Option<Ty>>,
    /// The type of each local, indexed like [`crate::Body::locals`].
    locals: Vec<Option<Ty>>,
    /// The function each call that is checked calls.
    calls: FxHashMap<ExprId, Callee>,
    /// The extension members each call left unchecked could call.
    unchecked_extensions: FxHashMap<ExprId, Vec<ExtensionMemberId>>,
    /// The calls of `Formatter` each interpolated string makes.
    interpolations: FxHashMap<ExprId, Interpolation>,
    /// The parameter each argument of a checked call goes to.
    arguments: FxHashMap<ExprId, Vec<usize>>,
    /// The value of each operation made only of literals that took a target
    /// type and fits it.
    constants: FxHashMap<ExprId, Constant>,
    /// The value of each number literal and negated number literal.
    literals: ArenaMap<ExprId, Constant>,
    /// The conversion applied to each expression that changes type.
    conversions: FxHashMap<ExprId, Conversion>,
    /// The conversion applied to an element of a value that an assignment
    /// deconstructs, by the value and the element's position.
    element_conversions: FxHashMap<(ExprId, u32), Conversion>,
    /// The type errors, in the order they were found.
    pub(crate) errors: Vec<TypeError>,
    /// For top-level statements, the type the generated `Main` returns: the
    /// type of its first `return` value, as a `Result` with a `?` in the
    /// statements (§4.6).
    entry_ret: Option<Ty>,
}

/// The value of an operation made only of literals that takes its target
/// type (§3.5): the exact result, converted to that type. It is the
/// operation's value, to be used as is: evaluating the operators in the
/// target type could give another result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Constant {
    /// A value of an integer type.
    Int(i128),
    /// A value of `float` or `double`, as the bits of the `double` that
    /// holds it, exactly for a `float` too.
    Real(u64),
}

impl std::fmt::Display for Constant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Constant::Int(value) => write!(f, "{value}"),
            Constant::Real(bits) => write!(f, "{}", f64::from_bits(*bits)),
        }
    }
}

/// The text of a real constant of type `ty`, as it is written in code: the
/// shortest digits that give the value back in `ty`, so a `float` that holds
/// the nearest value to `0.1` prints `0.1`, and always with a decimal point
/// when the value is whole, as `5.0`. Infinity and not-a-number print as
/// `inf`, `-inf` and `NaN`.
pub fn real_text(bits: u64, ty: Primitive) -> String {
    let value = f64::from_bits(bits);
    let mut text = if ty == Primitive::Float {
        // A `float` constant is stored as the `double` that holds it exactly.
        (value as f32).to_string()
    } else {
        value.to_string()
    };
    if text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'-')
    {
        text.push_str(".0");
    }
    text
}

/// How a value changes type where inference converts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversionKind {
    /// A widening that needs no cast (§5.10, §7.12).
    Implicit,
    /// A numeric conversion that a cast writes, or that a compound
    /// assignment applies to its result.
    Numeric,
}

/// A conversion of an expression's value to another type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversion {
    /// The type the value converts to.
    pub to: Ty,
    /// How the conversion comes about.
    pub kind: ConversionKind,
}

impl Inference {
    /// The return type of the generated `Main` of top-level statements, as
    /// their `return` statements and `?` operators give it; `None` when
    /// they have neither.
    pub fn entry_return(&self) -> Option<&Ty> {
        self.entry_ret.as_ref()
    }

    /// The conversion applied to the value of `expr`, when it changes type:
    /// to the type its context expects, to the promoted type of its
    /// operation, or by a cast. A compound assignment carries the cast
    /// back of its result to the type of its place.
    ///
    /// An expression has at most one record. A written cast `(T)x` always
    /// records `x`, even when `x` has type `T`. In `x op= y`, the record on
    /// `x` applies to reading `x`, never to the place that is stored. A
    /// tuple is never recorded as a whole: the elements of a value that an
    /// assignment deconstructs are in [`Inference::element_conversion`].
    pub fn conversion(&self, expr: ExprId) -> Option<&Conversion> {
        self.conversions.get(&expr)
    }

    /// The conversion of an element of `value`, the tuple that the
    /// assignment `(a, (b, c)) = value` deconstructs, when the element
    /// changes type on its way to its place. `index` counts the places that
    /// receive an element, depth first: `a` is 0, `b` is 1 and `c` is 2. A
    /// discard `_` counts as a place too. When the value is a tuple literal
    /// with a tuple in it, as in `(a, (b, c)) = (x, t)`, the nested part is
    /// deconstructed on its own: its conversions are keyed by `t`, and its
    /// indices restart at 0.
    pub fn element_conversion(&self, value: ExprId, index: u32) -> Option<&Conversion> {
        self.element_conversions.get(&(value, index))
    }

    /// What the call `call` calls, when the call is checked: the overload
    /// that overload resolution chose, or the one function of its name.
    pub fn callee(&self, call: ExprId) -> Option<Callee> {
        self.calls.get(&call).copied()
    }

    /// The extension members that the call `call` could call, when one of
    /// them is generic, `async` or has a `params` parameter, which leaves
    /// the call unchecked and without a callee (D-137); empty for any other
    /// call.
    pub fn unchecked_extensions(&self, call: ExprId) -> &[ExtensionMemberId] {
        self.unchecked_extensions
            .get(&call)
            .map_or(&[][..], Vec::as_slice)
    }

    /// The calls of `Formatter` that the interpolated string `expr` makes
    /// (§7.13); `None` for any other expression, and when the project sees
    /// no standard library that declares `Formatter`.
    pub fn interpolation(&self, expr: ExprId) -> Option<&Interpolation> {
        self.interpolations.get(&expr)
    }

    /// The parameter of [`Inference::callee`] that each argument of the
    /// call `call` goes to, by position, in the order of the arguments: a
    /// named argument goes to the parameter of its name (§6.9). A parameter
    /// no argument goes to takes its default value. `None` when the call is
    /// not checked.
    pub fn arguments(&self, call: ExprId) -> Option<&[usize]> {
        self.arguments.get(&call).map(Vec::as_slice)
    }

    /// The value of `expr` when it is an operation made only of literals
    /// that took its target type (§3.5): what the operation evaluates to.
    pub fn constant(&self, expr: ExprId) -> Option<Constant> {
        self.constants.get(&expr).copied()
    }

    /// The value of `expr` when it is a number literal, or `-` before one
    /// (§3.5), as the type inference gave it holds it. A literal whose
    /// value its type does not hold, which is reported, has none. The
    /// literals of an operation that has a [`Inference::constant`] have no
    /// value of their own.
    pub fn literal(&self, expr: ExprId) -> Option<Constant> {
        self.literals.get(expr).copied()
    }

    /// The type of `expr`: `None` while it is unknown, because a later
    /// milestone gives it meaning or it is a member or an operator built on
    /// a mistake, as `cout.Length` is, and [`Ty::Error`] when a diagnostic
    /// says why it has none. An expression with a diagnostic may also have a known
    /// type, the one recovered for it (§14.5).
    pub fn expr(&self, expr: ExprId) -> Option<&Ty> {
        self.exprs.get(arena_index(expr))?.as_ref()
    }

    /// The type of `local`: the declared one, or that of its initializer.
    /// `None` while it is unknown, as for [`Inference::expr`].
    pub fn local(&self, local: LocalId) -> Option<&Ty> {
        self.locals.get(arena_index(local))?.as_ref()
    }
}

/// What a name that the creation of a struct assigns names instead of an
/// instance field (`MR0147`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotAField {
    /// No member of the struct.
    Unknown,
    /// A getter.
    Getter,
    /// A `static` field.
    Static,
    /// A constant.
    Constant,
}

/// What a static member, a field initializer or a member of a nested type
/// uses that needs a value it does not have (`MR0149`, `MR0152`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InstanceUse {
    /// `this`.
    This,
    /// An instance member of the type, or of a type around it, found by
    /// its bare name.
    Member { kind: InstanceMember, name: String },
}

/// What kind of instance member an [`InstanceUse::Member`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstanceMember {
    /// A field stored in each value.
    Field,
    /// A getter.
    Getter,
    /// A method.
    Method,
}

impl InstanceMember {
    /// What a message calls it.
    pub(crate) fn word(self) -> &'static str {
        match self {
            InstanceMember::Field => "field",
            InstanceMember::Getter => "getter",
            InstanceMember::Method => "method",
        }
    }
}

/// What the left side of an assignment, or the operand of a step, is
/// instead of a place (`MR0186`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotAPlace {
    /// A method or a function.
    Function,
    /// A getter, which has no setter.
    Getter,
    /// A constant.
    Constant,
    /// An enum member or a union case.
    Case,
    /// The result of a call.
    Call,
    /// A field of a struct value that is not a place itself.
    FieldOfValue,
    /// `_`, which only the left side of a plain `=` discards to.
    Discard,
    /// Any other value, as a literal or an operation.
    Value,
}

impl NotAPlace {
    /// What the message calls it.
    pub(crate) fn what(self) -> &'static str {
        match self {
            NotAPlace::Function => "a method or a function",
            NotAPlace::Getter => "a getter, which has no setter",
            NotAPlace::Constant => "a constant",
            NotAPlace::Case => "an enum member or a union case",
            NotAPlace::Call => "the result of a call",
            NotAPlace::FieldOfValue => "a field of a value that is not a place",
            NotAPlace::Discard => "`_`, which only `=` assigns to",
            NotAPlace::Value => "a value",
        }
    }
}

/// Why a `new` has nothing to create (`MR0154`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NewTarget {
    /// Its place gives it no target type.
    Missing,
    /// It is an argument of a call of `name`, whose overloads that can
    /// take the arguments have parameters of different types there.
    Overloads { name: String },
    /// Its target type is this one, which is no struct and no class.
    NotCreatable(Ty),
    /// It is not without a type after all: the type written is this one,
    /// which is no struct and no class.
    Written(Ty),
}

/// The first `?` of the top-level statements, which makes the generated
/// `Main` return a `Result` (§4.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Propagated {
    /// The `?` expression.
    pub(crate) expr: ExprId,
    /// The error type of its operand, when the checker sees it.
    pub(crate) error: Option<Ty>,
}

/// A type error in a body, by the expression it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TypeError {
    /// `expr` is of type `found` where `expected` is expected, and `found`
    /// does not convert to it (`MR0203`).
    Mismatch {
        expr: ExprId,
        expected: Ty,
        found: Ty,
        context: Context,
    },
    /// The `return;` statement `stmt` gives no value where the generated
    /// `Main` of top-level statements returns `expected`, which an earlier
    /// `return` gave it (`MR0203`).
    MissingValue { stmt: StmtId, expected: Ty },
    /// The `return` statement `stmt`, the first of the top-level statements
    /// with a value, gives the generated `Main` a type that an entry point
    /// cannot return (`MR0120`): `ty`, the value's type, or with a `?` in
    /// the statements, `propagate`, a `Result` of it, unless the value is a
    /// `Result` already. `ty` is `None` for a lambda, whose type is a
    /// function's.
    EntryReturn {
        stmt: StmtId,
        ty: Option<Ty>,
        propagate: Option<Propagated>,
    },
    /// The literal `expr`, a negated literal or an expression made only of
    /// literals, does not fit `ty`, or no integer type when `ty` is `None`
    /// (`MR0010`).
    Literal { expr: ExprId, ty: Option<Primitive> },
    /// The binary operator of `expr`, an operation or a compound
    /// assignment, is not defined for its operands `lhs` and `rhs`, of
    /// types `lhs_ty` and `rhs_ty` (`MR0204`).
    Binary {
        expr: ExprId,
        op: BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
        lhs_ty: Ty,
        rhs_ty: Ty,
    },
    /// The operand `operand` of `op`, `&&` or `||`, is of type `ty`, not
    /// `bool` (`MR0204`). No type can declare these operators (§6.9), so
    /// each operand is checked on its own.
    Logical {
        op: BinaryOp,
        operand: ExprId,
        ty: Ty,
    },
    /// The prefix or postfix operator of `expr` is not defined for its
    /// operand, of type `ty` (`MR0204`); `++` and `--` are the prefix forms.
    Unary {
        expr: ExprId,
        op: UnaryOp,
        operand: ExprId,
        ty: Ty,
    },
    /// The cast `expr` of `operand` converts between types that are not
    /// both numeric (`MR0204`).
    Cast {
        expr: ExprId,
        operand: ExprId,
        from: Ty,
        to: Ty,
    },
    /// A call of one declaration, `signature`, with an argument too many,
    /// `expr`, or without an argument for the parameter `missing`, the call
    /// `expr` (`MR0205`).
    Arity {
        expr: ExprId,
        signature: String,
        missing: Option<String>,
    },
    /// The argument `arg` of a call of one declaration, `signature`, is
    /// written with the marker `given` where its parameter `param` has the
    /// mode `needs` (`MR0205`); `fixable` when writing `ref` before it
    /// would fix the call, because it is a place of a fitting type.
    Mode {
        arg: ExprId,
        signature: String,
        param: String,
        needs: ParamMode,
        given: Option<ArgMode>,
        fixable: bool,
    },
    /// No overload named `name` is applicable to the call `expr`; each
    /// candidate with its signature (`MR0205`).
    NoOverload {
        expr: ExprId,
        name: String,
        candidates: Vec<(Declared, String)>,
    },
    /// Of the overloads named `name` applicable to the call `expr`, none is
    /// better than the others; each tied one, which no other applicable
    /// overload beats, or each applicable one when they beat each other in
    /// a cycle, with its signature (`MR0206`).
    Ambiguous {
        expr: ExprId,
        name: String,
        candidates: Vec<(Declared, String)>,
    },
    /// The named argument `arg`, or the positional one after a named one,
    /// is wrong (`MR0207`).
    NamedArgument { arg: ExprId, problem: NamedProblem },
    /// The callee `expr` has the type `ty`, which is not a function type
    /// (`MR0208`).
    NotCallable { expr: ExprId, ty: Ty },
    /// The member access `expr` of `name` finds extension members of more
    /// than one block at one level of the lookup (`MR0128`, §6.9).
    AmbiguousExtension {
        expr: ExprId,
        name: String,
        candidates: Vec<ExtensionMemberId>,
    },
    /// The memberwise creation `expr` of a struct, `ty`, does not assign
    /// the field `field`, which has no initializer (`MR0143`).
    MissingField { expr: ExprId, ty: Ty, field: String },
    /// The memberwise creation `expr` of a struct, `ty`, is not available
    /// here: its field `field`, which has no initializer, has the
    /// visibility `visibility` and is not visible from the body (`MR0144`).
    NoMemberwise {
        expr: ExprId,
        ty: Ty,
        field: String,
        visibility: Visibility,
    },
    /// `expr`, in `from`, creates the struct `item`, written `written` or,
    /// when `None`, the target type, with braces alone, while it is
    /// positional or declares a constructor, which turns memberwise creation
    /// off (`MR0153`). `writable` is set when every name in the braces is a
    /// field that the body may write after a constructor, so calling one
    /// keeps them valid.
    MemberwiseOff {
        expr: ExprId,
        item: ItemId,
        written: Option<TypeId>,
        from: Scope,
        writable: bool,
    },
    /// The creation of the struct `item` assigns `value` to its field
    /// `name`, the value member at `index`, which is not visible from
    /// `from` (`MR0129`). `fixable` is set when widening the field makes
    /// the assignment valid and no earlier assignment of the creation names
    /// the field, which would carry the fix.
    HiddenField {
        value: ExprId,
        item: ItemId,
        index: u32,
        name: String,
        from: Scope,
        fixable: bool,
    },
    /// The creation of the struct `ty`, memberwise or, when `memberwise`
    /// is not set, after a constructor call, assigns `value` to `name`,
    /// which is not an instance field of it but `member`; for a name that
    /// is no member, `suggestion` is the closest field, one not assigned
    /// yet in memberwise creation (`MR0147`).
    NotAField {
        value: ExprId,
        ty: Ty,
        name: String,
        member: NotAField,
        suggestion: Option<String>,
        memberwise: bool,
    },
    /// `expr` passes arguments to a constructor of the struct `ty`, which
    /// declares none and is not positional (`MR0205`).
    NoConstructor { expr: ExprId, ty: Ty },
    /// `expr`, a `new`, has no type that `new` can create (`MR0154`).
    NewTarget { expr: ExprId, problem: NewTarget },
    /// The memberwise creation of the struct `ty` assigns `value` to the
    /// field `name` again: `first` is the value of its first assignment,
    /// and `previous` the value written just before `value` (`MR0148`).
    RepeatedField {
        value: ExprId,
        first: ExprId,
        previous: ExprId,
        ty: Ty,
        name: String,
    },
    /// The body of a static member uses `this` or an instance member at
    /// `expr`, which names it (`MR0149`).
    StaticThis { expr: ExprId, used: InstanceUse },
    /// A member of the type `nested` uses, at `expr`, the instance `kind`
    /// `name` of `outer`, a type it is nested in, which needs a value of
    /// `outer` that it does not have (`MR0149`). Never `this`, which is a
    /// value of `nested`.
    NestedThis {
        expr: ExprId,
        kind: InstanceMember,
        name: String,
        outer: String,
        nested: String,
    },
    /// The initializer of the instance field `field` uses `this` or an
    /// instance member at `expr`, which names it (`MR0152`).
    InitializerThis {
        expr: ExprId,
        used: InstanceUse,
        field: String,
    },
    /// The assignment `expr` is used as a value (`MR0185`); `split` is the
    /// statement of a block it is the value of, when a fix can write it as a
    /// statement before that one.
    AssignmentValue { expr: ExprId, split: Option<ExprId> },
    /// `expr` names a type or a namespace, `named`, where a value is
    /// expected (`MR0127`).
    TypeAsValue { expr: ExprId, named: Resolved },
    /// `expr`, a type keyword, stands where a value is expected (`MR0127`).
    TypeKeywordAsValue { expr: ExprId },
    /// `expr`, the left side of an assignment or the operand of a step, is
    /// not a place (`MR0186`).
    NotAPlace { expr: ExprId, problem: NotAPlace },
    /// The member access `expr` of `name` on a value of the struct `ty`,
    /// which neither the struct nor an extension block declares, with the
    /// closest visible member's name as `suggestion` (`MR0127`, §6.9).
    UnknownMember {
        expr: ExprId,
        ty: ItemId,
        name: String,
        suggestion: Option<String>,
    },
    /// The callee `expr` names methods of a value, or the member access
    /// `expr` an extension member, none of which is visible from `from`;
    /// `declared` is the first (`MR0129`).
    NotVisible {
        expr: ExprId,
        declared: Declared,
        from: Scope,
    },
}

/// What is wrong with an argument's name (`MR0207`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NamedProblem {
    /// A positional argument after a named one.
    AfterNamed,
    /// A name given twice.
    Duplicate { name: String },
    /// A name the function `function` has no parameter for.
    Unknown { name: String, function: String },
    /// A name for a parameter given by position too.
    AlreadyGiven { name: String },
}

/// What a checked call calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Callee {
    /// A function or a method, by its declaration.
    Item(ItemId),
    /// A local function of the body.
    Local(LocalId),
    /// A method or a getter of an extension block (§6.9): a call of the
    /// method, or a read of the getter by the member access itself. The
    /// receiver is its first argument.
    Extension(ExtensionMemberId),
}

/// The calls of the standard library's `Formatter` that an interpolated
/// string makes (§7.13): `Begin`, one `Write` per part in source order,
/// and `Finish`, which gives the string. Each hole is evaluated before
/// `Begin`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interpolation {
    /// `Formatter.Begin`.
    pub begin: ItemId,
    /// The `Write` overload that writes a literal part, the one of
    /// `string`.
    pub text: ItemId,
    /// The `Write` overload that writes each hole, in source order, chosen
    /// by the rules of overloads (§6.9): `None` when no overload takes the
    /// hole's type, as for a struct, or the type is not known yet or is
    /// the never type.
    pub holes: Vec<Option<ItemId>>,
    /// `Formatter.Finish`.
    pub finish: ItemId,
}

impl Callee {
    /// The declaration of a [`Callee::Item`].
    pub fn item(self) -> Option<ItemId> {
        match self {
            Callee::Item(item) => Some(item),
            Callee::Local(_) | Callee::Extension(_) => None,
        }
    }
}

/// What expects the type of a [`TypeError::Mismatch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Context {
    /// A declared, parameter, return or field type.
    Value,
    /// A condition, which expects `bool`.
    Condition,
    /// A `ref` argument, which has exactly its parameter's type (§10.3).
    Ref,
    /// The other branch of `c ? a : b`, which gives the expected type.
    Branch(ExprId),
}

impl Context {
    /// Whether a value of type `found` stands where it expects `expected`:
    /// a `ref` argument has exactly its parameter's type (§10.3), and any
    /// other value converts to the expected type (§5.10).
    fn accepts(self, found: &Ty, expected: &Ty) -> bool {
        match self {
            Context::Ref => same(found, expected),
            Context::Value | Context::Condition | Context::Branch(_) => converts(found, expected),
        }
    }
}

/// Checks the body of `owner` and gives the types of its expressions and
/// locals.
#[salsa::tracked(returns(ref))]
pub fn infer(db: &dyn Db, project: Project, file: SourceFile, owner: BodyOwner) -> Inference {
    check::infer_body(db, project, file, owner)
}

/// The type errors of the body of `owner`, found by checking it again
/// rather than through [`infer`]. The diagnostics of a file run once per
/// edit of that file, and each body's memo of [`infer`] would otherwise be
/// one more memo that every later revision has to verify.
pub(crate) fn type_errors(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Vec<TypeError> {
    check::infer_body(db, project, file, owner).errors
}

/// Whether everything about `ty` is known, so that a diagnostic can be
/// about it, or a later pass hold a value of it: an unsupported type or an
/// error inside it makes it unknown.
pub fn is_known(ty: &Ty) -> bool {
    match ty {
        Ty::Primitive(_) | Ty::String | Ty::Struct(_) | Ty::Never => true,
        Ty::Tuple(elems) => elems.iter().all(|elem| is_known(&elem.ty)),
        Ty::Unsupported(_) | Ty::Error => false,
    }
}

/// Whether an entry point may return `ty` (§4.6): `()`, `int`, or
/// `Result<(), E>` or `Result<int, E>`. A call that does not return gives
/// no value to check, and a type with an error has been reported already.
///
/// Until the standard library declares it (M3.7), a `Result` is the external
/// type that waits for the row `Std.Result`: one whose first argument is
/// `()` or `int`, or whose arguments the checker does not see, is accepted.
/// Every other external type is not a `Result`, whatever its arguments.
pub fn is_entry_return(ty: &Ty) -> bool {
    match ty {
        Ty::Unsupported(Unsupported {
            construct: Construct::External(row),
            parts,
            ..
        }) => {
            row.row().path == RESULT
                && match parts.as_slice() {
                    [] => true,
                    [ok, _] => is_exit_value(ok),
                    _ => false,
                }
        }
        _ => matches!(ty, Ty::Never) || is_exit_value(ty),
    }
}

/// The path of the standard library's `Result` (§15.1), the row an
/// entry point's external return type waits for.
const RESULT: &str = "Std.Result";

/// Whether an entry point may return a value of `ty`, by itself or as the
/// value of its `Result` (§4.6): `()` or `int`, or a type with an error,
/// reported already.
fn is_exit_value(ty: &Ty) -> bool {
    matches!(ty, Ty::Error | Ty::Primitive(Primitive::Int)) || same(ty, &Ty::UNIT)
}

/// Whether two types are the same, the names of tuple elements aside: the
/// names only label the elements, so `(Left: int, Right: int)` holds
/// `(1, 2)` (§5.5).
pub fn same(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Tuple(a), Ty::Tuple(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(&a.ty, &b.ty))
        }
        _ => a == b,
    }
}

/// The key for type equality under [`same`]. Only a tuple's elements
/// recurse. Names under a different type constructor remain significant.
pub(crate) fn unnamed(ty: &Ty) -> Ty {
    match ty {
        Ty::Tuple(elements) => Ty::Tuple(
            elements
                .iter()
                .map(|element| TupleElem {
                    name: None,
                    ty: unnamed(&element.ty),
                })
                .collect(),
        ),
        Ty::Primitive(_)
        | Ty::String
        | Ty::Struct(_)
        | Ty::Unsupported(_)
        | Ty::Error
        | Ty::Never => ty.clone(),
    }
}

/// The parameter types in declaration order (§6.9, §13.7). Modes,
/// defaults, the return type and `static` do not distinguish overloads.
/// A generic function (§8.1) or one with an unresolved parameter type
/// has no key. It conflicts with no other function, but still conflicts
/// with any other kind of declaration of the same name.
pub(crate) fn parameter_key(function: &FnSignature) -> Option<Vec<Ty>> {
    if function.is_generic || function.params.iter().any(|param| param.ty.has_error()) {
        return None;
    }
    Some(
        function
            .params
            .iter()
            .map(|param| unnamed(&param.ty))
            .collect(),
    )
}

/// Two generic functions without keys do not conflict.
#[cfg(test)]
pub(crate) fn same_parameter_types(a: Option<&[Ty]>, b: Option<&[Ty]>) -> bool {
    a.is_some() && a == b
}

/// Whether a value of `from` converts implicitly to `to` (§5.10): the same
/// type, one of the numeric rows, or the never type, which converts to
/// every type (§11.4).
pub(crate) fn converts(from: &Ty, to: &Ty) -> bool {
    match (from, to) {
        (Ty::Never, _) => true,
        (Ty::Primitive(from), Ty::Primitive(to)) => numeric::converts(*from, *to),
        _ => same(from, to),
    }
}

/// Whether a value of the primitive type `from` converts implicitly to `to`
/// (§5.10): the same type, an integer type to a wider one of the same
/// signedness or a wider signed one, an integer type to `float` or `double`
/// where every value is exact, and `float` to `double`. Nothing converts to
/// or from `nint` or `nuint` but themselves.
pub fn converts_implicitly(from: Primitive, to: Primitive) -> bool {
    numeric::converts(from, to)
}

/// `ty` as code writes it, as messages and the HIR dump show it.
pub fn ty_name(db: &dyn Db, ty: &Ty) -> String {
    match ty {
        Ty::Primitive(primitive) => primitive.keyword().to_owned(),
        Ty::String => "string".to_owned(),
        Ty::Tuple(elems) => tuple_name(elems, |ty| ty_name(db, ty)),
        Ty::Struct(item) => item_data(db, *item).name.clone(),
        Ty::Unsupported(_) | Ty::Error => "_".to_owned(),
        Ty::Never => "!".to_owned(),
    }
}

/// The tuple type of `elems` as code writes it, each element's type as
/// `name` shows it.
fn tuple_name(elems: &[TupleElem], name: impl Fn(&Ty) -> String) -> String {
    let mut parts: Vec<String> = elems
        .iter()
        .map(|elem| match &elem.name {
            Some(label) => format!("{label}: {}", name(&elem.ty)),
            None => name(&elem.ty),
        })
        .collect();
    if let [only] = parts.as_mut_slice() {
        only.push(',');
    }
    format!("({})", parts.join(", "))
}

#[cfg(test)]
mod tests;
