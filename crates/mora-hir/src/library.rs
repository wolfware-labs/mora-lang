//! The names the standard library promises (§15.1) and the namespaces
//! under `Std` the spec names, each with the roadmap milestone that
//! declares it, so that a name `Std` does not declare yet can wait for its
//! milestone while a name no row lists is an error.

/// A name or namespace under `Std` that the spec promises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibraryRow {
    /// The full path, `Std.Console` or `Std.Net.Http`.
    pub path: &'static str,
    /// The roadmap milestone that declares it, as `(5, 8)` for M5.8.
    pub milestone: (u8, u8),
    /// Whether it is in the prelude (§15.1), visible in every file; the
    /// rows that are not are namespaces.
    pub prelude: bool,
}

const fn row(path: &'static str, milestone: (u8, u8), prelude: bool) -> LibraryRow {
    LibraryRow {
        path,
        milestone,
        prelude,
    }
}

/// Every name of the prelude (§15.1) and every namespace under `Std` the
/// spec names, sorted by path. A milestone is the roadmap item that names
/// the declaration; `Std.Collections` takes M5.4 and `Std.Mem` M2.5 from
/// the sections that describe them (§15.3, §10.5), and `Std.Net` the
/// milestone of `Std.Net.Http`, its only named child.
pub const LIBRARY: &[LibraryRow] = &[
    row("Std.Action", (2, 11), true),
    row("Std.Alloc", (3, 16), false),
    row("Std.Clock", (5, 8), true),
    row("Std.Collections", (5, 4), false),
    row("Std.Console", (1, 15), true),
    row("Std.Core", (3, 16), false),
    row("Std.Debug", (5, 12), true),
    row("Std.Dictionary", (5, 5), true),
    row("Std.Drop", (2, 5), true),
    row("Std.Environment", (5, 8), true),
    row("Std.Err", (3, 7), true),
    row("Std.Func", (2, 11), true),
    row("Std.Future", (6, 2), true),
    row("Std.HashSet", (5, 5), true),
    row("Std.Html", (5, 14), true),
    row("Std.IClone", (3, 10), true),
    row("Std.IComparable", (3, 10), true),
    row("Std.IDefault", (3, 10), true),
    row("Std.IDisplay", (1, 15), true),
    row("Std.IEnumerable", (5, 6), true),
    row("Std.IEnumerator", (5, 6), true),
    row("Std.IEquatable", (3, 10), true),
    row("Std.IError", (3, 7), true),
    row("Std.IFrom", (3, 10), true),
    row("Std.IFuture", (6, 2), true),
    row("Std.IHashable", (3, 10), true),
    row("Std.IHole", (3, 17), true),
    row("Std.IInterpolate", (3, 17), true),
    row("Std.INumber", (3, 10), true),
    row("Std.IParse", (5, 3), true),
    row("Std.Inject", (6, 9), false),
    row("Std.Instant", (5, 8), true),
    row("Std.Intrinsics", (5, 1), false),
    row("Std.Json", (5, 10), false),
    row("Std.List", (5, 4), true),
    row("Std.Literal", (5, 14), true),
    row("Std.Log", (5, 15), true),
    row("Std.Math", (5, 8), true),
    row("Std.MathF", (5, 8), true),
    row("Std.Mem", (2, 5), false),
    row("Std.Meta", (4, 2), false),
    row("Std.MonoTime", (5, 8), true),
    row("Std.Net", (6, 6), false),
    row("Std.Net.Http", (6, 6), false),
    row("Std.Ok", (3, 7), true),
    row("Std.Option", (3, 5), true),
    row("Std.ReadOnlySpan", (2, 9), true),
    row("Std.ReferenceEquals", (2, 6), true),
    row("Std.Report", (5, 17), true),
    row("Std.Result", (3, 7), true),
    row("Std.Secret", (5, 16), true),
    row("Std.Span", (2, 9), true),
    row("Std.Task", (6, 3), true),
    row("Std.Testing", (5, 12), false),
    row("Std.Time", (5, 8), false),
    row("Std.TimeSpan", (5, 8), true),
    row("Std.Todo", (1, 15), true),
    row("Std.Trace", (5, 15), true),
    row("Std.Unreachable", (1, 15), true),
    row("Std.Url", (5, 14), true),
    row("Std.panic", (1, 15), true),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::resolve::PRELUDE;

    #[test]
    fn prelude_matches_the_table() {
        let prelude: BTreeSet<String> = PRELUDE.iter().map(|name| format!("Std.{name}")).collect();
        let rows: BTreeSet<String> = LIBRARY
            .iter()
            .filter(|row| row.prelude)
            .map(|row| row.path.to_owned())
            .collect();
        assert_eq!(prelude, rows);
    }

    #[test]
    fn rows_are_sorted_once_each_under_std() {
        for pair in LIBRARY.windows(2) {
            assert!(
                pair[0].path < pair[1].path,
                "{} before {}",
                pair[0].path,
                pair[1].path
            );
        }
        for row in LIBRARY {
            assert!(row.path.starts_with("Std."), "{}", row.path);
            assert!(row.milestone.0 >= 1 && row.milestone.1 >= 1, "{}", row.path);
        }
    }
}
