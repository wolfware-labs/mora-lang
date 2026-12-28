//! Bounded project input from regular files (§17.2, §17.3).

use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io::{self, Read};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
#[path = "fs/unix.rs"]
mod platform;
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "opens each child relative to its folder's handle through the NT calls"
)]
#[path = "fs/windows.rs"]
mod platform;

pub(crate) use platform::{Directory, Entries, EntryId};

pub(crate) fn real_directory(metadata: &Metadata) -> bool {
    platform::real_directory(metadata)
}

impl Directory {
    /// Makes the folder `name` with `make`, or opens it when it is there
    /// already, through this handle and never through a link, so a folder
    /// above swapped for a link after this one was opened does not move where
    /// `name` is made; a link or a file in its place is refused. A folder made
    /// here is the handle `make` returned. `pass_through` opens an existing
    /// folder as [`Directory::open_dir_to_pass_through`] does.
    pub(crate) fn make_or_open_dir(
        &self,
        name: &OsStr,
        make: fn(&Self, &OsStr) -> io::Result<Self>,
        pass_through: bool,
    ) -> Result<Self, OpenProblem> {
        match make(self, name) {
            Ok(folder) => Ok(folder),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if pass_through {
                    self.open_dir_to_pass_through(name)
                } else {
                    self.open_dir(name)
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Removes the folder `name` and everything in it, each entry through the
    /// handle of its own folder and never through a link: a link or junction
    /// in the tree is removed itself, and what it points at is left alone. It
    /// removes only while the name still refers to the folder `id`, the one
    /// the caller made or judged: a folder someone renamed into that place is
    /// left, with an error. Everything in the folder goes through the handle
    /// that was checked. On Windows the folder itself is deleted through a
    /// handle checked the same way. Unix removes a folder only by name, so the
    /// emptied folder goes by name after one more check: an empty folder
    /// swapped in between that check and the removal is removed in its place.
    /// It holds nothing, and a folder that holds anything cannot be removed
    /// that way. Renaming the checked folder to a private name first would
    /// not close this: that rename also goes by name, and anyone who can
    /// write the parent can see the private name.
    /// A tree more than [`MAX_TREE_DEPTH`] folders deep is refused before
    /// anything below that depth is touched.
    pub(crate) fn remove_tree(&self, name: &OsStr, id: EntryId) -> io::Result<()> {
        let folder = self.open_dir(name)?;
        if folder.id()? != id {
            return Err(replaced());
        }
        self.remove_opened(name, folder, id, MAX_TREE_DEPTH)
    }

    /// Empties the open `folder`, this folder's child `name` whose identity is
    /// `id`, through its own handle, then removes it if the name still refers
    /// to it, with the Unix limit [`Directory::remove_tree`] states.
    fn remove_opened(
        &self,
        name: &OsStr,
        folder: Directory,
        id: EntryId,
        depth: usize,
    ) -> io::Result<()> {
        let names = folder.entries()?.collect::<io::Result<Vec<_>>>()?;
        for entry in names {
            if folder.kind(&entry)? == Kind::Directory {
                let Some(depth) = depth.checked_sub(1) else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "the folder is nested too deeply to remove",
                    ));
                };
                let child = folder.open_dir(&entry)?;
                let child_id = child.id()?;
                folder.remove_opened(&entry, child, child_id, depth)?;
            } else {
                folder.remove_entry(&entry)?;
            }
        }
        drop(folder);
        self.remove_empty_dir_if(name, id)
    }
}

/// The error for a name that no longer refers to the folder to remove.
fn replaced() -> io::Error {
    io::Error::other("the name no longer refers to the folder to remove")
}

/// How many levels of folders below the one it removes
/// [`Directory::remove_tree`] goes down. A work folder the build makes holds
/// `.run`, whose copy of the debug folder is one level deeper and holds the
/// folders `dsymutil` made (the copy's own bound is derived from this one),
/// and `.previous`, one level above the entries it keeps; a deeper tree was
/// made by hand, and the walk refuses it rather than recurse as deep as the
/// tree goes.
pub(crate) const MAX_TREE_DEPTH: usize = 16;

#[derive(Debug)]
pub(crate) enum OpenProblem {
    Io(io::Error),
    NonRegular,
}

impl From<OpenProblem> for io::Error {
    fn from(problem: OpenProblem) -> Self {
        match problem {
            OpenProblem::Io(error) => error,
            OpenProblem::NonRegular => {
                io::Error::new(io::ErrorKind::InvalidInput, "expected a real directory")
            }
        }
    }
}

impl From<io::Error> for OpenProblem {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
pub(crate) enum ReadProblem {
    Io(io::Error),
    Refused(Refusal),
}

#[derive(Debug)]
pub(crate) enum Refusal {
    NonRegular,
    TooLong(u64),
}

impl From<OpenProblem> for ReadProblem {
    fn from(error: OpenProblem) -> Self {
        match error {
            OpenProblem::Io(error) => Self::Io(error),
            OpenProblem::NonRegular => Self::Refused(Refusal::NonRegular),
        }
    }
}

#[cfg(unix)]
impl From<ReadProblem> for io::Error {
    fn from(problem: ReadProblem) -> Self {
        match problem {
            ReadProblem::Io(error) => error,
            ReadProblem::Refused(Refusal::NonRegular) => {
                io::Error::new(io::ErrorKind::InvalidData, "expected a regular cache path")
            }
            ReadProblem::Refused(Refusal::TooLong(_)) => {
                io::Error::new(io::ErrorKind::InvalidData, "cache entry is too large")
            }
        }
    }
}

impl From<io::Error> for ReadProblem {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Directory,
    Regular,
    Other,
}

pub(crate) fn read_source(
    dir: &Directory,
    name: &OsStr,
    limit: u64,
) -> Result<(Vec<u8>, EntryId), ReadProblem> {
    let (file, metadata) = dir.open_file(name)?;
    let identity = platform::opened_id(&file, &metadata)?;
    let bytes = read_bounded(file, metadata.len(), limit)?;
    Ok((bytes, identity))
}

#[cfg(any(test, feature = "std-cache-fixture"))]
pub(crate) fn file_identity(dir: &Directory, name: &OsStr) -> io::Result<EntryId> {
    let (file, metadata) = dir.open_file(name)?;
    platform::opened_id(&file, &metadata)
}

pub(crate) fn read_regular(
    dir: &Directory,
    name: &OsStr,
    limit: u64,
) -> Result<Vec<u8>, ReadProblem> {
    let (file, metadata) = dir.open_file(name)?;
    read_bounded(file, metadata.len(), limit)
}

fn read_bounded(reader: impl Read, len: u64, limit: u64) -> Result<Vec<u8>, ReadProblem> {
    if len > limit {
        return Err(ReadProblem::Refused(Refusal::TooLong(len)));
    }
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(ReadProblem::Refused(Refusal::TooLong(bytes.len() as u64)));
    }
    Ok(bytes)
}

pub(crate) const COUNTER_TRIES: usize = 256;

pub(crate) fn counter_name(prefix: &str, suffix: &str) -> OsString {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let index = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}{}-{index}{suffix}", std::process::id()).into()
}

/// Reserve a build folder or source temp under a counter name, or a cache
/// key or workspace under a random name. Only a collision during creation
/// retries. Each caller supplies its own bound and exhaustion error.
pub(crate) fn make_unique<N: AsRef<OsStr>, T>(
    tries: usize,
    mut name: impl FnMut() -> io::Result<N>,
    mut create: impl FnMut(&OsStr) -> io::Result<T>,
) -> io::Result<Option<(N, T)>> {
    for _ in 0..tries {
        let candidate = name()?;
        match create(candidate.as_ref()) {
            Ok(entry) => return Ok(Some((candidate, entry))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

pub(crate) use replace::{Expected, ReplaceProblem, SourceFolder};

mod replace;

#[cfg(test)]
mod tests;
