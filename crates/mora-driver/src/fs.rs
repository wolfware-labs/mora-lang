//! Bounded project input from regular files (§17.2, §17.3).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mora_diag::{Diagnostic, Label, codes};
use mora_pkg::Manifest;
use mora_span::{FileId, LineIndex, SourceText, Span, TextError};

use crate::{Database, ProjectFile};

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

use platform::Entries;
pub(crate) use platform::{Directory, EntryId};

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

pub(crate) const MANIFEST: &str = "mora.toml";
const MAX_MANIFEST_LEN: u64 = 1024 * 1024;
/// The most entries (files, folders, links and the rest) that discovery visits
/// under `src/`. A tree of refused entries is bounded by it as well.
const MAX_ENTRIES: usize = 65_536;
/// How many levels of folders below the one it removes
/// [`Directory::remove_tree`] goes down. A work folder the build makes holds
/// `.run`, whose copy of the debug folder is one level deeper and holds the
/// folders `dsymutil` made (the copy's own bound is derived from this one),
/// and `.previous`, one level above the entries it keeps; a deeper tree was
/// made by hand, and the walk refuses it rather than recurse as deep as the
/// tree goes.
pub(crate) const MAX_TREE_DEPTH: usize = 16;

/// A project path that the driver could not access.
#[derive(Debug)]
pub struct ProjectIoError {
    pub path: PathBuf,
    pub source: io::Error,
}

impl std::fmt::Display for ProjectIoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cannot read {}: {}", self.path.display(), self.source)
    }
}

impl std::error::Error for ProjectIoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// A project's sources in relative path order, and files discovery refused.
#[derive(Debug, Default)]
pub struct Discovery {
    pub files: Vec<ProjectFile>,
    pub diagnostics: Vec<Diagnostic>,
}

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

/// Registers the manifest in the analysis database and reads its settings.
/// The manifest is not one of the project's Mora sources.
pub fn parse_manifest(
    db: &mut Database,
    text: Result<SourceText, TextError>,
) -> (FileId, Result<Manifest, Vec<Diagnostic>>) {
    let text = match text {
        Ok(text) if text.len() as u64 <= MAX_MANIFEST_LEN => text,
        Ok(_) | Err(TextError::TooLarge { .. }) => {
            let id = db.rejected_file(MANIFEST);
            return (id, Err(vec![manifest_too_long(id)]));
        }
        Err(error) => {
            let id = db.rejected_file(MANIFEST);
            return (id, Err(vec![mora_syntax::text_diagnostic(id, error)]));
        }
    };
    let file = db.file(MANIFEST, MANIFEST, text);
    let id = file.id(db);
    (id, Manifest::parse(file.text(db), id))
}

/// Reads and registers the root's regular manifest.
pub fn read_manifest(
    db: &mut Database,
    root: &Path,
) -> Result<(FileId, Result<Manifest, Vec<Diagnostic>>), ProjectIoError> {
    let path = root.join(MANIFEST);
    match Directory::root(root)
        .map_err(ReadProblem::from)
        .and_then(|dir| read_regular(&dir, MANIFEST.as_ref(), MAX_MANIFEST_LEN))
    {
        Ok(bytes) => Ok(parse_manifest(db, SourceText::from_bytes(bytes))),
        Err(ReadProblem::Refused(Refusal::TooLong(_))) => {
            let id = db.rejected_file(MANIFEST);
            Ok((id, Err(vec![manifest_too_long(id)])))
        }
        Err(ReadProblem::Refused(Refusal::NonRegular)) => {
            let id = db.rejected_file(MANIFEST);
            Ok((id, Err(vec![not_regular(id)])))
        }
        Err(ReadProblem::Io(source)) => Err(ProjectIoError { path, source }),
    }
}

fn manifest_too_long(file: FileId) -> Diagnostic {
    Diagnostic::error(
        codes::MR0506,
        "the project manifest must be at most 1 MiB",
        Label::unlabeled(Span::file_start(file)),
    )
}

fn not_regular(file: FileId) -> Diagnostic {
    Diagnostic::error(
        codes::MR0507,
        "project files and directories must be regular files or real directories",
        Label::unlabeled(Span::file_start(file)),
    )
}

/// Discovers the `.mr` files built with the project, refusing links and
/// special files. Diagnostics use the same database as compilation.
pub fn discover(
    db: &mut Database,
    root: &Path,
    manifest: FileId,
) -> Result<Discovery, ProjectIoError> {
    discover_with_identity(db, root, manifest).map(|(found, _)| found)
}

pub(crate) fn discover_with_identity(
    db: &mut Database,
    root: &Path,
    manifest: FileId,
) -> Result<(Discovery, BTreeMap<String, EntryId>), ProjectIoError> {
    discover_with_limit(db, root, manifest, MAX_ENTRIES)
}

fn discover_with_limit(
    db: &mut Database,
    root: &Path,
    manifest: FileId,
    limit: usize,
) -> Result<(Discovery, BTreeMap<String, EntryId>), ProjectIoError> {
    let show_io = |relative: &Path, source| ProjectIoError {
        path: root.join(relative),
        source,
    };
    let mut found = Discovery::default();
    let mut identities = BTreeMap::new();
    let src = match Directory::root(root).and_then(|dir| dir.open_dir("src".as_ref())) {
        Ok(dir) => dir,
        Err(OpenProblem::Io(source)) if source.kind() == io::ErrorKind::NotFound => {
            return Ok((found, identities));
        }
        Err(OpenProblem::Io(source)) => return Err(show_io(Path::new("src"), source)),
        Err(OpenProblem::NonRegular) => {
            found.diagnostics.push(not_regular(db.rejected_file("src")));
            return Ok((found, identities));
        }
    };
    let mut pending =
        vec![Walk::new(src, "src".to_owned()).map_err(|source| show_io(Path::new("src"), source))?];
    let mut refused = Vec::new();
    let mut visited = 0;
    while let Some(parent) = pending.last_mut() {
        let Some(entry) = parent.entries.next() else {
            pending.pop();
            continue;
        };
        let name = entry.map_err(|err| show_io(Path::new(&parent.relative), err))?;
        if visited == limit {
            found.diagnostics.push(Diagnostic::error(
                codes::MR0509,
                format!("a project may have at most {limit} files and folders under src"),
                Label::unlabeled(Span::file_start(manifest)),
            ));
            break;
        }
        visited += 1;
        let relative = format!("{}/{}", parent.relative, name.to_string_lossy());
        let full = Path::new(&relative);
        let Some(text_name) = name.to_str() else {
            refused.push((relative, Refusal::NonRegular));
            continue;
        };
        let kind = parent
            .dir
            .kind(&name)
            .map_err(|source| show_io(full, source))?;
        let attempt = match kind {
            Kind::Directory => match parent.dir.open_dir(&name) {
                Ok(dir) => {
                    let walk =
                        Walk::new(dir, relative.clone()).map_err(|source| show_io(full, source))?;
                    pending.push(walk);
                    continue;
                }
                Err(problem) => Err(problem.into()),
            },
            Kind::Regular if text_name.ends_with(".mr") && !text_name.ends_with(".tests.mr") => {
                read_source(&parent.dir, &name, LineIndex::MAX_LEN as u64)
            }
            Kind::Regular => continue,
            Kind::Other => Err(ReadProblem::Refused(Refusal::NonRegular)),
        };
        match attempt {
            Ok((bytes, identity)) => {
                identities.insert(relative.clone(), identity);
                found.files.push(ProjectFile {
                    shown: relative.clone(),
                    path: relative,
                    bytes,
                });
            }
            Err(ReadProblem::Io(source)) => return Err(show_io(full, source)),
            Err(ReadProblem::Refused(problem)) => refused.push((relative, problem)),
        }
    }
    found.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    refused.sort_by(|a, b| a.0.cmp(&b.0));
    found
        .diagnostics
        .extend(refused.into_iter().map(|(path, problem)| {
            let id = db.rejected_file(path);
            match problem {
                Refusal::NonRegular => not_regular(id),
                Refusal::TooLong(len) => {
                    mora_syntax::text_diagnostic(id, TextError::TooLarge { len })
                }
            }
        }));
    Ok((found, identities))
}

/// A directory and its streaming iterator, kept on the traversal stack.
struct Walk {
    dir: Directory,
    relative: String,
    entries: Entries,
}

impl Walk {
    fn new(dir: Directory, relative: String) -> io::Result<Self> {
        let entries = dir.entries()?;
        Ok(Self {
            dir,
            relative,
            entries,
        })
    }
}

fn read_source(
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

mod replace {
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
}

#[cfg(test)]
mod tests;
