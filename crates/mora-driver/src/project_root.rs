//! Finding the nearest project (§17.1) in an ancestor that folder table row 1 allows (§17.11).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{ProjectIoError, discover::MANIFEST};

/// Finds a project from its current directory or a qualifying ancestor.
/// The current directory is always searched, even when it could not be used
/// as an ancestor. The reader will diagnose a non-regular manifest.
pub fn find_project(current: &Path) -> Result<PathBuf, ProjectIoError> {
    #[cfg(unix)]
    return find_project_with(
        current,
        crate::trust::is_private_group,
        crate::trust::has_access_acl_at,
    );
    #[cfg(windows)]
    return find_project_in(current, qualifies);
}

/// [`find_project`] on Unix, asking `private_group` whether a group is the
/// user's private group and `access_acl` whether a folder has an access ACL:
/// the tests' seams.
#[cfg(unix)]
fn find_project_with(
    current: &Path,
    private_group: impl Fn(u32) -> bool,
    access_acl: impl Fn(&Path) -> io::Result<bool>,
) -> Result<PathBuf, ProjectIoError> {
    find_project_in(current, |folder| {
        qualifies(folder, &private_group, &access_acl)
    })
}

fn find_project_in(
    current: &Path,
    qualifies: impl Fn(&Path) -> Result<bool, ProjectIoError>,
) -> Result<PathBuf, ProjectIoError> {
    let here = std::path::absolute(current).map_err(|source| io_error(current, source))?;
    if has_manifest(&here)? {
        return Ok(here);
    }
    let mut stopped = here.as_path();
    for ancestor in here.ancestors().skip(1) {
        stopped = ancestor;
        if !qualifies(ancestor)? {
            break;
        }
        if has_manifest(ancestor)? {
            return Ok(ancestor.to_owned());
        }
    }
    Err(io_error(
        stopped,
        io::Error::new(io::ErrorKind::NotFound, "no project found; stopped here"),
    ))
}

fn has_manifest(folder: &Path) -> Result<bool, ProjectIoError> {
    let manifest = folder.join(MANIFEST);
    match fs::symlink_metadata(&manifest) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(&manifest, error)),
    }
}

/// An ancestor that is a link is judged by its target (folder table row 1, §17.11). A link there
/// adds no reach: the current directory lies below it, so its own path, which
/// is searched unconditionally, already resolves through the same link.
/// A group-writable ancestor qualifies only when the group is the user's
/// private group and the folder has no access ACL (folder table row 1, §17.11), the rule
/// [`crate::trust::group_write_is_private`] states; an ACL that cannot be
/// read is an error naming the folder.
#[cfg(unix)]
fn qualifies(
    folder: &Path,
    private_group: impl Fn(u32) -> bool,
    access_acl: impl Fn(&Path) -> io::Result<bool>,
) -> Result<bool, ProjectIoError> {
    use std::os::unix::fs::MetadataExt;

    let metadata = fs::metadata(folder).map_err(|source| io_error(folder, source))?;
    if !metadata.is_dir()
        || metadata.uid() != nix::unistd::Uid::effective().as_raw()
        || metadata.mode() & 0o002 != 0
    {
        return Ok(false);
    }
    crate::trust::group_write_is_private(&metadata, private_group, || access_acl(folder))
        .map_err(|source| io_error(folder, source))
}

#[cfg(windows)]
fn qualifies(folder: &Path) -> Result<bool, ProjectIoError> {
    // Without a user profile folder to compare with, no ancestor qualifies and
    // the search stops here, as it does for a folder the user does not own.
    let Some(home) = std::env::home_dir().and_then(|home| home.canonicalize().ok()) else {
        return Ok(false);
    };
    let folder_path = folder
        .canonicalize()
        .map_err(|source| io_error(folder, source))?;
    Ok(folder_path.starts_with(home))
}

fn io_error(path: &Path, source: io::Error) -> ProjectIoError {
    ProjectIoError {
        path: path.to_owned(),
        source,
    }
}

// Two attributes, so lints see a test module (`cfg(all(test, unix))` hides it).
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    /// A group that is not the user's private group, as one with other members.
    fn shared(_: u32) -> bool {
        false
    }

    /// The user's private group.
    fn private(_: u32) -> bool {
        true
    }

    fn no_acl(_: &Path) -> io::Result<bool> {
        Ok(false)
    }

    /// A project at `root/project` with a `src` folder, the project folder
    /// given `mode`; returns the project folder and its guard.
    fn project_with_mode(root: &Path, mode: u32) -> (PathBuf, mora_test_support::ModeGuard) {
        let project = root.join("project");
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(project.join(MANIFEST), "").unwrap();
        let guard = mora_test_support::ModeGuard::set(&project, mode);
        (project, guard)
    }

    #[test]
    fn a_group_writable_ancestor_qualifies_only_for_the_users_own_group_without_acl() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "project-group-ancestor");
        let (project, _mode) = project_with_mode(&root, 0o775);
        let src = project.join("src");
        // Another member of the group could put a manifest there.
        let error = find_project_with(&src, shared, no_acl).unwrap_err();
        assert_eq!(error.path, project);
        assert_eq!(error.source.kind(), io::ErrorKind::NotFound);
        assert_eq!(find_project_with(&src, private, no_acl).unwrap(), project);
        // An access ACL's entries show only as the group bits.
        let error = find_project_with(&src, private, |_| Ok(true)).unwrap_err();
        assert_eq!(error.path, project);
        assert_eq!(error.source.kind(), io::ErrorKind::NotFound);
        // ACLs that cannot be read leave unknown who may write the folder.
        let unreadable = |_: &Path| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the folder's ACLs cannot be checked",
            ))
        };
        let error = find_project_with(&src, private, unreadable).unwrap_err();
        assert_eq!(error.path, project);
        assert_eq!(error.source.kind(), io::ErrorKind::PermissionDenied);
    }

    /// A folder that someone else owns does not qualify, even one that only its
    /// owner can write: the root folder, owned by root.
    #[test]
    fn a_folder_owned_by_someone_else_does_not_qualify() {
        if nix::unistd::Uid::effective().is_root() {
            return;
        }
        assert!(!qualifies(Path::new("/"), private, no_acl).unwrap());
    }

    #[test]
    fn the_current_folder_is_searched_whatever_its_group_may_write() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "project-group-current");
        let (project, _mode) = project_with_mode(&root, 0o775);
        assert_eq!(
            find_project_with(&project, shared, no_acl).unwrap(),
            project
        );
    }

    #[test]
    fn an_ancestor_the_group_cannot_write_needs_no_group_or_acl_check() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "project-group-none");
        let (project, _mode) = project_with_mode(&root, 0o755);
        let unasked = |_: &Path| -> io::Result<bool> { panic!("no ACL check is due") };
        assert_eq!(
            find_project_with(&project.join("src"), shared, unasked).unwrap(),
            project
        );
    }

    #[test]
    fn a_project_in_an_unsearchable_directory_reports_the_manifest_path() {
        let privileged = nix::unistd::Uid::effective().is_root();
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "project-unsearchable");
        let mode = mora_test_support::ModeGuard::set(root.path(), 0o0);
        let result = find_project(root.path());
        drop(mode);
        if !privileged {
            let error = result.unwrap_err();
            assert_eq!(error.path, root.join(MANIFEST));
            assert_eq!(error.source.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn a_link_ancestor_is_searched_through_its_target() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "project-linked-ancestor");
        let real = root.join("real-project");
        fs::create_dir_all(real.join("src")).unwrap();
        fs::write(real.join(MANIFEST), "").unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        assert_eq!(find_project(&alias.join("src")).unwrap(), alias);
    }

    #[test]
    fn a_link_ancestor_whose_target_others_can_write_stops_the_search() {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "project-linked-open");
        let real = root.join("real-project");
        fs::create_dir_all(real.join("src")).unwrap();
        fs::write(real.join(MANIFEST), "").unwrap();
        let _mode = mora_test_support::ModeGuard::set(&real, 0o777);
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let error = find_project(&alias.join("src")).unwrap_err();
        assert_eq!(error.path, alias);
        assert_eq!(error.source.kind(), io::ErrorKind::NotFound);
    }
}
