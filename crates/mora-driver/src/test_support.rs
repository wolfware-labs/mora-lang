//! Helpers for the tests of the crates above this one.

#[cfg(all(unix, feature = "test-support"))]
pub use crate::cache::{CacheFixture, RemovalSample, StdCacheSample, executable_producer};

#[cfg(all(unix, any(test, feature = "test-support")))]
use std::{fs, io, path::Path};

/// Whether the project search lets the group write the ancestor `folder`
/// (folder table row 1, §17.11), asked the way the search asks it: the folder's group may not
/// write it, or the group is the user's private group and the folder has no
/// access ACL. A test whose outcome depends on the machine's groups reads its
/// expectation here.
#[cfg(all(unix, any(test, feature = "test-support")))]
pub fn group_may_write_ancestor(folder: &Path) -> io::Result<bool> {
    let metadata = fs::metadata(folder)?;
    crate::trust::group_write_is_private(&metadata, crate::trust::is_private_group, || {
        crate::trust::has_access_acl_at(folder)
    })
}

/// Spells `folder` as `<folder>/../<its own last component>`. Joining paths
/// would remove the parent component from a verbatim Windows path.
#[cfg(test)]
pub(crate) fn with_parent_component(folder: &std::path::Path) -> std::path::PathBuf {
    use std::ffi::OsStr;
    use std::path::{Component, MAIN_SEPARATOR_STR, PathBuf};

    let parts = [
        folder.as_os_str(),
        OsStr::new(".."),
        folder.file_name().unwrap(),
    ];
    let path = PathBuf::from(parts.join(OsStr::new(MAIN_SEPARATOR_STR)));
    assert!(path.components().any(|part| part == Component::ParentDir));
    path
}

#[cfg(unix)]
pub(crate) fn fixture_std(db: &mut crate::Database, source: &str) -> mora_span::Project {
    let file = db.file(
        "src/Nested.mr",
        "fixture-std/Nested.mr",
        mora_span::SourceText::new(source.to_owned())
            .unwrap_or_else(|_| panic!("fixture Std exceeds the source limit")),
    );
    mora_span::Project::new(
        db,
        "std".to_owned(),
        vec![file],
        "Std".to_owned(),
        mora_span::ProjectKind::Lib,
        "src/Program.mr".to_owned(),
        Vec::new(),
        true,
    )
}

/// The identity and bytes of a source at the time of the check.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub struct CheckedSourceForBench {
    identity: crate::fs::EntryId,
    bytes: Vec<u8>,
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
impl CheckedSourceForBench {
    /// Reads the identity of `name` and keeps the bytes supplied by the caller.
    pub fn of(
        folder: &std::path::Path,
        name: &std::ffi::OsStr,
        bytes: &[u8],
    ) -> std::io::Result<Self> {
        let folder = crate::fs::SourceFolder::open(folder, &[]).map_err(Self::error)?;
        Ok(Self {
            identity: folder.file_identity(name)?,
            bytes: bytes.to_vec(),
        })
    }

    /// Replaces `name` with `new` if its identity and bytes still match.
    pub fn replace(
        &self,
        folder: &std::path::Path,
        name: &std::ffi::OsStr,
        new: &[u8],
    ) -> std::io::Result<()> {
        let folder = crate::fs::SourceFolder::open(folder, &[]).map_err(Self::error)?;
        let expected = crate::fs::Expected {
            identity: self.identity,
            bytes: &self.bytes,
        };
        folder
            .replace_unchanged(name, &expected, new)
            .map_err(Self::error)
    }

    fn error(problem: crate::fs::ReplaceProblem) -> std::io::Error {
        match problem {
            crate::fs::ReplaceProblem::Io(error) => error,
            other => std::io::Error::other(format!("{other:?}")),
        }
    }
}

/// Replaces a single source in the benchmark's scratch folder.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn replace_unchanged_for_bench(
    folder: &std::path::Path,
    name: &std::ffi::OsStr,
    expected: &[u8],
    new: &[u8],
) -> std::io::Result<()> {
    CheckedSourceForBench::of(folder, name, expected)?.replace(folder, name, new)
}

/// Counts the safe fixes selected and those waiting for the next round.
#[cfg(feature = "test-support")]
pub fn select_fixes_for_bench(
    diagnostics: &[mora_diag::Diagnostic],
    sources: &dyn mora_diag::Sources,
) -> (usize, usize) {
    let filter = crate::fix::FixFilter {
        level: mora_diag::Applicability::Safe,
        codes: Default::default(),
    };
    let mut selected = 0;
    let mut waiting = 0;
    for (_, _, result) in crate::fix::select_fixes(diagnostics, sources, &filter) {
        match result {
            Ok(_) => selected += 1,
            Err(crate::NotApplied::Waits) => waiting += 1,
            Err(_) => {}
        }
    }
    (selected, waiting)
}

#[cfg(all(test, feature = "test-support"))]
mod bench_helpers {
    use mora_diag::{Diagnostic, Files, Fix, Label, TextEdit, codes};
    use mora_span::{Span, TextRange};

    use super::*;

    #[test]
    fn select_fixes_for_bench_counts_selected_and_waiting_fixes() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "abc");
        let b = files.add("src/b.mr", "def");
        let first = Span::new(a, TextRange::new(0.into(), 1.into()));
        let second = Span::new(b, TextRange::new(1.into(), 2.into()));
        let diagnostic = |message, edits: Vec<TextEdit>| {
            Diagnostic::error(codes::MR0111, "problem", Label::unlabeled(edits[0].span))
                .with_fix(Fix::safe(message, edits))
        };
        let diagnostics = [
            diagnostic("replace", vec![TextEdit::replace(first, "x")]),
            diagnostic("touch", vec![TextEdit::insert(a, first.range.end(), "y")]),
            diagnostic("independent", vec![TextEdit::replace(second, "q")]),
            diagnostic(
                "two files",
                vec![
                    TextEdit::insert(a, 3.into(), "z"),
                    TextEdit::insert(b, 0.into(), "z"),
                ],
            ),
        ];
        assert_eq!(select_fixes_for_bench(&diagnostics, &files), (2, 1));
    }

    #[test]
    fn checked_source_for_bench_reports_a_removed_source_as_changed() {
        use std::ffi::OsStr;
        use std::fs;

        let root = mora_test_support::Scratch::in_temp("bench-replace-missing");
        let name = OsStr::new("main.mr");
        let path = root.join(name);
        fs::write(&path, b"old").unwrap();
        let checked = CheckedSourceForBench::of(&root, name, b"old").unwrap();
        fs::remove_file(&path).unwrap();

        let changed = checked.replace(&root, name, b"new").unwrap_err();
        assert_eq!(changed.to_string(), "Changed");
        assert!(!path.exists());
        assert!(fs::read_dir(&root).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn replace_unchanged_for_bench_replaces_or_refuses() {
        use std::ffi::OsStr;

        if nix::unistd::geteuid().is_root() {
            return;
        }
        let root = mora_test_support::Scratch::in_temp("bench-replace");
        let name = OsStr::new("main.mr");
        let path = root.join(name);
        fs::write(&path, b"old").unwrap();
        replace_unchanged_for_bench(&root, name, b"old", b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");

        let changed = replace_unchanged_for_bench(&root, name, b"old", b"other").unwrap_err();
        assert_eq!(changed.to_string(), "Changed");
        assert_eq!(fs::read(&path).unwrap(), b"new");

        let mode = mora_test_support::ModeGuard::set(root.path(), 0o555);
        let denied = replace_unchanged_for_bench(&root, name, b"new", b"other").unwrap_err();
        drop(mode);
        assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    /// A folder its group cannot write passes whatever the machine's groups
    /// are; whether a group-writable one passes depends on them.
    #[test]
    fn a_folder_its_group_cannot_write_passes() {
        let folder = mora_test_support::Scratch::in_temp("test-support-not-group-writable");
        let _mode = mora_test_support::ModeGuard::set(folder.path(), 0o755);
        assert!(group_may_write_ancestor(folder.path()).unwrap());
    }
}
