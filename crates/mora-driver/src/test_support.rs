//! Helpers for the tests of the crates above this one.

#[cfg(all(unix, feature = "std-cache-fixture"))]
pub use crate::cache::{CacheFixture, StdCacheSample, executable_producer};

#[cfg(all(unix, any(test, feature = "test-support")))]
use std::{fs, io, path::Path};

/// Whether the project search lets the group write the ancestor `folder`
/// (§17.1), asked the way the search asks it: the folder's group may not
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

/// Replaces a single source in the benchmark's scratch folder.
#[cfg(feature = "std-cache-fixture")]
#[doc(hidden)]
pub fn replace_unchanged_for_bench(
    folder: &std::path::Path,
    name: &std::ffi::OsStr,
    expected: &[u8],
    new: &[u8],
) -> std::io::Result<()> {
    let folder = crate::fs::Directory::root(folder)?;
    let expected = crate::fs::Expected {
        identity: crate::fs::file_identity(&folder, name)?,
        bytes: expected,
    };
    folder
        .replace_unchanged(name, &expected, new)
        .map_err(|problem| match problem {
            crate::fs::ReplaceProblem::Io(error) => error,
            other => std::io::Error::other(format!("{other:?}")),
        })
}

/// Counts the safe fixes selected and those waiting for the next round.
#[cfg(feature = "std-cache-fixture")]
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
