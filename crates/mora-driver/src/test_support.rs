//! Helpers for the tests of the crates above this one.

#[cfg(all(unix, feature = "std-cache-fixture"))]
pub use crate::cache::{CacheFixture, StdCacheSample, executable_producer};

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
