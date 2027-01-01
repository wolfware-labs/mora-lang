//! Names shared by the declarations of a type, namespace or extension (§6.9).

use std::hash::Hash;

use mora_span::{Db, SourceFile};
use rustc_hash::FxHashMap;

use crate::extensions::{
    ExtensionMemberId, extension_file_scope, extension_member, extension_signature,
};
use crate::inference::parameter_key;
use crate::ty::Ty;

/// The parts of a declaration that decide whether it shares a name.
#[derive(Clone, Debug)]
pub(crate) struct NameEntry {
    pub(super) file: Option<SourceFile>,
    pub(super) overload: Overload,
}

/// How a declaration overloads (§6.9). A plain declaration cannot
/// overload. A function carries its parameter key and whether it is
/// an entry point candidate (§4.6). A generic function (§8.1) or a
/// function with an unresolved parameter type has no key.
#[derive(Clone, Debug)]
pub(super) enum Overload {
    Plain,
    Function {
        key: Option<Vec<Ty>>,
        candidate: bool,
    },
}

#[cfg(test)]
fn visible_together(a: Option<SourceFile>, b: Option<SourceFile>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

#[cfg(test)]
fn same_parameter_types(a: Option<&[Ty]>, b: Option<&[Ty]>) -> bool {
    a.is_some() && a == b
}

/// The pairwise rule against which the index is checked.
#[cfg(test)]
fn meets(a: &NameEntry, b: &NameEntry) -> bool {
    use Overload::{Function, Plain};
    visible_together(a.file, b.file)
        && match (&a.overload, &b.overload) {
            (Plain, _) | (_, Plain) => true,
            (
                Function {
                    key: a,
                    candidate: left,
                },
                Function {
                    key: b,
                    candidate: right,
                },
            ) => !(*left && *right) && same_parameter_types(a.as_deref(), b.as_deref()),
        }
}

impl NameEntry {
    pub(crate) fn extension(db: &dyn Db, id: ExtensionMemberId) -> Self {
        let overload = if extension_member(db, id).is_method {
            Overload::Function {
                key: parameter_key(extension_signature(db, id)),
                candidate: false,
            }
        } else {
            Overload::Plain
        };
        Self {
            file: extension_file_scope(db, id),
            overload,
        }
    }
}

/// The declarations of one scope, indexed by name or receiver. Positions
/// in `values` give the order in which the caller supplied them.
pub(crate) struct NameSet<K, T> {
    groups: FxHashMap<K, Group>,
    values: Vec<T>,
}

impl<K, T> Default for NameSet<K, T> {
    fn default() -> Self {
        Self {
            groups: FxHashMap::default(),
            values: Vec::new(),
        }
    }
}

impl<K: Eq + Hash, T: Copy> NameSet<K, T> {
    /// Return the value of the first earlier declaration that `entry`
    /// conflicts with (§6.9), or `None` if there is none. Always record
    /// `entry` so reports also consider duplicates.
    pub(super) fn feed(&mut self, name: K, entry: NameEntry, value: T) -> Option<T> {
        let slots = self.groups.entry(name).or_default().search(entry);
        let first = slots.first.map(|i| self.values[i]);
        slots.insert(&mut self.values, value);
        first
    }

    /// Return the value of the first earlier declaration that `entry`
    /// conflicts with (§6.9), or `None` if there is none. Record `entry`
    /// only on `None` so a rejected getter cannot hide a later method.
    pub(crate) fn insert_if_unique(&mut self, name: K, entry: NameEntry, value: T) -> Option<T> {
        let slots = self.groups.entry(name).or_default().search(entry);
        if let Some(i) = slots.first {
            return Some(self.values[i]);
        }
        slots.insert(&mut self.values, value);
        None
    }
}

/// The first entries of one name, with a separate index per signature.
#[derive(Default)]
struct Group {
    all: Slots,
    plain: Slots,
    functions: FxHashMap<Vec<Ty>, Functions>,
}

/// Two entry point candidates never conflict under §6.9. They have
/// their own diagnostic under §4.6.
#[derive(Default)]
struct Functions {
    candidates: Slots,
    others: Slots,
}

/// The first conflict and the slots to fill if this declaration is kept.
struct Search<'a> {
    first: Option<usize>,
    file: Option<SourceFile>,
    all: &'a mut Slots,
    kind: Option<&'a mut Slots>,
}

impl Group {
    fn search(&mut self, entry: NameEntry) -> Search<'_> {
        let file = entry.file;
        let (first, kind) = match entry.overload {
            Overload::Plain => (self.all.first(file), Some(&mut self.plain)),
            Overload::Function { key: None, .. } => (self.plain.first(file), None),
            Overload::Function {
                key: Some(key),
                candidate,
            } => {
                let functions = self.functions.entry(key).or_default();
                let first = self
                    .plain
                    .first(file)
                    .into_iter()
                    .chain(functions.others.first(file));
                if candidate {
                    (first.min(), Some(&mut functions.candidates))
                } else {
                    (
                        first.chain(functions.candidates.first(file)).min(),
                        Some(&mut functions.others),
                    )
                }
            }
        };
        Search {
            first,
            file,
            all: &mut self.all,
            kind,
        }
    }
}

impl Search<'_> {
    fn insert<T>(self, values: &mut Vec<T>, value: T) {
        let index = values.len();
        values.push(value);
        self.all.record(self.file, index);
        if let Some(kind) = self.kind {
            kind.record(self.file, index);
        }
    }
}

/// A wide declaration sees even a file-local one in another file.
/// A local declaration sees only wide ones and those of its own file.
/// Declarations that are never visible together never share a name
/// (§6.9), and the file in their symbols tells them apart (§13.7).
#[derive(Default)]
struct Slots {
    overall: Option<usize>,
    wide: Option<usize>,
    local: FxHashMap<SourceFile, usize>,
}

impl Slots {
    fn first(&self, file: Option<SourceFile>) -> Option<usize> {
        match file {
            None => self.overall,
            Some(file) => self
                .wide
                .into_iter()
                .chain(self.local.get(&file).copied())
                .min(),
        }
    }

    fn record(&mut self, file: Option<SourceFile>, index: usize) {
        self.overall.get_or_insert(index);
        if let Some(file) = file {
            self.local.entry(file).or_insert(index);
        } else {
            self.wide.get_or_insert(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use mora_test_support::Xorshift;

    use super::*;
    use crate::inference::{same, unnamed};
    use crate::test_db::{TestDb, app};
    use crate::ty::{Construct, FnSignature, Param, ParamMode, TupleElem, Unsupported};

    #[test]
    fn declarations_are_visible_together_unless_each_is_in_another_file_alone() {
        let db = TestDb::new();
        let a = db.file("src/A.mr", "");
        let b = db.file("src/B.mr", "");
        assert!(super::visible_together(Some(a), Some(a)));
        assert!(!super::visible_together(Some(a), Some(b)));
        assert!(super::visible_together(Some(a), None));
        assert!(super::visible_together(None, Some(b)));
        assert!(super::visible_together(None, None));
    }

    #[test]
    fn indexed_matches_agree_with_pairwise_search() {
        let db = TestDb::new();
        let project = app(
            &db,
            &[
                ("src/A.mr", ""),
                ("src/B.mr", ""),
                ("src/C.mr", ""),
                ("src/D.mr", ""),
            ],
        );
        let files = project.files(&db);
        let mut random = Xorshift::new(0x1983_4af2_1df0_6ca3);
        for _ in 0..1000 {
            let mut all = NameSet::default();
            let mut unique = NameSet::default();
            let mut previous = Vec::new();
            let mut kept = Vec::new();
            for i in 0..40 {
                let name = random.below(3);
                let file = files.get(random.below(6)).copied();
                let overload = generated_overload(&mut random);
                let entry = NameEntry { file, overload };
                let earlier = |entries: &[(usize, NameEntry, usize)]| {
                    entries
                        .iter()
                        .find(|(key, other, _)| name == *key && meets(other, &entry))
                        .map(|&(_, _, index)| index)
                };
                let first = earlier(&previous);
                let accepted = earlier(&kept);
                assert_eq!(
                    all.feed(name, entry.clone(), i),
                    first,
                    "{previous:?} then {entry:?}"
                );
                assert_eq!(
                    unique.insert_if_unique(name, entry.clone(), i),
                    accepted,
                    "{kept:?} then {entry:?}"
                );
                if accepted.is_none() {
                    kept.push((name, entry.clone(), i));
                }
                previous.push((name, entry, i));
            }
        }
    }

    fn generated_overload(random: &mut Xorshift) -> Overload {
        if random.below(6) == 0 {
            return Overload::Plain;
        }
        let mut unresolved = false;
        let params = (0..random.below(5))
            .map(|i| {
                let (ty, error) = generated_type(random, 3);
                unresolved |= error;
                Param {
                    name: format!("p{i}"),
                    mode: ParamMode::In,
                    is_params: false,
                    has_default: false,
                    ty,
                }
            })
            .collect();
        let function = FnSignature {
            params,
            ret: Ty::UNIT,
            is_async: false,
            is_generic: random.below(5) == 0,
            receiver: None,
            no_return: false,
        };
        let key = parameter_key(&function);
        assert_eq!(
            key.is_some(),
            !function.is_generic && !unresolved,
            "{function:?}"
        );
        Overload::Function {
            key,
            candidate: random.below(2) == 0,
        }
    }

    fn generated_type(random: &mut Xorshift, depth: usize) -> (Ty, bool) {
        match random.below(if depth == 0 { 2 } else { 5 }) {
            0 => (Ty::String, false),
            1 => (Ty::Error, true),
            2 => {
                let (part, error) = generated_type(random, depth - 1);
                let ty = Ty::Unsupported(Unsupported {
                    construct: Construct::Array,
                    item: None,
                    parts: vec![part],
                });
                (ty, error)
            }
            _ => {
                let mut unresolved = false;
                let elements = (0..random.below(4))
                    .map(|_| {
                        let name = (random.below(2) == 0).then(|| "Part".into());
                        let (ty, error) = generated_type(random, depth - 1);
                        unresolved |= error;
                        TupleElem { name, ty }
                    })
                    .collect();
                (Ty::Tuple(elements), unresolved)
            }
        }
    }

    #[test]
    fn parameter_keys_ignore_exactly_the_names_that_same_ignores() {
        let mut random = Xorshift::new(0x9317_4786_d3b4_7182);
        for _ in 0..5000 {
            let (a, _) = generated_type(&mut random, 4);
            let (b, _) = generated_type(&mut random, 4);
            let key = unnamed(&a);
            assert!(same(&a, &key), "{a:?} became {key:?}");
            assert_eq!(same(&a, &b), key == unnamed(&b), "{a:?}, {b:?}");
        }
    }
}
