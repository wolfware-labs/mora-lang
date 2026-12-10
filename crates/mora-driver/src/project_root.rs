//! Finding the nearest project in an allowed ancestor directory (§17.1).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{ProjectIoError, fs::MANIFEST};

/// Finds a project from its current directory or a qualifying ancestor.
/// The current directory is always searched, even when it could not be used
/// as an ancestor. The reader will diagnose a non-regular manifest.
pub fn find_project(current: &Path) -> Result<PathBuf, ProjectIoError> {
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

/// An ancestor that is a link is judged by its target (§17.1). A link there
/// adds no reach: the current directory lies below it, so its own path, which
/// is searched unconditionally, already resolves through the same link.
#[cfg(unix)]
fn qualifies(folder: &Path) -> Result<bool, ProjectIoError> {
    use std::os::unix::fs::MetadataExt;

    let metadata = fs::metadata(folder).map_err(|source| io_error(folder, source))?;
    Ok(metadata.is_dir()
        && metadata.uid() == nix::unistd::Uid::effective().as_raw()
        && metadata.mode() & 0o002 == 0)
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

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_project_in_an_unsearchable_directory_reports_the_manifest_path() {
        let privileged = nix::unistd::Uid::effective().is_root();
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "project-unsearchable");
        let original = fs::metadata(root.path()).unwrap().permissions();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o0)).unwrap();
        let result = find_project(root.path());
        fs::set_permissions(root.path(), original).unwrap();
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
        fs::set_permissions(&real, fs::Permissions::from_mode(0o777)).unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let error = find_project(&alias.join("src")).unwrap_err();
        assert_eq!(error.path, alias);
        assert_eq!(error.source.kind(), io::ErrorKind::NotFound);
    }
}
