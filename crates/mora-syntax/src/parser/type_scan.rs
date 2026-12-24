//! Type lookahead (§14.4). Each nested type starts later in the input,
//! so one backward pass can read its end without descending into it.

use std::num::NonZeroU32;

use super::types::{PREDEFINED_TYPES, at_any, scan_splice};
use super::{Input, K};

/// A successful scan consumes at least one token and the file is under
/// 4 GiB (§3.1), so the index just past it fits in a nonzero u32.
type End = Option<NonZeroU32>;

fn end(i: usize) -> End {
    NonZeroU32::new(u32::try_from(i).ok()?)
}

fn index(end: End) -> Option<usize> {
    usize::try_from(end?.get()).ok()
}

/// At each token, where a type, a type without a function arrow and a
/// generic argument list end. One reverse pass builds all three tables
/// once, with no depth limit (D-192).
pub(super) struct TypeScan {
    /// After the type, including a function result and its uses bound.
    ty: Vec<End>,
    /// After the type when an arrow introduces a lambda instead.
    no_fn: Vec<End>,
    /// After the closing `>` of a list starting here, past the `<`.
    generic: Vec<End>,
}

impl TypeScan {
    pub(super) fn ty(&self, at: usize) -> Option<usize> {
        index(*self.ty.get(at)?)
    }

    pub(super) fn no_fn(&self, at: usize) -> Option<usize> {
        index(*self.no_fn.get(at)?)
    }

    pub(super) fn generic(&self, at: usize) -> Option<usize> {
        index(*self.generic.get(at)?)
    }

    pub(super) fn build(input: &Input<'_>) -> Self {
        let len = input.len();
        let mut scan = Self {
            ty: vec![None; len + 1],
            no_fn: vec![None; len + 1],
            generic: vec![None; len + 1],
        };
        // Paths, suffixes and tuple tails are needed only during the pass.
        let mut path = vec![None; len + 1];
        let mut suffix = vec![None; len + 1];
        let mut tuple = vec![None; len + 1];
        for i in (0..len).rev() {
            let kind = input.kind(i);
            let next = input.kind(i + 1);
            suffix[i] = match kind {
                K::Question => after_suffix(&suffix, i + 1),
                K::LBracket if next == K::RBracket => after_suffix(&suffix, i + 2),
                _ => None,
            };
            if kind == K::Ident {
                let segment = if next == K::Lt {
                    scan.generic(i + 2)
                } else {
                    Some(i + 1)
                };
                path[i] = segment.and_then(|j| {
                    if input.kind(j) == K::Dot && input.kind(j + 1) == K::Ident {
                        path[j + 1]
                    } else {
                        end(j)
                    }
                });
            }

            let (ty, no_fn) = match kind {
                K::WeakKw => (scan.ty[i + 1], scan.no_fn[i + 1]),
                K::Ident if at_any(input, i) => (scan.ty[i + 1], scan.no_fn[i + 1]),
                K::LParen => {
                    let group = if next == K::RParen {
                        Some(i + 2)
                    } else {
                        index(tuple[i + 1])
                    };
                    let plain = group.and_then(|j| after_suffix(&suffix, j));
                    let with_fn = match group {
                        Some(j) if matches!(input.kind(j), K::FatArrow | K::ThinArrow) => scan
                            .ty(j + 1)
                            .and_then(|result| end(scan_uses(input, result))),
                        _ => plain,
                    };
                    (with_fn, plain)
                }
                _ => {
                    let base = match kind {
                        K::Ident => index(path[i]),
                        K::Dollar => scan_splice(input, i),
                        kind if PREDEFINED_TYPES.contains(&kind) => Some(i + 1),
                        _ => None,
                    };
                    let plain = base.and_then(|j| after_suffix(&suffix, j));
                    (plain, plain)
                }
            };
            scan.ty[i] = ty;
            scan.no_fn[i] = no_fn;

            scan.generic[i] = if kind == K::Gt {
                end(i + 1)
            } else {
                index(ty).and_then(|j| match input.kind(j) {
                    K::Comma => scan.generic[j + 1],
                    K::Gt => end(j + 1),
                    _ => None,
                })
            };
            let element = if kind == K::Ident && next == K::Colon {
                i + 2
            } else {
                i
            };
            tuple[i] = scan.ty(element).and_then(|j| match input.kind(j) {
                K::Comma if input.kind(j + 1) == K::RParen => end(j + 2),
                K::Comma => tuple[j + 1],
                K::RParen => end(j + 1),
                _ => None,
            });
        }
        scan
    }
}

fn after_suffix(suffix: &[End], i: usize) -> End {
    suffix[i].or_else(|| end(i))
}

/// After a `uses` bound at `at`, if there is one, the index after it:
/// `uses none`, `uses fs.read`, `uses (clock, env)`.
fn scan_uses(input: &Input<'_>, at: usize) -> usize {
    if input.text(at) != "uses" {
        return at;
    }
    let mut i = at + 1;
    if input.kind(i) == K::NoneKw {
        return i + 1;
    }
    let list = input.kind(i) == K::LParen;
    i += usize::from(list);
    i += (i..input.len())
        .take_while(|&j| {
            let kind = input.kind(j);
            matches!(kind, K::Ident | K::Dot) || (list && kind == K::Comma)
        })
        .count();
    if list && input.kind(i) == K::RParen {
        i += 1;
    }
    i
}
