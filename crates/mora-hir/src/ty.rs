use crate::defs::ItemId;
use crate::items::Visibility;
use crate::library::LibraryRowId;

/// A type (§5.1).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    /// A primitive type of §5.2 other than `()`.
    Primitive(Primitive),
    /// `string` (§5.3).
    String,
    /// A tuple (§5.5). The empty tuple is the unit type `()`.
    Tuple(Vec<TupleElem>),
    /// A struct, by its declaration (§6.2).
    Struct(ItemId),
    /// A type that a later part of the compiler gives meaning to.
    Unsupported(Unsupported),
    /// A type that could not be lowered; a diagnostic says why.
    Error,
    /// The never type of §11.4: the type of a call that does not return
    /// (D-138). It converts to every type and cannot be written.
    Never,
}

impl Ty {
    /// The unit type `()`, the empty tuple.
    pub const UNIT: Ty = Ty::Tuple(Vec::new());

    /// Whether this type or one of its parts failed to lower.
    pub(crate) fn has_error(&self) -> bool {
        match self {
            Ty::Error => true,
            Ty::Tuple(elems) => elems.iter().any(|elem| elem.ty.has_error()),
            Ty::Unsupported(ty) => ty.parts.iter().any(Ty::has_error),
            Ty::Primitive(_) | Ty::String | Ty::Struct(_) | Ty::Never => false,
        }
    }

    /// The struct this type is; `None` for another type.
    pub fn as_struct(&self) -> Option<ItemId> {
        match self {
            Ty::Struct(item) => Some(*item),
            _ => None,
        }
    }

    /// A type of the standard library it does not declare yet
    /// ([`Construct::External`]), waiting for `row`, with the generic
    /// arguments `parts`, as [`Ty::as_external`] gives them back.
    pub(crate) fn external(row: LibraryRowId, parts: Vec<Ty>) -> Ty {
        Ty::Unsupported(Unsupported {
            construct: Construct::External(row),
            item: None,
            parts,
        })
    }

    /// The parts of this type when it is a type of the standard library
    /// it does not declare yet ([`Construct::External`]); `None` for
    /// another type.
    pub fn as_external(&self) -> Option<&[Ty]> {
        match self {
            Ty::Unsupported(Unsupported {
                construct: Construct::External(_),
                parts,
                ..
            }) => Some(parts),
            _ => None,
        }
    }
}

/// The primitive types of §5.2, by keyword.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Primitive {
    Bool,
    Byte,
    SByte,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    NInt,
    NUInt,
    Float,
    Double,
    Char,
}

impl Primitive {
    /// Whether it is a numeric type: an integer type, `float` or `double`.
    pub fn is_numeric(self) -> bool {
        !matches!(self, Primitive::Bool | Primitive::Char)
    }

    /// Whether it is a floating-point type: `float` or `double`.
    pub fn is_floating_point(self) -> bool {
        matches!(self, Primitive::Float | Primitive::Double)
    }

    /// Whether it is an integer type: a numeric type that is not a
    /// floating-point one.
    pub fn is_integer(self) -> bool {
        self.is_numeric() && !self.is_floating_point()
    }

    /// The smallest and largest value of an integer type; `None` for any
    /// other. `nint` and `nuint` have the range they have on every target,
    /// that of `int` and `uint`.
    pub fn integer_range(self) -> Option<(i128, i128)> {
        let range = match self {
            Primitive::Byte => (0, u8::MAX.into()),
            Primitive::SByte => (i8::MIN.into(), i8::MAX.into()),
            Primitive::Short => (i16::MIN.into(), i16::MAX.into()),
            Primitive::UShort => (0, u16::MAX.into()),
            Primitive::Int | Primitive::NInt => (i32::MIN.into(), i32::MAX.into()),
            Primitive::UInt | Primitive::NUInt => (0, u32::MAX.into()),
            Primitive::Long => (i64::MIN.into(), i64::MAX.into()),
            Primitive::ULong => (0, u64::MAX.into()),
            Primitive::Bool | Primitive::Float | Primitive::Double | Primitive::Char => {
                return None;
            }
        };
        Some(range)
    }

    /// The keyword that names the type.
    pub fn keyword(self) -> &'static str {
        match self {
            Primitive::Bool => "bool",
            Primitive::Byte => "byte",
            Primitive::SByte => "sbyte",
            Primitive::Short => "short",
            Primitive::UShort => "ushort",
            Primitive::Int => "int",
            Primitive::UInt => "uint",
            Primitive::Long => "long",
            Primitive::ULong => "ulong",
            Primitive::NInt => "nint",
            Primitive::NUInt => "nuint",
            Primitive::Float => "float",
            Primitive::Double => "double",
            Primitive::Char => "char",
        }
    }
}

/// An element of a tuple type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TupleElem {
    /// The name of a named element, as in `(Id: int, Name: string)`.
    pub name: Option<String>,
    /// Its type.
    pub ty: Ty,
}

/// A type whose meaning a later part of the compiler defines: generic,
/// class, union, enum and interface types, arrays, options, function types
/// and the rest. Its parts are lowered, so the names in them are checked.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Unsupported {
    /// What the type is.
    pub construct: Construct,
    /// The declaration it names, when it names one.
    pub item: Option<ItemId>,
    /// The types inside it: generic arguments, the element type, or the
    /// parameter types and then the result type of a function type.
    pub parts: Vec<Ty>,
}

/// What an [`Unsupported`] type is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Construct {
    /// A type parameter of the item or of a type around it (§8).
    TypeParam,
    /// A declared type with generic arguments, or a generic struct (§8).
    Generic,
    /// A class (§6.3).
    Class,
    /// A union (§6.6).
    Union,
    /// An enum (§6.7).
    Enum,
    /// An interface (§6.8).
    Interface,
    /// `T[]` (§5.4).
    Array,
    /// `T?` (§5.6).
    Optional,
    /// `(T) => R` (§5.8).
    Function,
    /// `weak T` (§10.7).
    Weak,
    /// `any I` (§8.4).
    Any,
    /// `$t` inside a macro (§9.3).
    Splice,
    /// A type the standard library promises and does not declare yet,
    /// with the row of [`LIBRARY`](crate::LIBRARY) it waits for. Nothing
    /// else is known about it.
    External(LibraryRowId),
}

impl Construct {
    /// How a message names a type made with it, as `a class type`.
    pub fn description(self) -> &'static str {
        match self {
            Self::TypeParam => "a type parameter",
            Self::Generic => "a generic type",
            Self::Class => "a class type",
            Self::Union => "a union type",
            Self::Enum => "an enum type",
            Self::Interface => "an interface type",
            Self::Array => "an array type",
            Self::Optional => "an option type",
            Self::Function => "a function type",
            Self::Weak => "a weak reference type",
            Self::Any => "an interface value type",
            Self::Splice => "a spliced type",
            Self::External(_) => "a type of the standard library",
        }
    }
}

/// What an item declares about its types (§14.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// A function or method.
    Function(FnSignature),
    /// A struct and its fields.
    Struct(Vec<Field>),
    /// A `const` or `static` at namespace level, and its type. A field
    /// declared in a type is not an item: a struct lists it in
    /// [`Signature::Struct`], and a class's fields are not lowered yet.
    Value(Ty),
    /// An item whose signature a later part of the compiler lowers.
    None,
}

impl Signature {
    /// The function this signature describes; `None` for another kind of
    /// item.
    pub fn as_function(&self) -> Option<&FnSignature> {
        match self {
            Signature::Function(function) => Some(function),
            _ => None,
        }
    }

    /// The type of the constant or static this signature describes;
    /// `None` for another kind of item.
    pub fn as_value(&self) -> Option<&Ty> {
        match self {
            Signature::Value(ty) => Some(ty),
            _ => None,
        }
    }
}

/// The signature of a function (§6.9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnSignature {
    /// The parameters, in order.
    pub params: Vec<Param>,
    /// The return type, `()` when none is written.
    pub ret: Ty,
    /// Whether the function is `async` (§12).
    pub is_async: bool,
    /// Whether the function declares type parameters of its own (§8.1).
    pub is_generic: bool,
    /// How a method takes `this`: `in` by default, `ref` for a `mut`
    /// method and `move` for a `move` one (§10.3). `None` for a function
    /// that takes no receiver: one at namespace level, or a `static` one.
    pub receiver: Option<ParamMode>,
    /// Whether the function is marked `@NoReturn`, so that a call of it has
    /// the never type and the code after it is not reached (§6.11, §11.4).
    pub no_return: bool,
}

impl FnSignature {
    /// Whether one of its parameters is `params`, which takes the rest of
    /// the arguments (§6.9).
    pub fn has_params(&self) -> bool {
        self.params.iter().any(|param| param.is_params)
    }
}

/// A parameter of a function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    /// Its name, empty when the parser recovered from a missing one.
    pub name: String,
    /// How it is passed (§10.3).
    pub mode: ParamMode,
    /// Whether it is a `params` parameter (§6.9).
    pub is_params: bool,
    /// Whether it has a default value.
    pub has_default: bool,
    /// Its type.
    pub ty: Ty,
}

/// A parameter mode (§10.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParamMode {
    /// `in`, the default.
    In,
    /// `ref`.
    Ref,
    /// `move`.
    Move,
}

/// A field of a struct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// Its name.
    pub name: String,
    /// Its visibility as written; [`Visibility::Folder`] when none is.
    pub visibility: Visibility,
    /// Its type.
    pub ty: Ty,
    /// Whether memberwise creation must assign it: it has no initializer
    /// and is not `static`.
    pub needs_init: bool,
    /// Whether it is declared `mut` without a write scope, so any code
    /// that sees it may write it once the value exists (§6.9). Write
    /// scopes are checked with M2.1.
    pub writable: bool,
}
