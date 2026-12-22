//! Types (§5), and a lookahead that recognizes a type without parsing it.

use mora_diag::Applicability;

use super::{Input, Parser, exprs};
use crate::SyntaxKind;

use SyntaxKind as K;

/// The keywords that name predefined types (§5.2, §5.3).
pub const PREDEFINED_TYPES: &[SyntaxKind] = &[
    K::BoolKw,
    K::ByteKw,
    K::SbyteKw,
    K::ShortKw,
    K::UshortKw,
    K::IntKw,
    K::UintKw,
    K::LongKw,
    K::UlongKw,
    K::NintKw,
    K::NuintKw,
    K::FloatKw,
    K::DoubleKw,
    K::CharKw,
    K::StringKw,
];

/// Parses a type, or reports that one is missing.
pub(crate) fn ty(p: &mut Parser<'_>) {
    ty_with(p, true, true);
}

/// The element type of `new int[10]` and `stackalloc byte[256]`: the
/// brackets that follow belong to the allocation, not to the type.
pub(crate) fn element_ty(p: &mut Parser<'_>) {
    ty_with(p, false, true);
}

/// A member's type or a function's return type, which a `=>` body may
/// follow: there `(int, int) => ...` is a tuple type and a body, so a
/// function type must be written in parentheses (§5.8).
pub(crate) fn member_ty(p: &mut Parser<'_>) {
    ty_with(p, true, false);
}

fn ty_with(p: &mut Parser<'_>, arrays: bool, functions: bool) {
    let _ = p.nested_type(|p| ty_inner(p, arrays, functions));
}

fn ty_inner(p: &mut Parser<'_>, arrays: bool, functions: bool) {
    if !at_type_start(p) {
        p.error("expected a type");
        return;
    }
    let mut lhs = match p.current() {
        // `any IShape` (§8.4); `any` alone is an ordinary name.
        K::Ident if at_any(p.input(), p.pos()) => {
            let m = p.start();
            p.bump_remap(K::AnyKw);
            let t = p.start();
            path(p, true);
            t.complete(p, K::PathType);
            m.complete(p, K::AnyType)
        }
        kind if PREDEFINED_TYPES.contains(&kind) => {
            let m = p.start();
            p.bump_any();
            m.complete(p, K::PredefinedType)
        }
        K::LParen => {
            let tuple = tuple_type(p);
            if functions && (p.at(K::FatArrow) || p.at(K::ThinArrow)) {
                // `(int, int) => bool` (§5.8).
                let m = tuple.precede(p);
                arrow(p);
                ty(p);
                if p.at_contextual("uses") {
                    uses_clause(p);
                }
                m.complete(p, K::FnType)
            } else {
                tuple
            }
        }
        K::WeakKw => {
            let m = p.start();
            p.bump(K::WeakKw);
            ty(p);
            m.complete(p, K::WeakType)
        }
        K::Dollar => {
            let m = p.start();
            exprs::splice(p);
            m.complete(p, K::SpliceType)
        }
        _ => {
            let m = p.start();
            path(p, true);
            m.complete(p, K::PathType)
        }
    };
    // `T?`, `T[]`, `T?[]`, `T[]?`.
    loop {
        if p.at(K::Question) {
            let m = lhs.precede(p);
            p.bump(K::Question);
            lhs = m.complete(p, K::OptionalType);
        } else if arrays && p.at(K::LBracket) && p.nth_at(1, K::RBracket) {
            let m = lhs.precede(p);
            p.bump(K::LBracket);
            p.bump(K::RBracket);
            lhs = m.complete(p, K::ArrayType);
        } else {
            break;
        }
    }
}

pub(crate) fn at_type_start(p: &Parser<'_>) -> bool {
    let kind = p.current();
    PREDEFINED_TYPES.contains(&kind) || matches!(kind, K::Ident | K::LParen | K::WeakKw | K::Dollar)
}

/// Whether `any` at `at` starts an `any I` type: the word `any` followed by
/// a name.
pub(crate) fn at_any(input: &Input<'_>, at: usize) -> bool {
    input.text(at) == "any" && input.kind(at + 1) == K::Ident
}

/// `()`, `(int, string)`, `(x: int, y: string)`, and the parameters of a
/// function type.
fn tuple_type(p: &mut Parser<'_>) -> super::CompletedMarker {
    let m = p.start();
    p.bump(K::LParen);
    while !p.at(K::RParen) && !p.at_end() {
        let elem = p.start();
        if p.at(K::Ident) && p.nth(1) == K::Colon {
            name(p);
            annotation(p);
        } else {
            ty(p);
        }
        elem.complete(p, K::TupleTypeElem);
        if !p.eat(K::Comma) {
            break;
        }
    }
    p.expect(K::RParen);
    m.complete(p, K::TupleType)
}

/// The `=>` of a function type or a lambda. `->` is reserved for nothing
/// else, so it is reported with a fix to `=>` and taken in its place.
pub(crate) fn arrow(p: &mut Parser<'_>) {
    if p.at(K::ThinArrow) {
        let m = p.start();
        p.error_with_fix("expected `=>`", "write `=>`", Applicability::Safe, "=>");
        p.bump(K::ThinArrow);
        m.complete(p, K::Error);
    } else {
        p.expect(K::FatArrow);
    }
}

/// `uses none`, `uses clock`, `uses (fs.read, net.outbound)` (§6.14).
pub(crate) fn uses_clause(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump_remap(K::UsesKw);
    if !p.eat(K::NoneKw) {
        if p.at(K::LParen) {
            let list = p.start();
            p.bump(K::LParen);
            if p.at(K::RParen) {
                p.error("expected a capability");
            }
            while !p.at(K::RParen) && !p.at_end() {
                capability(p);
                if !p.eat(K::Comma) {
                    break;
                }
            }
            p.expect(K::RParen);
            list.complete(p, K::CapabilityList);
        } else if p.at(K::Ident) {
            capability(p);
        } else {
            p.error("expected `none`, a capability or `(`");
        }
    }
    m.complete(p, K::UsesClause);
}

/// `clock`, `fs.read`.
fn capability(p: &mut Parser<'_>) {
    let m = p.start();
    let path = p.start();
    loop {
        let segment = p.start();
        name_ref(p);
        segment.complete(p, K::PathSegment);
        if p.at(K::Dot) && p.nth(1) == K::Ident {
            p.bump(K::Dot);
        } else {
            break;
        }
    }
    path.complete(p, K::Path);
    m.complete(p, K::Capability);
}

/// `: Type` after a name or a parameter list.
pub(crate) fn annotation(p: &mut Parser<'_>) {
    p.bump(K::Colon);
    ty(p);
}

/// `: Type` after a member's name or a function's parameters (see
/// [`member_ty`]).
pub(crate) fn member_annotation(p: &mut Parser<'_>) {
    p.bump(K::Colon);
    member_ty(p);
}

/// `Name`: a declared identifier.
pub(crate) fn name(p: &mut Parser<'_>) {
    let m = p.start();
    p.expect(K::Ident);
    m.complete(p, K::Name);
}

/// `NameRef`: a use of an identifier.
pub(crate) fn name_ref(p: &mut Parser<'_>) {
    let m = p.start();
    p.expect(K::Ident);
    m.complete(p, K::NameRef);
}

/// A path: `List<int>`, `Std.Json.JsonValue`, `Core.Parse`. In a type,
/// `<` always opens generic arguments; in an expression, only when the
/// lookahead of §14.4 says so.
pub(crate) fn path(p: &mut Parser<'_>, in_type: bool) {
    let m = p.start();
    path_segment(p, in_type);
    // In an expression a path is one segment: later dots are member access.
    // In a type a dot always continues the path, so `Std.` with its last
    // name missing is one path, reported once, and what follows it is
    // parsed as if the name were there.
    while in_type && p.at(K::Dot) {
        p.bump(K::Dot);
        path_segment(p, in_type);
    }
    m.complete(p, K::Path);
}

fn path_segment(p: &mut Parser<'_>, in_type: bool) {
    let m = p.start();
    name_ref(p);
    if p.at(K::Lt) && (in_type || generic_args_follow(p.input(), p.pos())) {
        generic_arg_list(p);
    }
    m.complete(p, K::PathSegment);
}

pub(crate) fn generic_arg_list(p: &mut Parser<'_>) {
    let m = p.start();
    p.bump(K::Lt);
    while !p.at(K::Gt) && !p.at_end() {
        ty(p);
        if !p.eat(K::Comma) {
            break;
        }
    }
    p.expect(K::Gt);
    m.complete(p, K::GenericArgList);
}

/// Whether the `<` at `at` opens generic arguments in an expression: the
/// arguments must be types and the token after the closing `>` one of
/// `( ) ] } : ; , . ? == != | ^ && || & [` (§14.4).
pub(crate) fn generic_args_follow(input: &Input<'_>, at: usize) -> bool {
    let Some(end) = scan_generic_args(input, at) else {
        return false;
    };
    matches!(
        input.kind(end),
        K::LParen
            | K::RParen
            | K::RBracket
            | K::RBrace
            | K::Colon
            | K::Semicolon
            | K::Comma
            | K::Dot
            | K::Question
            | K::EqEq
            | K::BangEq
            | K::Pipe
            | K::Caret
            | K::AmpAmp
            | K::PipePipe
            | K::Amp
            | K::LBracket
            | K::QuestionDot
    ) || end >= input.len()
}

/// The index after `<...>` at `at`, if it holds a list of types. Like
/// `generic_arg_list`, it takes an empty list and a trailing comma.
pub(crate) fn scan_generic_args(input: &Input<'_>, at: usize) -> Option<usize> {
    if input.kind(at) != K::Lt {
        return None;
    }
    input.type_scan().generic(at + 1)
}

/// The index after a type that starts at `at`, if one does. Used to decide
/// between a declaration and an expression before parsing either.
pub(crate) fn scan_type(input: &Input<'_>, at: usize) -> Option<usize> {
    input.type_scan().ty(at)
}

/// Like [`scan_type`], but parentheses followed by `=>` end the type
/// instead of starting a function type: where a lambda can stand, as in
/// `((x) => x)(5)`, `(x) => x` is read as a lambda.
pub(crate) fn scan_type_no_fn(input: &Input<'_>, at: usize) -> Option<usize> {
    input.type_scan().no_fn(at)
}

/// The index after a splice `$t`, `$..ts` or `$(expr)` at `at` (§9.3).
pub(crate) fn scan_splice(input: &Input<'_>, at: usize) -> Option<usize> {
    if input.kind(at) != K::Dollar {
        return None;
    }
    let mut i = at + 1;
    if input.kind(i) == K::DotDot {
        i += 1;
    }
    match input.kind(i) {
        K::Ident => Some(i + 1),
        K::LParen => input.after_parens(i),
        _ => None,
    }
}
