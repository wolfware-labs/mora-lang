//! Handle-relative project discovery on Unix.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use nix::dir::{Dir, OwningIter};
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, open, openat};
use nix::sys::stat::{Mode, SFlag, fstatat, mkdirat};
use nix::unistd::{UnlinkatFlags, unlinkat};

use super::{Kind, OpenProblem, replaced};

#[derive(Debug)]
pub(crate) struct Directory(File);

/// What tells one folder from another: its device and inode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FolderId {
    device: u64,
    inode: u64,
}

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
    pub(crate) fn root(path: &Path) -> Result<Self, OpenProblem> {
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

    /// Opens the folder `name` like [`Directory::open_dir`], but on Linux
    /// settles for a handle that can only be passed through when the folder
    /// cannot be read, so that its owner can still make things in it. Listing
    /// such a handle fails with the permission error.
    pub(crate) fn open_dir_to_pass_through(&self, name: &OsStr) -> Result<Self, OpenProblem> {
        match self.open_dir(name) {
            #[cfg(target_os = "linux")]
            Err(OpenProblem::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied => {
                let flags = DIR_FLAGS.union(OFlag::O_PATH);
                openat(&self.0, name, flags, Mode::empty())
                    .map(|fd| Self(File::from(fd)))
                    .map_err(directory_problem)
            }
            result => result,
        }
    }

    /// Makes the folder `name`, which must not exist, and returns it open.
    pub(crate) fn create_dir(&self, name: &OsStr) -> io::Result<Self> {
        mkdirat(&self.0, name, Mode::from_bits_truncate(0o777)).map_err(io::Error::from)?;
        self.open_created_dir(name)
    }

    /// Opens the folder `name` this process just made. Unix hands back no
    /// handle for a new folder, so another could rename a folder onto the
    /// name first; a folder that is not empty is not the new one, and is
    /// refused and left as it is. An empty one swapped in has nothing to lose.
    pub(crate) fn open_created_dir(&self, name: &OsStr) -> io::Result<Self> {
        let folder = self.open_dir(name)?;
        if folder.entries()?.next().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "another folder took the new folder's name",
            ));
        }
        Ok(folder)
    }

    /// Opens the lock file `name` of this folder for reading and writing,
    /// made when `create` says so, and never through a link.
    pub(crate) fn open_lock(&self, name: &OsStr, create: bool) -> io::Result<File> {
        let open = |flags| openat(&self.0, name, flags, Mode::from_bits_truncate(0o666));
        let fd = if create {
            create_or_open(open)
        } else {
            open(LOCK_FLAGS)
        }
        .map_err(io::Error::from)?;
        let file = File::from(fd);
        if !regular(&file.metadata()?) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular lock file",
            ));
        }
        Ok(file)
    }

    /// Removes the entry `name`, which is not a folder, itself: a link is
    /// removed, never what it points at.
    pub(super) fn remove_entry(&self, name: &OsStr) -> io::Result<()> {
        unlinkat(&self.0, name, UnlinkatFlags::NoRemoveDir).map_err(io::Error::from)
    }

    /// Removes the empty folder `name` after checking that it is still the
    /// folder `id`. Unix removes a folder only by name, so an empty folder
    /// swapped in between the check and the removal is removed instead; one
    /// that holds anything is refused by the removal itself.
    pub(super) fn remove_empty_dir_if(&self, name: &OsStr, id: FolderId) -> io::Result<()> {
        if self.open_dir(name)?.id()? != id {
            return Err(replaced());
        }
        unlinkat(&self.0, name, UnlinkatFlags::RemoveDir).map_err(io::Error::from)
    }

    /// The identity of this folder.
    pub(crate) fn id(&self) -> io::Result<FolderId> {
        let metadata = self.0.metadata()?;
        Ok(FolderId {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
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

    pub(crate) fn kind(&self, name: &OsStr) -> io::Result<Kind> {
        Ok(kind(self.stat(name)?.st_mode))
    }

    pub(crate) fn entries(&self) -> io::Result<Entries> {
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

/// How a lock file is opened: for reading and writing, never through a link,
/// never waiting on a special file.
const LOCK_FLAGS: OFlag = OFlag::O_RDWR
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_NONBLOCK)
    .union(OFlag::O_CLOEXEC);

/// How many times [`create_or_open`] tries before it gives up on a lock file
/// that keeps vanishing.
const LOCK_CREATE_TRIES: usize = 3;

/// Opens a lock file that may not exist yet, `open` taking the flags: it makes
/// the file exclusively, and when it exists already opens it plainly. Two
/// builds making the same lock file at once can see it missing for a moment
/// (seen on APFS as `ENOENT` from an `O_CREAT` open), so a missing file is
/// tried again, [`LOCK_CREATE_TRIES`] times in all; any other error is
/// returned at once.
fn create_or_open(mut open: impl FnMut(OFlag) -> nix::Result<OwnedFd>) -> nix::Result<OwnedFd> {
    let mut tries = 1;
    loop {
        let opened = match open(LOCK_FLAGS | OFlag::O_CREAT | OFlag::O_EXCL) {
            Err(Errno::EEXIST) => open(LOCK_FLAGS),
            opened => opened,
        };
        match opened {
            Err(Errno::ENOENT) if tries < LOCK_CREATE_TRIES => tries += 1,
            opened => return opened,
        }
    }
}

pub(crate) fn real_directory(metadata: &Metadata) -> bool {
    metadata.is_dir()
}

pub(crate) fn regular(metadata: &Metadata) -> bool {
    metadata.is_file()
}

pub(crate) struct Entries(OwningIter);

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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_lock_file_that_vanishes_once_while_it_is_made_is_opened_on_a_later_try() {
        let root = mora_test_support::Scratch::in_temp("lock-create-race");
        let folder = Directory::root(&root).unwrap();
        let name = OsStr::new("dev.lock");
        let mut calls = 0;
        let fd = create_or_open(|flags| {
            calls += 1;
            if calls == 1 {
                return Err(Errno::ENOENT);
            }
            openat(&folder.0, name, flags, Mode::from_bits_truncate(0o666))
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert!(File::from(fd).try_lock().is_ok());
        // An existing lock file is opened, not refused for existing.
        let again =
            create_or_open(|flags| openat(&folder.0, name, flags, Mode::from_bits_truncate(0o666)));
        assert!(again.is_ok());
    }

    #[test]
    fn a_lock_file_that_keeps_vanishing_is_an_error_after_the_bound() {
        let mut calls = 0;
        let error = create_or_open(|_| {
            calls += 1;
            // Past the bound by a margin, a different error ends a loop that
            // no longer counts its tries, so the test fails instead of hanging.
            if calls > LOCK_CREATE_TRIES + 5 {
                Err(Errno::EIO)
            } else {
                Err(Errno::ENOENT)
            }
        })
        .unwrap_err();
        assert_eq!(error, Errno::ENOENT);
        assert_eq!(calls, LOCK_CREATE_TRIES);
    }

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
