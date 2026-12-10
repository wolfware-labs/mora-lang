//! Handle-relative project discovery on Unix.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use nix::dir::{Dir, OwningIter};
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, open, openat};
use nix::sys::stat::{Mode, SFlag, fstatat};

use super::{Kind, OpenProblem};

pub(super) struct Directory(File);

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

    pub(super) fn open_dir(&self, name: &OsStr) -> Result<Self, OpenProblem> {
        openat(&self.0, name, DIR_FLAGS, Mode::empty())
            .map(|fd| Self(File::from(fd)))
            .map_err(directory_problem)
    }

    pub(super) fn open_file(&self, name: &OsStr) -> Result<(File, Metadata), OpenProblem> {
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
    let file = options.custom_flags(flags.bits()).open(path)?;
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
        for entry in self.0.by_ref() {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => return Some(Err(error.into())),
            };
            let name = entry.file_name().to_bytes();
            if !matches!(name, b"." | b"..") {
                return Some(Ok(OsString::from_vec(name.to_vec())));
            }
        }
        None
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
