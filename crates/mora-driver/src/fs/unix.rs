//! Handle-relative project discovery on Unix.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use nix::dir::{Dir, OwningIter};
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, open, openat, readlinkat};
use nix::sys::stat::{Mode, SFlag, fstatat};

use super::{Kind, OpenProblem};

pub(crate) struct Directory(File);

const DIR_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);
const ROOT_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_DIRECTORY)
    .union(OFlag::O_CLOEXEC);
const FILE_FLAGS: OFlag = OFlag::O_RDONLY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK)
    .union(OFlag::O_CLOEXEC);

impl Directory {
    /// Opens the project folder by its path: the kernel follows links in it and
    /// above it and needs only search permission on the folders above (§17.3).
    pub(super) fn root(path: &Path) -> Result<Self, OpenProblem> {
        let path = std::path::absolute(path)?;
        open(path.as_path(), ROOT_FLAGS, Mode::empty())
            .map(|fd| Self(File::from(fd)))
            .map_err(directory_problem)
    }

    pub(crate) fn open_dir(&self, name: &OsStr) -> Result<Self, OpenProblem> {
        openat(&self.0, name, DIR_FLAGS, Mode::empty())
            .map(|fd| Self(File::from(fd)))
            .map_err(directory_problem)
    }

    pub(crate) fn open_file(&self, name: &OsStr) -> Result<(File, Metadata), OpenProblem> {
        let before = self.stat(name)?;
        if kind(before.st_mode) != Kind::Regular {
            return Err(OpenProblem::NonRegular);
        }
        self.open_existing_file(name, before)
    }

    fn open_existing_file(
        &self,
        name: &OsStr,
        before: nix::sys::stat::FileStat,
    ) -> Result<(File, Metadata), OpenProblem> {
        let fd = openat(&self.0, name, FILE_FLAGS, Mode::empty()).map_err(|error| match error {
            Errno::ELOOP => OpenProblem::NonRegular,
            error => io::Error::from(error).into(),
        })?;
        let file = File::from(fd);
        let current = file.metadata()?;
        #[allow(
            clippy::unnecessary_cast,
            reason = "stat field widths vary by Unix platform"
        )]
        let identity = (before.st_dev as u64, before.st_ino as u64);
        if !regular(&current) || (current.dev(), current.ino()) != identity {
            return Err(OpenProblem::NonRegular);
        }
        Ok((file, current))
    }

    fn stat(&self, name: &OsStr) -> io::Result<nix::sys::stat::FileStat> {
        fstatat(&self.0, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(io::Error::from)
    }

    /// The owner and target of `name` when it is a symbolic link, read
    /// without following it.
    pub(crate) fn link(&self, name: &OsStr) -> io::Result<Option<(u32, PathBuf)>> {
        let status = self.stat(name)?;
        if SFlag::from_bits_truncate(status.st_mode) & SFlag::S_IFMT != SFlag::S_IFLNK {
            return Ok(None);
        }
        let target = readlinkat(&self.0, name).map_err(io::Error::from)?;
        Ok(Some((status.st_uid, PathBuf::from(target))))
    }

    pub(super) fn kind(&self, name: &OsStr) -> io::Result<Kind> {
        Ok(kind(self.stat(name)?.st_mode))
    }

    pub(super) fn entries(&self) -> io::Result<Entries> {
        Dir::openat(&self.0, ".", DIR_FLAGS, Mode::empty())
            .map(|dir| Entries(dir.into_iter()))
            .map_err(io::Error::from)
    }
}

fn directory_problem(error: Errno) -> OpenProblem {
    match error {
        Errno::ENOTDIR | Errno::ELOOP => OpenProblem::NonRegular,
        error => io::Error::from(error).into(),
    }
}

fn kind(mode: nix::libc::mode_t) -> Kind {
    let flags = SFlag::from_bits_truncate(mode);
    match flags & SFlag::S_IFMT {
        SFlag::S_IFREG => Kind::Regular,
        SFlag::S_IFDIR => Kind::Directory,
        _ => Kind::Other,
    }
}

pub(super) fn open_lock(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK;
    regular_lock(options.custom_flags(flags.bits()).open(path)?)
}

/// `file`, an opened lock file, when it is a regular file.
fn regular_lock(file: File) -> io::Result<File> {
    if !regular(&file.metadata()?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular lock file",
        ));
    }
    Ok(file)
}

pub(super) fn real_directory(metadata: &Metadata) -> bool {
    metadata.is_dir()
}

pub(super) fn regular(metadata: &Metadata) -> bool {
    metadata.is_file()
}

pub(super) struct Entries(OwningIter);

impl Iterator for Entries {
    type Item = io::Result<OsString>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0
            .by_ref()
            .map(|entry| entry.map(|entry| entry.file_name().to_bytes().to_vec()))
            .find(|name| !matches!(name.as_deref(), Ok(b"." | b"..")))
            .map(|name| name.map(OsString::from_vec).map_err(io::Error::from))
    }
}

impl Directory {
    pub(crate) fn cache_root(path: &Path) -> Result<Self, OpenProblem> {
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            return Err(OpenProblem::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected an absolute directory path without parent components",
            )));
        }
        Self::root(path)
    }

    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    pub(crate) fn handle(&self) -> &File {
        &self.0
    }

    pub(crate) fn check_cache_parent(&self) -> io::Result<()> {
        let metadata = self.0.metadata()?;
        if metadata.uid() != nix::unistd::geteuid().as_raw() || metadata.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "cache directory is shared",
            ));
        }
        Ok(())
    }

    pub(crate) fn is_directory(&self, name: &OsStr, held: &Self) -> bool {
        #[allow(
            clippy::unnecessary_cast,
            reason = "stat field widths vary by Unix platform"
        )]
        let identity = |stat: nix::sys::stat::FileStat| (stat.st_dev as u64, stat.st_ino as u64);
        self.stat(name)
            .ok()
            .zip(held.0.metadata().ok())
            .is_some_and(|(stat, file)| {
                kind(stat.st_mode) == Kind::Directory && identity(stat) == (file.dev(), file.ino())
            })
    }

    pub(crate) fn make_dir(&self, name: &OsStr) -> io::Result<()> {
        use nix::sys::stat::mkdirat;
        mkdirat(&self.0, name, Mode::S_IRWXU).map_err(io::Error::from)
    }

    /// Opens the lock file `name`, made when it is missing, never through a
    /// link, and refuses anything but a regular file.
    pub(crate) fn open_lock(&self, name: &OsStr) -> io::Result<File> {
        let flags = FILE_FLAGS | OFlag::O_RDWR | OFlag::O_CREAT;
        regular_lock(File::from(
            openat(&self.0, name, flags, Mode::S_IRUSR | Mode::S_IWUSR).map_err(io::Error::from)?,
        ))
    }

    pub(crate) fn make_file(&self, name: &OsStr) -> io::Result<File> {
        let flags = FILE_FLAGS | OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL;
        openat(&self.0, name, flags, Mode::S_IRUSR | Mode::S_IWUSR)
            .map(File::from)
            .map_err(io::Error::from)
    }

    pub(crate) fn install_file(&self, source: &OsStr, destination: &OsStr) -> io::Result<()> {
        nix::unistd::linkat(&self.0, source, &self.0, destination, AtFlags::empty())
            .map_err(io::Error::from)
    }

    pub(crate) fn replace_file(
        &self,
        source: &OsStr,
        destination_dir: &Directory,
        destination: &OsStr,
    ) -> io::Result<()> {
        nix::fcntl::renameat(&self.0, source, &destination_dir.0, destination)
            .map_err(io::Error::from)
    }

    pub(crate) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        use nix::unistd::{UnlinkatFlags, unlinkat};
        unlinkat(&self.0, name, UnlinkatFlags::NoRemoveDir).map_err(io::Error::from)
    }

    pub(crate) fn remove_dir(&self, name: &OsStr) -> io::Result<()> {
        use nix::unistd::{UnlinkatFlags, unlinkat};
        unlinkat(&self.0, name, UnlinkatFlags::RemoveDir).map_err(io::Error::from)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_file_handle_is_checked_against_the_entry_that_was_listed() {
        let root = mora_test_support::Scratch::in_temp("source-entry-changed");
        let path = root.join("source.mr");
        let old = root.join("old.mr");
        fs::write(&path, b"original").unwrap();
        let directory = Directory::root(&root).unwrap();
        let name = OsStr::new("source.mr");
        let before = directory.stat(name).unwrap();

        fs::rename(&path, &old).unwrap();
        fs::write(&path, b"different file").unwrap();
        assert!(matches!(
            directory.open_existing_file(name, before),
            Err(OpenProblem::NonRegular)
        ));

        fs::remove_file(&path).unwrap();
        symlink(&old, &path).unwrap();
        assert!(matches!(
            directory.open_existing_file(name, before),
            Err(OpenProblem::NonRegular)
        ));
        assert_eq!(fs::read(&old).unwrap(), b"original");
    }
}

#[cfg(test)]
mod cache_folder_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::fs::{ReadProblem, Refusal};

    #[test]
    fn a_cache_root_is_an_absolute_path_without_parent_components() {
        for path in ["relative", "/a/../b"] {
            let refused = Directory::cache_root(Path::new(path));
            assert!(
                matches!(&refused, Err(OpenProblem::Io(error)) if error.kind() == io::ErrorKind::InvalidInput),
                "{path}"
            );
        }
    }

    #[test]
    fn a_cache_parent_that_others_or_the_group_can_write_is_shared() {
        let root = mora_test_support::Scratch::in_temp("cache-parent-mode");
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let directory = Directory::cache_root(root.path()).unwrap();
        directory.check_cache_parent().unwrap();
        for mode in [0o770, 0o707] {
            fs::set_permissions(root.path(), fs::Permissions::from_mode(mode)).unwrap();
            let error = directory.check_cache_parent().unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{mode:o}");
        }
    }

    #[test]
    fn a_refused_read_becomes_an_error_that_says_why() {
        let long = io::Error::from(ReadProblem::Refused(Refusal::TooLong(5)));
        assert_eq!(long.kind(), io::ErrorKind::InvalidData);
        assert_eq!(long.to_string(), "cache entry is too large");
        let irregular = io::Error::from(ReadProblem::Refused(Refusal::NonRegular));
        assert_eq!(irregular.to_string(), "expected a regular cache path");
    }
}
