//! Handle-relative project discovery on Unix.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use nix::dir::{Dir, OwningIter};
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, open, openat, readlinkat};
use nix::sys::stat::{Mode, SFlag, fstatat, mkdirat};
use nix::unistd::{UnlinkatFlags, unlinkat};

use super::{Kind, OpenProblem, replaced};

#[derive(Debug)]
pub(crate) struct Directory(File);

/// The device and inode identify a file or folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EntryId {
    device: u64,
    inode: u64,
}

/// Whether `error` says the entry is gone: missing, or (Windows) being deleted.
/// Permission errors and links are not gone.
pub(in crate::fs) fn is_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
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

    /// Makes the folder `name`, which must not exist, with the modes the
    /// umask leaves, as the build's other folders get, and returns it open.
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

    /// Makes the folder `name`, which must not exist, for its owner alone
    /// whatever the umask, and returns it open: the cache's folders and the
    /// key's (§14.15).
    pub(crate) fn create_private_dir(&self, name: &OsStr) -> io::Result<Self> {
        mkdirat(&self.0, name, Mode::S_IRWXU).map_err(io::Error::from)?;
        self.open_created_dir(name)
    }

    /// Opens the lock file `name` of this folder for reading and writing,
    /// made with the modes the umask leaves when `create` says so, and never
    /// through a link.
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
    pub(crate) fn remove_entry(&self, name: &OsStr) -> io::Result<()> {
        unlinkat(&self.0, name, UnlinkatFlags::NoRemoveDir).map_err(io::Error::from)
    }

    /// Removes the empty folder `name` after checking that it is still the
    /// folder `id`. Unix removes a folder only by name, so an empty folder
    /// swapped in between the check and the removal is removed instead; one
    /// that holds anything is refused by the removal itself.
    pub(super) fn remove_empty_dir_if(&self, name: &OsStr, id: EntryId) -> io::Result<()> {
        if self.open_dir(name)?.id()? != id {
            return Err(replaced());
        }
        unlinkat(&self.0, name, UnlinkatFlags::RemoveDir).map_err(io::Error::from)
    }

    /// The identity of this folder.
    pub(crate) fn id(&self) -> io::Result<EntryId> {
        Ok(EntryId::of(&self.0.metadata()?))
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
        if !regular(&current) || EntryId::of(&current) != EntryId::from_stat(&before) {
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
}

impl EntryId {
    fn of(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }

    #[allow(
        clippy::unnecessary_cast,
        reason = "stat field widths vary by Unix platform"
    )]
    fn from_stat(stat: &nix::sys::stat::FileStat) -> Self {
        Self {
            device: stat.st_dev as u64,
            inode: stat.st_ino as u64,
        }
    }
}

pub(super) fn opened_id(_: &File, metadata: &Metadata) -> io::Result<EntryId> {
    Ok(EntryId::of(metadata))
}

pub(super) use replace::{KeptMode, TempFile, check_replace_rules};

mod replace {
    use std::ffi::{OsStr, OsString};
    use std::fs::{File, Permissions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::{Directory, EntryId};
    use crate::fs::ReplaceProblem;

    #[derive(PartialEq, Eq)]
    pub(in crate::fs) struct KeptMode(u32);

    pub(in crate::fs) fn check_replace_rules(source: &File) -> Result<KeptMode, ReplaceProblem> {
        let metadata = source.metadata()?;
        if metadata.uid() != nix::unistd::geteuid().as_raw() || metadata.mode() & 0o200 == 0 {
            return Err(ReplaceProblem::ReadOnly);
        }
        if metadata.nlink() != 1 {
            return Err(ReplaceProblem::Linked);
        }
        Ok(KeptMode(metadata.mode() & 0o777))
    }

    impl Directory {
        pub(in crate::fs) fn open_to_replace(
            &self,
            name: &OsStr,
        ) -> Result<(File, EntryId), ReplaceProblem> {
            let (file, metadata) = self.open_file(name)?;
            Ok((file, EntryId::of(&metadata)))
        }

        pub(in crate::fs) fn child_id(&self, name: &OsStr) -> Result<EntryId, ReplaceProblem> {
            Ok(EntryId::from_stat(&self.stat(name)?))
        }

        pub(in crate::fs) fn rename_temp_over(
            &self,
            mut temp: TempFile<'_>,
            name: &OsStr,
        ) -> Result<(), ReplaceProblem> {
            if !temp.still_named()? {
                return Err(ReplaceProblem::Changed);
            }
            self.replace_file(&temp.name, self, name)?;
            temp.armed = false;
            Ok(())
        }
    }

    pub(in crate::fs) struct TempFile<'a> {
        folder: &'a Directory,
        pub(in crate::fs) name: OsString,
        pub(in crate::fs) file: File,
        armed: bool,
    }

    impl<'a> TempFile<'a> {
        pub(in crate::fs) fn new(folder: &'a Directory, name: OsString, file: File) -> Self {
            Self {
                folder,
                name,
                file,
                armed: true,
            }
        }

        pub(in crate::fs) fn finish(&self, mode: &KeptMode) -> io::Result<()> {
            self.file.set_permissions(Permissions::from_mode(mode.0))
        }

        fn still_named(&self) -> Result<bool, ReplaceProblem> {
            Ok(self.folder.child_id(&self.name)? == EntryId::of(&self.file.metadata()?))
        }
    }

    impl Drop for TempFile<'_> {
        fn drop(&mut self) {
            if self.armed && self.still_named().unwrap_or(false) {
                let _ = self.folder.remove_entry(&self.name);
            }
        }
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
