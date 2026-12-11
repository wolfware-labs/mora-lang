//! A per-user integrity key stored outside the project.

mod unix;

#[cfg(test)]
mod tests;

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::fs::Directory;

use super::{entropy, temporary_name};

const KEY_FILE: &str = "cache-key";
const KEY_BYTES: usize = blake3::KEY_LEN;

pub(super) fn cache_key(
    location: &KeyLocation,
    project: &Directory,
) -> io::Result<[u8; KEY_BYTES]> {
    cache_key_at(location, project, entropy)
}

/// A trusted base candidate and the fixed directories to create below it.
pub(super) struct KeyLocation {
    base: PathBuf,
    children: &'static [&'static str],
}

impl KeyLocation {
    /// The key folder directly below `base`. macOS names no such base
    /// (`select`), so there only the tests and the fixtures use it.
    #[cfg(any(test, feature = "std-cache-fixture", not(target_os = "macos")))]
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

    /// An absolute `XDG_CACHE_HOME`, else `~/.cache`; both must be absolute.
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

fn cache_key_at(
    location: &KeyLocation,
    project: &Directory,
    fill: impl Fn(&mut [u8]) -> io::Result<()>,
) -> io::Result<[u8; KEY_BYTES]> {
    cache_key_for(location, project, fill, crate::trust::is_private_group)
}

/// [`cache_key_at`] with `private_group` deciding whether a group is the
/// user's own, so a test can stand in for a group with other members.
fn cache_key_for(
    location: &KeyLocation,
    project: &Directory,
    fill: impl Fn(&mut [u8]) -> io::Result<()>,
    private_group: impl Fn(u32) -> bool,
) -> io::Result<[u8; KEY_BYTES]> {
    // A group that can write a folder from the base down could move the next
    // one away and put another folder of the user's in its place, holding a
    // key it knows.
    let (mut directory, missing) = unix::trusted_base(&location.base, project)?;
    unix::check_group_write(directory.handle(), &private_group)?;
    // The base's own missing folders, then the fixed ones below it, each made
    // for the user alone and judged as it is reached.
    let below = missing
        .iter()
        .map(OsString::as_os_str)
        .chain(location.children.iter().map(OsStr::new));
    for name in below {
        directory = key_directory(&directory, name, project)?;
        unix::check_user_folder(directory.handle())?;
        unix::check_group_write(directory.handle(), &private_group)?;
    }
    let private = key_directory(&directory, OsStr::new("mora"), project)?;
    unix::check_private(private.handle(), 0o700)?;
    match read_key(&private) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create_key(&private, fill, write_complete_key)
        }
        result => result,
    }
}

fn key_directory(parent: &Directory, name: &OsStr, project: &Directory) -> io::Result<Directory> {
    let child = match parent.create_private_dir(name) {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => parent.open_dir(name)?,
        Err(error) => return Err(error),
    };
    if unix::same_directory(&child, project)? {
        return Err(untrusted());
    }
    Ok(child)
}

fn read_key(directory: &Directory) -> io::Result<[u8; KEY_BYTES]> {
    let (file, _) = directory.open_file(KEY_FILE.as_ref())?;
    unix::check_private(&file, 0o600)?;
    // One byte past the key's length shows a longer file without reading it.
    let mut bytes = Vec::with_capacity(KEY_BYTES + 1);
    file.take(KEY_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    bytes.try_into().map_err(|_| invalid_key())
}

fn create_key(
    directory: &Directory,
    fill: impl Fn(&mut [u8]) -> io::Result<()>,
    write: impl FnOnce(File, &[u8; KEY_BYTES]) -> io::Result<()>,
) -> io::Result<[u8; KEY_BYTES]> {
    const ATTEMPTS: usize = 8;
    for _ in 0..ATTEMPTS {
        let temporary = temporary_name("key", &fill)?;
        let file = match directory.make_file(temporary.as_ref()) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let temporary = TemporaryKey {
            name: temporary,
            parent: directory,
        };
        prepare_key(file, &fill, write)?;
        let installed = directory.install_file(temporary.name.as_ref(), KEY_FILE.as_ref());
        drop(temporary);
        match installed {
            Ok(()) => return read_key(directory),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return read_key(directory);
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot reserve a temporary cache key",
    ))
}

fn prepare_key(
    file: File,
    fill: impl FnOnce(&mut [u8]) -> io::Result<()>,
    write: impl FnOnce(File, &[u8; KEY_BYTES]) -> io::Result<()>,
) -> io::Result<()> {
    unix::check_private(&file, 0o600)?;
    let mut bytes = [0; KEY_BYTES];
    fill(&mut bytes)?;
    write(file, &bytes)
}

fn write_complete_key(mut file: File, bytes: &[u8; KEY_BYTES]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

struct TemporaryKey<'a> {
    name: String,
    parent: &'a Directory,
}

impl Drop for TemporaryKey<'_> {
    fn drop(&mut self) {
        let _ = self.parent.remove_entry(self.name.as_ref());
    }
}

fn untrusted() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "cache key storage is not private",
    )
}

fn invalid_key() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid cache key length")
}
