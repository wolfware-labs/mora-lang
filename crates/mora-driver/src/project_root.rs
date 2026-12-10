//! Finding the nearest project in an allowed ancestor directory (§17.1).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{ProjectIoError, fs::MANIFEST};

/// Finds a project from its current directory or a qualifying ancestor.
/// The current directory is always searched, even when it could not be used
/// as an ancestor. The reader will diagnose a non-regular manifest.
pub fn find_project(current: &Path) -> Result<PathBuf, ProjectIoError> {
    let current = std::path::absolute(current).map_err(|source| io_error(current, source))?;
    let mut ancestors = current.ancestors();
    let here = ancestors.next().unwrap_or(&current);
    if has_manifest(here)? {
        return Ok(here.to_owned());
    }
    let mut stopped = here;
    for ancestor in ancestors {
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

#[cfg(unix)]
fn qualifies(folder: &Path) -> Result<bool, ProjectIoError> {
    use std::os::unix::fs::MetadataExt;

    let metadata = fs::symlink_metadata(folder).map_err(|source| io_error(folder, source))?;
    Ok(metadata.is_dir()
        && metadata.uid() == nix::unistd::Uid::effective().as_raw()
        && metadata.mode() & 0o002 == 0)
}

#[cfg(windows)]
fn qualifies(folder: &Path) -> Result<bool, ProjectIoError> {
    let Some(profile) = std::env::var_os("USERPROFILE").filter(|path| !path.is_empty()) else {
        return Ok(false);
    };
    let profile = PathBuf::from(profile);
    let home = profile
        .canonicalize()
        .map_err(|source| io_error(&profile, source))?;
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
        if nix::unistd::Uid::effective().is_root() {
            return;
        }
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "project-unsearchable");
        let original = fs::metadata(root.path()).unwrap().permissions();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o0)).unwrap();
        let result = find_project(root.path());
        fs::set_permissions(root.path(), original).unwrap();
        let error = result.unwrap_err();
        assert_eq!(error.path, root.join(MANIFEST));
        assert_eq!(error.source.kind(), io::ErrorKind::PermissionDenied);
    }
}
