//! The private standard library cache folder.

#[path = "folder/unix.rs"]
mod unix;

#[cfg(test)]
#[path = "folder/tests.rs"]
mod tests;

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use crate::fs::{Directory, EntryId};

/// A trusted base candidate and the fixed directories to create below it.
pub(super) struct KeyLocation {
    base: PathBuf,
    children: &'static [&'static str],
}

impl KeyLocation {
    /// The cache folder directly below `base`. macOS names no such base
    /// (`select`), so there only the tests and the fixtures use it.
    #[cfg(any(test, feature = "test-support", not(target_os = "macos")))]
    pub(super) fn at(base: &Path) -> Self {
        Self {
            base: base.to_owned(),
            children: &[],
        }
    }

    /// The per-user cache location the environment names, when it names one.
    pub(super) fn from_environment() -> Option<Self> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
        Self::select(home.as_deref(), cache.as_deref())
    }

    /// An absolute `XDG_CACHE_HOME`, else `~/.cache` under an absolute home.
    #[cfg(not(target_os = "macos"))]
    fn select(home: Option<&Path>, xdg: Option<&Path>) -> Option<Self> {
        if let Some(base) = xdg.filter(|path| path.is_absolute()) {
            return Some(Self::at(base));
        }
        let base = home.filter(|path| path.is_absolute())?.to_owned();
        Some(Self {
            base,
            children: &[".cache"],
        })
    }

    /// `~/Library/Caches`, with an absolute home.
    #[cfg(target_os = "macos")]
    fn select(home: Option<&Path>, _cache: Option<&Path>) -> Option<Self> {
        let base = home.filter(|path| path.is_absolute())?.to_owned();
        Some(Self {
            base,
            children: &["Library", "Caches"],
        })
    }
}

pub(super) fn cache_folder(location: &KeyLocation, project: &Directory) -> io::Result<Directory> {
    cache_folder_for(location, project, crate::trust::is_private_group)
}

/// [`cache_folder`] with `private_group` deciding whether a group is the
/// user's own, so a test can stand in for a group with other members.
fn cache_folder_for(
    location: &KeyLocation,
    project: &Directory,
    private_group: impl Fn(u32) -> bool,
) -> io::Result<Directory> {
    let project_id = project.id()?;
    let (mut directory, missing) = unix::trusted_base(&location.base, project_id)?;
    unix::check_group_write(directory.handle(), &private_group)?;
    // The base's own missing folders, then the fixed ones below it, each made
    // for the user alone and judged as it is reached.
    let below = missing
        .iter()
        .map(OsString::as_os_str)
        .chain(location.children.iter().map(OsStr::new));
    for name in below {
        directory = child_directory(&directory, name, project_id)?;
        unix::check_user_folder(directory.handle())?;
        unix::check_group_write(directory.handle(), &private_group)?;
    }
    for name in ["mora", "std"] {
        directory = child_directory(&directory, OsStr::new(name), project_id)?;
        unix::check_private(directory.handle(), 0o700)?;
    }
    Ok(directory)
}

fn child_directory(parent: &Directory, name: &OsStr, project_id: EntryId) -> io::Result<Directory> {
    let child = parent.make_or_open_dir(name, Directory::create_private_dir, false)?;
    refuse_project(&child, project_id)?;
    Ok(child)
}

fn refuse_project(folder: &Directory, project: EntryId) -> io::Result<()> {
    if folder.id()? == project {
        return Err(untrusted());
    }
    Ok(())
}

fn untrusted() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "cache folder is not private",
    )
}
