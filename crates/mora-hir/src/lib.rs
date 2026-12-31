//! Item trees, name resolution, types, inference and HIR bodies; defines the macro-runner interface (§14.5).
//!
//! The front of the analysis is three layers of `salsa` queries (§14.3):
//!
//! - [`parse`] gives the syntax tree of a file.
//! - [`item_tree`] gives what a file declares: its `using` directives, its
//!   items with their names, kinds, visibility and nested types, and whether
//!   it has top-level statements. It holds no text ranges, so an edit inside
//!   a body leaves it equal and nothing that reads it runs again. The ranges
//!   diagnostics need are in [`item_source_map`].
//! - [`def_map`] puts the item trees of a project together: the namespaces
//!   its folders give (§4.2), the items in each, the dependencies and the
//!   candidates for the [entry point](entry_point) (§4.6).
//!
//! [`resolve_path`] looks a path up from a file, in the order of §14.5.
//! [`signature()`] gives an item's types with their names looked up, and
//! [`body`] the HIR of one piece of code (a function, an initializer, the
//! top-level statements, a member's code), with [`body_resolution`] saying
//! what each of its names refers to, and [`infer`] the types of its
//! expressions and locals.
//! [`diagnostics`] reports what is wrong with a project's folders, the paths
//! of its `using` directives, signatures and bodies, the types in its
//! bodies, the member names of its types and its entry point.

mod arena;
mod bodies;
mod captures;
mod codec;
mod defs;
mod diverging;
mod entry;
mod extensions;
mod inference;
mod items;
mod library;
mod milestone;
mod name;
mod report;
mod resolve;
mod scc;
mod signature;
mod suggest;
mod ty;
mod type_ref;

#[cfg(test)]
mod test_db;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use arena::arena_index;
pub use bodies::{
    Arg, ArgMode, BinaryOp, Body, BodyKind, BodyOwner, BodyResolution, BodySourceMap, Capture,
    CaptureTarget, Expr, ExprId, InitRanges, InterpPart, Lambda, Literal, Local, LocalFunction,
    LocalId, LocalKind, MatchArm, Pat, PatId, Path, PathResolution, RefDefaultRanges, Root,
    ScopeData, ScopeId, Stmt, StmtId, TOP_LEVEL, Target, TypeId, UnaryOp, ValueRef, body,
    body_owners, body_resolution, body_source_map, escape_char, generic_extension_member, hir_dump,
    item_text, owner_name,
};
pub use captures::{
    Captured, CapturedLocals, LocalFunctionCaptures, captured_locals, local_functions,
};
pub use codec::{
    CodecError, Decoder, Encoder, LocalDeclaration, StdIds, local_declarations, read_primitive,
    write_primitive,
};
pub use defs::{
    DefMap, FolderProblem, ItemId, Namespace, NamespaceId, NamespaceRef, def_map, project_structs,
};
pub use diverging::is_literal_bool;
pub use entry::{EntryPoint, entry_point};
pub use extensions::{
    ExtensionMemberId, extension_file_scope, extension_receiver, extension_signature,
};
pub use inference::{
    Callee, Constant, Conversion, ConversionKind, Inference, Interpolation, converts_implicitly,
    infer, is_entry_return, is_known, literal_constant, real_text, same, ty_name,
};
pub use items::{
    ExtensionDecl, ExtensionMember, ExtensionSource, Import, Item, ItemIdx, ItemKind, ItemSource,
    ItemSourceMap, ItemTree, Using, UsingSource, ValueKind, ValueMember, ValueSource, Visibility,
    item_source_map, item_tree, parse,
};
pub use library::{LIBRARY, LibraryKind, LibraryRow, LibraryRowId};
pub use milestone::{FOREIGN_FUNCTIONS, Milestone};
pub use name::{is_identifier, pascal_case};
pub use report::{diagnostics, first_statement_span, item_name_span};
pub use resolve::{
    ResolveError, ResolveErrorKind, Resolved, STD, Scope, effective_visibility, enclosing_types,
    file_scope, is_visible, resolve_path,
};
pub use scc::{Successors, Tarjan};
pub use signature::{
    Creation, creation, instance_fields, instance_methods, is_generic_type, signature,
    stored_parts, struct_field, this_type,
};
pub use ty::{
    Construct, Field, FnSignature, Param, ParamMode, Primitive, Signature, TupleElem, Ty,
    Unsupported,
};
pub use type_ref::{PathRef, TypeRef};
