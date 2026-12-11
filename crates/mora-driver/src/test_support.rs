//! Helpers for the tests of the crates above this one.

#[cfg(all(unix, feature = "std-cache-fixture"))]
pub use crate::cache::{CacheFixture, StdCacheSample, executable_producer};

#[cfg(all(unix, feature = "test-support"))]
use std::{fs, io, path::Path};

/// Whether the project search lets the group write the ancestor `folder`
/// (§17.1), asked the way the search asks it: the folder's group may not
/// write it, or the group is the user's private group and the folder has no
/// access ACL. A test whose outcome depends on the machine's groups reads its
/// expectation here.
#[cfg(all(unix, feature = "test-support"))]
pub fn group_may_write_ancestor(folder: &Path) -> io::Result<bool> {
    let metadata = fs::metadata(folder)?;
    crate::trust::group_write_is_private(&metadata, crate::trust::is_private_group, || {
        crate::trust::has_access_acl_at(folder)
    })
}
