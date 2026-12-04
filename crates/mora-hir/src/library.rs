//! The names the standard library promises (§15.1), the namespaces under
//! `Std` the spec names and the members it promises on the types `Std`
//! declares, each with the roadmap milestone that declares it, so that a
//! name `Std` does not declare yet can wait for its milestone while a name
//! no row lists is an error.

use std::num::NonZeroU16;

use crate::Milestone;
use crate::resolve::STD;

/// A name, namespace or member under `Std` that the spec promises.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LibraryRow {
    /// The full path, `Std.Console`, `Std.Net.Http` or
    /// `Std.Console.ReadLine`.
    pub path: &'static str,
    /// The roadmap milestone that declares it.
    pub milestone: Milestone,
    /// What the path names.
    pub kind: LibraryKind,
}

/// What a [`LibraryRow`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LibraryKind {
    /// A name of the prelude (§15.1), visible in every file.
    Prelude,
    /// A namespace under `Std`, opened with `using`.
    Namespace,
    /// A member of a type `Std` declares, such as `Console.ReadLine` (§15.6).
    Member,
}

/// The row of `path`, which the milestone `(phase, number)` declares.
const fn row(path: &'static str, (phase, number): (u8, u8), kind: LibraryKind) -> LibraryRow {
    LibraryRow {
        path,
        milestone: Milestone::new(phase, number),
        kind,
    }
}

/// A row of [`LIBRARY`] by its position: two bytes, so that a type that
/// waits for a row ([`Construct::External`](crate::Construct::External))
/// stays as small as the other types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LibraryRowId(NonZeroU16);

impl LibraryRowId {
    /// The id of the row of `path`, when [`LIBRARY`] lists it.
    pub(crate) fn named(path: &str) -> Option<Self> {
        let index = LIBRARY.binary_search_by(|row| row.path.cmp(path)).ok()?;
        Self::at(index)
    }

    /// The id of the prelude row of `name`, a name with no `Std.` in front,
    /// when [`LIBRARY`] lists `Std.<name>` as a name of the prelude: a
    /// namespace or a member under `Std` is not one. It allocates nothing:
    /// every path starts with `Std.`, so the rows sorted by path are sorted
    /// by what follows it too.
    pub(crate) fn prelude(name: &str) -> Option<Self> {
        let index = LIBRARY
            .binary_search_by(|row| under_std(row.path).cmp(name))
            .ok()?;
        if LIBRARY[index].kind != LibraryKind::Prelude {
            return None;
        }
        Self::at(index)
    }

    /// The id of the row at `index` of [`LIBRARY`].
    fn at(index: usize) -> Option<Self> {
        u16::try_from(index + 1)
            .ok()
            .and_then(NonZeroU16::new)
            .map(Self)
    }

    /// The row.
    pub fn row(self) -> &'static LibraryRow {
        &LIBRARY[usize::from(self.0.get() - 1)]
    }
}

/// Every name of the prelude (§15.1), every namespace under `Std` the spec
/// names and every member §15 promises on a type `Std` declares, sorted by
/// path. A milestone is the roadmap item that names the declaration;
/// `Std.Collections` takes M5.4 and `Std.Mem` M2.5 from the sections that
/// describe them (§15.3, §10.5), `Std.Net` the milestone of `Std.Net.Http`,
/// its only named child, and the members of `Console` beyond `Write` and
/// `WriteLine` M5.8, which brings "`Console` input and error output".
pub const LIBRARY: &[LibraryRow] = {
    use LibraryKind::{Member, Namespace, Prelude};
    &[
        row("Std.Action", (2, 11), Prelude),
        row("Std.Alloc", (3, 16), Namespace),
        row("Std.Clock", (5, 8), Prelude),
        row("Std.Collections", (5, 4), Namespace),
        row("Std.Console", (1, 15), Prelude),
        row("Std.Console.Error", (5, 8), Member),
        row("Std.Console.Out", (5, 8), Member),
        row("Std.Console.ReadLine", (5, 8), Member),
        row("Std.Core", (3, 16), Namespace),
        row("Std.Debug", (5, 12), Prelude),
        row("Std.Dictionary", (5, 5), Prelude),
        row("Std.Drop", (2, 5), Prelude),
        row("Std.Environment", (5, 8), Prelude),
        row("Std.Err", (3, 7), Prelude),
        row("Std.Func", (2, 11), Prelude),
        row("Std.Future", (6, 2), Prelude),
        row("Std.HashSet", (5, 5), Prelude),
        row("Std.Html", (5, 14), Prelude),
        row("Std.IClone", (3, 10), Prelude),
        row("Std.IComparable", (3, 10), Prelude),
        row("Std.IDefault", (3, 10), Prelude),
        row("Std.IDisplay", (1, 15), Prelude),
        row("Std.IEnumerable", (5, 6), Prelude),
        row("Std.IEnumerator", (5, 6), Prelude),
        row("Std.IEquatable", (3, 10), Prelude),
        row("Std.IError", (3, 7), Prelude),
        row("Std.IFrom", (3, 10), Prelude),
        row("Std.IFuture", (6, 2), Prelude),
        row("Std.IHashable", (3, 10), Prelude),
        row("Std.IHole", (3, 17), Prelude),
        row("Std.IInterpolate", (3, 17), Prelude),
        row("Std.INumber", (3, 10), Prelude),
        row("Std.IParse", (5, 3), Prelude),
        row("Std.Inject", (6, 9), Namespace),
        row("Std.Instant", (5, 8), Prelude),
        row("Std.Intrinsics", (5, 1), Namespace),
        row("Std.Json", (5, 10), Namespace),
        row("Std.List", (5, 4), Prelude),
        row("Std.Literal", (3, 17), Prelude),
        row("Std.Log", (5, 15), Prelude),
        row("Std.Math", (5, 8), Prelude),
        row("Std.MathF", (5, 8), Prelude),
        row("Std.Mem", (2, 5), Namespace),
        row("Std.Meta", (4, 2), Namespace),
        row("Std.MonoTime", (5, 8), Prelude),
        row("Std.Net", (6, 6), Namespace),
        row("Std.Net.Http", (6, 6), Namespace),
        row("Std.Ok", (3, 7), Prelude),
        row("Std.Option", (3, 5), Prelude),
        row("Std.ReadOnlySpan", (2, 9), Prelude),
        row("Std.ReferenceEquals", (2, 6), Prelude),
        row("Std.Report", (5, 17), Prelude),
        row("Std.Result", (3, 7), Prelude),
        row("Std.Secret", (5, 16), Prelude),
        row("Std.Span", (2, 9), Prelude),
        row("Std.Task", (6, 3), Prelude),
        row("Std.Testing", (5, 12), Namespace),
        row("Std.Time", (5, 8), Namespace),
        row("Std.TimeSpan", (5, 8), Prelude),
        row("Std.Todo", (1, 15), Prelude),
        row("Std.Trace", (5, 15), Prelude),
        row("Std.Unreachable", (1, 15), Prelude),
        row("Std.Url", (5, 14), Prelude),
        row("Std.panic", (1, 15), Prelude),
    ]
};

/// What `path`, a path of [`LIBRARY`], names under `Std`: `Console` for
/// `Std.Console`.
fn under_std(path: &str) -> &str {
    path.strip_prefix(STD)
        .and_then(|rest| rest.strip_prefix('.'))
        .unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row of `path`, when [`LIBRARY`] lists it.
    fn library_row(path: &str) -> Option<&'static LibraryRow> {
        LibraryRowId::named(path).map(LibraryRowId::row)
    }

    #[test]
    fn a_prelude_row_is_found_by_its_name_alone() {
        let found = |name| LibraryRowId::prelude(name).map(|id| id.row().path);
        assert_eq!(found("Result"), Some("Std.Result"));
        assert_eq!(found("Action"), Some("Std.Action"));
        assert_eq!(found("panic"), Some("Std.panic"));
        // A namespace or a member under `Std` is not a name of the prelude.
        assert_eq!(found("Json"), None);
        assert_eq!(found("Console.ReadLine"), None);
        assert_eq!(found("ReadLine"), None);
        assert_eq!(found("Std.Result"), None);
        assert_eq!(found("Resul"), None);
        for row in LIBRARY {
            let name = under_std(row.path);
            let prelude = LibraryRowId::prelude(name).map(LibraryRowId::row);
            let expected = (row.kind == LibraryKind::Prelude).then_some(row);
            assert_eq!(prelude, expected, "{}", row.path);
        }
    }

    #[test]
    fn a_row_is_found_by_its_whole_path() {
        let found = |path| library_row(path).map(|row| (row.milestone, row.kind));
        assert_eq!(
            found("Std.Result"),
            Some((Milestone::new(3, 7), LibraryKind::Prelude))
        );
        assert_eq!(
            found("Std.Json"),
            Some((Milestone::new(5, 10), LibraryKind::Namespace))
        );
        assert_eq!(
            found("Std.Console.ReadLine"),
            Some((Milestone::new(5, 8), LibraryKind::Member))
        );
        assert_eq!(found("Std.Json.JsonValue"), None);
        assert_eq!(found("Result"), None);
        assert_eq!(found("Std.Consol"), None);
    }

    #[test]
    fn a_member_row_is_under_a_row_of_the_prelude() {
        for row in LIBRARY.iter().filter(|row| row.kind == LibraryKind::Member) {
            let parent = row.path.rsplit_once('.').map(|(parent, _)| parent);
            let parent = parent.and_then(library_row).map(|parent| parent.kind);
            assert_eq!(parent, Some(LibraryKind::Prelude), "{}", row.path);
        }
    }

    #[test]
    fn row_builds_the_row_of_its_fields() {
        // `row` builds `LIBRARY` at compile time; at run time it gives each
        // row back from that row's own fields.
        for entry in LIBRARY {
            let milestone = (entry.milestone.phase, entry.milestone.number);
            assert_eq!(row(entry.path, milestone, entry.kind), *entry);
        }
    }

    #[test]
    fn rows_are_sorted_once_each_under_std() {
        for pair in LIBRARY.windows(2) {
            let (first, second) = (pair[0].path, pair[1].path);
            assert!(first < second, "{first} before {second}");
        }
        for row in LIBRARY {
            assert!(row.path.starts_with("Std."), "{}", row.path);
            assert!(row.milestone.phase >= 1, "{}", row.path);
            assert!(row.milestone.number >= 1, "{}", row.path);
        }
    }
}
