//! The fix writer replaces a source file through its held folder (§17.6).

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use super::{
    COUNTER_TRIES, Directory, EntryId, OpenProblem, counter_name, make_unique,
    platform::{self, KeptMode, TempFile, check_replace_rules},
};

pub(crate) struct Expected<'a> {
    pub(crate) identity: EntryId,
    pub(crate) bytes: &'a [u8],
}

pub(in crate::fs) enum ReplaceStep<'a> {
    BeforeTemp,
    BeforeFinalCheck(
        #[cfg_attr(not(test), expect(dead_code, reason = "only the tests read it"))] &'a OsStr,
    ),
}

#[derive(Debug)]
pub(crate) enum ReplaceProblem {
    Io(io::Error),
    NonRegular,
    Changed,
    ReadOnly,
    Linked,
    #[cfg(windows)]
    Busy,
}

impl From<io::Error> for ReplaceProblem {
    fn from(error: io::Error) -> Self {
        if platform::is_gone(&error) {
            Self::Changed
        } else {
            Self::Io(error)
        }
    }
}

impl From<OpenProblem> for ReplaceProblem {
    fn from(problem: OpenProblem) -> Self {
        match problem {
            OpenProblem::Io(error) => error.into(),
            OpenProblem::NonRegular => Self::NonRegular,
        }
    }
}

pub(crate) struct SourceFolder {
    root: PathBuf,
    parts: Vec<OsString>,
    held: EntryId,
    folder: Directory,
}

impl SourceFolder {
    pub(crate) fn open(root: &Path, parts: &[&OsStr]) -> Result<Self, ReplaceProblem> {
        let mut folder = Directory::root(root)?;
        for part in parts {
            folder = folder.open_dir(part)?;
        }
        Ok(Self {
            root: root.to_owned(),
            parts: parts.iter().map(|part| part.to_os_string()).collect(),
            held: folder.id()?,
            folder,
        })
    }

    #[cfg(any(test, feature = "std-cache-fixture"))]
    pub(in crate::fs) fn folder(&self) -> &Directory {
        &self.folder
    }

    #[cfg(feature = "std-cache-fixture")]
    pub(crate) fn file_identity(&self, name: &OsStr) -> io::Result<EntryId> {
        super::file_identity(self.folder(), name)
    }

    /// Checks that the path from the project folder, followed without links,
    /// still leads to the folder the writer holds (§17.6). The rename goes
    /// through that held folder, so where the fix lands depends only on that
    /// folder: a folder above it renamed or replaced while the path still
    /// leads to it changes nothing, and a missing folder, a link or another
    /// folder at the end of the path refuses the fix.
    fn still_held(&self) -> Result<(), ReplaceProblem> {
        let mut folder = Directory::root(&self.root)?;
        for part in &self.parts {
            folder = folder.open_dir(part)?;
        }
        if folder.id()? != self.held {
            return Err(ReplaceProblem::Changed);
        }
        Ok(())
    }

    /// Replaces one regular file in this folder only if its identity and bytes
    /// still match at the final check. A save between that check and the
    /// rename can still be lost (§17.6).
    pub(crate) fn replace_unchanged(
        &self,
        name: &OsStr,
        expected: &Expected<'_>,
        new: &[u8],
    ) -> Result<(), ReplaceProblem> {
        self.replace_unchanged_with(name, expected, new, |_| {})
    }

    pub(in crate::fs) fn replace_unchanged_with(
        &self,
        name: &OsStr,
        expected: &Expected<'_>,
        new: &[u8],
        mut pause: impl FnMut(ReplaceStep<'_>),
    ) -> Result<(), ReplaceProblem> {
        if Path::new(name).file_name() != Some(name) {
            return Err(ReplaceProblem::NonRegular);
        }
        let (mut source, identity) = self.folder.open_to_replace(name)?;
        let mode = check_source(identity, &source, expected)?;

        pause(ReplaceStep::BeforeTemp);
        let (candidate, file) = reserve_temp(|candidate| self.folder.make_file(candidate))?;
        let temp = TempFile::new(&self.folder, candidate, file);
        (&temp.file).write_all(new)?;
        temp.finish(&mode)?;
        temp.file.sync_all()?;
        pause(ReplaceStep::BeforeFinalCheck(&temp.name));

        source.rewind()?;
        if check_source(self.folder.child_id(name)?, &source, expected)? != mode {
            return Err(ReplaceProblem::Changed);
        }
        self.still_held()?;
        self.folder.rename_temp_over(temp, name)
    }
}

fn check_source(
    current: EntryId,
    source: &File,
    expected: &Expected<'_>,
) -> Result<KeptMode, ReplaceProblem> {
    if current != expected.identity {
        return Err(ReplaceProblem::Changed);
    }
    let mode = check_replace_rules(source)?;
    if !same_bytes(source, expected.bytes)? {
        return Err(ReplaceProblem::Changed);
    }
    Ok(mode)
}

pub(super) fn reserve_temp<T>(
    create: impl FnMut(&OsStr) -> io::Result<T>,
) -> io::Result<(OsString, T)> {
    make_unique(
        COUNTER_TRIES,
        || Ok(counter_name(".mora-fix-", ".tmp")),
        create,
    )?
    .ok_or_else(|| io::ErrorKind::AlreadyExists.into())
}

/// Reads at most one byte past the expected length, even if the source grows.
pub(super) fn same_bytes(mut reader: impl Read, mut expected: &[u8]) -> io::Result<bool> {
    let mut buffer = [0; 8192];
    loop {
        let limit = buffer.len().min(expected.len() + 1);
        let read = match reader.read(&mut buffer[..limit]) {
            Ok(0) => return Ok(expected.is_empty()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let Some(rest) = expected.strip_prefix(&buffer[..read]) else {
            return Ok(false);
        };
        expected = rest;
    }
}

#[cfg(test)]
mod tests;
