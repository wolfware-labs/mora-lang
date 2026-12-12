//! Project build output and per-build temporary directories (§17.3).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mora_target::{ObjectFormat, Target};

use crate::compile::check_project_name;
use crate::fs::{Directory, FolderId, Kind};
use crate::{BuildError, ProfileName};

#[cfg(unix)]
mod cache;
#[cfg(unix)]
pub(crate) use cache::CacheDirectory;

#[cfg(unix)]
pub(crate) fn cache_directory(
    root: &Path,
    namespace: crate::cache::Namespace,
) -> Result<CacheDirectory, crate::fs::ReadProblem> {
    cache::CacheDirectory::open(root, namespace)
}

/// Build outputs for one project, profile and optional explicit target.
#[derive(Debug)]
pub struct Layout {
    output: PathBuf,
    temp: PathBuf,
    lock: PathBuf,
    setup: PathBuf,
    /// The work folders' folder and the lock files' folder, held open from
    /// `prepare` on. Everything the build does in them goes through these
    /// handles, so a folder swapped for a link later is never followed.
    tmp: Arc<Directory>,
    locks: Directory,
    /// The name of this build's publishing lock in `locks`.
    lock_name: String,
    kept: Option<Vec<PathBuf>>,
}

/// The lock file inside a work directory. A build holds it for as long as it
/// uses the directory, so a later build can tell a directory whose build was
/// killed from one that is still in use.
const WORK_LOCK: &str = ".lock";

/// The file in a work directory that holds the artifact a build replaced,
/// which a failed restore, or a build killed while it publishes, leaves for
/// the user (§17.3). A work directory that holds it is never removed as
/// abandoned.
const BACKUP: &str = ".previous";

/// The lock, in `target/mora/locks/`, that a build holds while it creates a
/// work directory and takes its lock, and while it removes abandoned ones.
/// A directory without a held lock is then never one still being set up.
pub(crate) const SETUP_LOCK: &str = "work.lock";

/// A directory reserved for one build, removed when that build ends.
#[derive(Debug)]
pub struct BuildDir {
    path: PathBuf,
    /// The folder that holds this one, and this one's name in it. The handle
    /// is the reserving [`Layout`]'s own, which `publish` checks.
    parent: Arc<Directory>,
    name: OsString,
    /// The folder's identity when it was made, so the drop removes this
    /// folder and not another renamed into its name; on Unix only an empty
    /// one swapped in at the final step could go instead
    /// ([`Directory::remove_tree`]).
    id: FolderId,
    cleanup: bool,
    lock: Option<HeldLock>,
}

/// A lock file this process holds. Dropping it unlocks the file before it
/// closes it: the lock belongs to the open file, which a process started
/// meanwhile (a linker, or a test's child) shares until it runs its program,
/// so closing alone could leave the lock held after the build let it go, and
/// another build's clean-up would see the folder as still in use.
#[derive(Debug)]
struct HeldLock(File);

impl HeldLock {
    /// Waits until this process holds the lock of `file`.
    fn wait(file: File) -> io::Result<Self> {
        file.lock()?;
        Ok(Self(file))
    }

    /// Takes the lock of `file` if no one holds it.
    fn try_take(file: File) -> Option<Self> {
        file.try_lock().ok().map(|()| Self(file))
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// A published build and any executable reserved for its own invocation.
#[derive(Debug)]
pub struct BuiltProject {
    output: PathBuf,
    executable: PathBuf,
    _work: BuildDir,
}

impl BuiltProject {
    pub fn output(&self) -> &Path {
        &self.output
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }
}

/// Which file a build's own executable is started from.
#[derive(Clone, Copy)]
pub(crate) enum Launch {
    /// The published executable.
    Published,
    /// A copy kept in the work directory.
    Copy,
}

/// The files that can be published from a completed build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Artifact {
    Executable(ObjectFormat),
    Object,
    Mir,
}

impl Artifact {
    /// The filename for this artifact for a validated project name.
    pub fn file_name(self, project: &str) -> String {
        let extension = match self {
            Self::Executable(ObjectFormat::Coff) => ".exe",
            Self::Executable(_) => "",
            Self::Object => ".o",
            Self::Mir => ".mir",
        };
        format!("{project}{extension}")
    }
}

impl Layout {
    /// Prepares the final output and temporary directories beneath `root`.
    /// Every directory component must be a real directory. `target`,
    /// `target/mora`, `target/mora/tmp` and `target/mora/locks` are made or
    /// opened each through the handle of the one above; the last two are then
    /// held, and the clean-up, the lock files and the work folders go through
    /// those handles, so a link swapped in for either folder later is not
    /// followed. The output folder, and `target` and `target/mora` above the
    /// build's folders, are reached by path afterwards, and a change to them
    /// while the build runs is outside what the toolchain defends against
    /// (§17.3, D-164).
    pub fn prepare(
        root: &Path,
        profile: ProfileName,
        target: Option<&str>,
    ) -> Result<Self, BuildError> {
        if let Some(target) = target {
            Target::validate_name(target).map_err(|reason| {
                write_error(root, io::Error::new(io::ErrorKind::InvalidInput, reason))
            })?;
        }

        require_directory(root).map_err(|source| write_error(root, source))?;
        let project = Directory::root(root).map_err(|error| write_error(root, error.into()))?;
        let target_dir = root.join("target");
        let held_target = held_folder(&project, "target", &target_dir, false)?;
        let profile = profile.as_str();
        let output = match target {
            Some(target) => make_directory(&target_dir, target)?,
            None => target_dir.clone(),
        };
        let output = make_directory(&output, profile)?;
        let internal = target_dir.join("mora");
        let mora = held_folder(&held_target, "mora", &internal, false)?;
        let temp = internal.join("tmp");
        let tmp = held_folder(&mora, "tmp", &temp, true)?;
        let locks = internal.join("locks");
        let held_locks = held_folder(&mora, "locks", &locks, false)?;
        let lock_name = match target {
            Some(target) => format!("{target}-{profile}.lock"),
            None => format!("{profile}.lock"),
        };
        let mut layout = Self {
            output,
            temp,
            lock: locks.join(&lock_name),
            setup: locks.join(SETUP_LOCK),
            tmp: Arc::new(tmp),
            locks: held_locks,
            lock_name,
            kept: None,
        };
        layout.kept = layout.remove_abandoned_work();
        Ok(layout)
    }

    /// The work directories that [`Layout::prepare`] found no build using and
    /// kept because they hold the artifact an earlier build replaced: one a
    /// failed restore left, or one a build killed while it published left.
    /// They stay until the user removes them (§17.3). `None` when the
    /// clean-up did not run, because it could not take the setup lock or read
    /// the work folders: an empty list means it ran and found none.
    pub fn kept_backups(&self) -> Option<&[PathBuf]> {
        self.kept.as_deref()
    }

    /// Reserves a work directory using an exclusive create.
    pub fn work_dir(&self) -> Result<BuildDir, BuildError> {
        self.work_dir_made_by(|tmp, name| tmp.create_dir(name))
    }

    /// [`Layout::work_dir`], making each candidate folder with `create`, the
    /// tests' seam. A candidate refused with `AlreadyExists`, a name taken
    /// already or a folder swapped in before it was opened, is left as it is
    /// and the next name is tried.
    fn work_dir_made_by(
        &self,
        mut create: impl FnMut(&Directory, &OsStr) -> io::Result<Directory>,
    ) -> Result<BuildDir, BuildError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        const ATTEMPTS: usize = 256;

        let _setup = self.hold_setup()?;
        for _ in 0..ATTEMPTS {
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = OsString::from(format!("{}-{index}", std::process::id()));
            let path = self.temp.join(&name);
            match create(&self.tmp, &name) {
                Ok(work) => return BuildDir::hold(Arc::clone(&self.tmp), name, path, work),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(source) => return Err(write_error(&path, source)),
            }
        }
        Err(write_error(
            &self.temp,
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "cannot reserve a unique build directory",
            ),
        ))
    }

    /// Publishes the executable and any requested sidecar as one writer.
    pub fn publish(
        &self,
        work: BuildDir,
        project: &str,
        format: ObjectFormat,
        emitted: Option<Artifact>,
    ) -> Result<BuiltProject, BuildError> {
        self.publish_as(work, project, format, emitted, Launch::Published)
    }

    /// Publishes like [`Layout::publish`] and keeps a copy of the executable in
    /// the work directory for the run to start, so a run starts its own build
    /// even if another build has since published to the same path. The copy
    /// stays until the returned build is dropped.
    pub fn publish_for_run(
        &self,
        work: BuildDir,
        project: &str,
        format: ObjectFormat,
        emitted: Option<Artifact>,
    ) -> Result<BuiltProject, BuildError> {
        self.publish_as(work, project, format, emitted, Launch::Copy)
    }

    /// Publishes as [`Layout::publish`] or [`Layout::publish_for_run`] do,
    /// as `launch` says.
    pub(crate) fn publish_as(
        &self,
        mut work: BuildDir,
        project: &str,
        format: ObjectFormat,
        emitted: Option<Artifact>,
        launch: Launch,
    ) -> Result<BuiltProject, BuildError> {
        check_project_name(project)?;
        // Layouts of one project for other profiles or targets share its
        // `target/mora/tmp`, so a path check would accept their work folders;
        // the held handle is this layout's own.
        if !Arc::ptr_eq(&work.parent, &self.tmp) {
            return Err(write_error(
                work.path(),
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "work directory was reserved by another layout",
                ),
            ));
        }
        if matches!(emitted, Some(Artifact::Executable(_))) {
            return Err(write_error(
                work.path(),
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected an object file or MIR",
                ),
            ));
        }

        let name = Artifact::Executable(format).file_name(project);
        let source = work.path().join(&name);
        let output = self.output.join(&name);
        let executable = match launch {
            Launch::Copy => {
                let run = make_directory(work.path(), ".run")?.join(&name);
                fs::copy(&source, &run).map_err(|error| write_error(&run, error))?;
                run
            }
            Launch::Published => output.clone(),
        };

        let _lock = self.lock()?;
        self.install(&mut work, project, emitted, &source, &output)?;
        Ok(BuiltProject {
            output,
            executable,
            _work: work,
        })
    }

    fn lock(&self) -> Result<HeldLock, BuildError> {
        Self::hold(&self.locks, OsStr::new(&self.lock_name), &self.lock)
    }

    /// Takes the lock a build holds while it makes a work folder or removes
    /// abandoned ones.
    fn hold_setup(&self) -> Result<HeldLock, BuildError> {
        Self::hold(&self.locks, OsStr::new(SETUP_LOCK), &self.setup)
    }

    /// Opens the lock file `name` of the held `locks` folder, never through a
    /// link, and waits until this build holds it. `path` is how errors name it.
    fn hold(locks: &Directory, name: &OsStr, path: &Path) -> Result<HeldLock, BuildError> {
        locks
            .open_lock(name, true)
            .and_then(HeldLock::wait)
            .map_err(|error| write_error(path, error))
    }

    /// Removes the work directories of builds that were killed before they
    /// could clean up, such as by an interrupt: every real directory whose
    /// lock no build holds, unless it holds a backup, and returns those it
    /// kept for a backup. It runs under the setup lock, so a directory
    /// without its lock file is one whose build stopped before taking it.
    /// Failures are ignored, as the next build tries again, but they are not
    /// reported as a clean-up that found nothing: it returns `None` when it
    /// could not take the setup lock or read the folders.
    fn remove_abandoned_work(&self) -> Option<Vec<PathBuf>> {
        let _setup = self.hold_setup().ok()?;
        let mut kept = Vec::new();
        for (name, found) in work_folders(&self.tmp)? {
            match found {
                Found::Abandoned(id) => {
                    let _ = self.tmp.remove_tree(&name, id);
                }
                Found::Backup => kept.push(self.temp.join(&name)),
                Found::Left => {}
            }
        }
        Some(kept)
    }

    /// Moves `source` to `output` and, when `emitted` names a sidecar, first
    /// the staged sidecar into the output folder, putting back the sidecar it
    /// replaced if a move fails. Once both moves have succeeded the replaced
    /// sidecar is removed from the work folder, so a build that is killed
    /// while its [`BuiltProject`] is alive leaves no backup behind. When that
    /// removal fails the publication still succeeded: the call returns `Ok`
    /// and the folder keeps the `.previous` file until the build's
    /// [`BuildDir`] drops and removes the folder; only a build killed before
    /// that leaves it for later builds to name as a kept backup. Every move
    /// goes by path and relies on the checks [`Layout::prepare`] made; a
    /// folder changed since then is outside what it defends against (§17.3).
    fn install(
        &self,
        work: &mut BuildDir,
        project: &str,
        emitted: Option<Artifact>,
        source: &Path,
        output: &Path,
    ) -> Result<(), BuildError> {
        let Some(artifact) = emitted else {
            return replace(source, output);
        };

        let name = artifact.file_name(project);
        let destination = self.output.join(&name);
        let staged = work.path().join(name);
        let previous = work.path().join(BACKUP);
        let saved = match fs::symlink_metadata(&destination) {
            Ok(metadata) if metadata.is_file() || metadata.is_symlink() => {
                replace(&destination, &previous)?;
                Some(previous)
            }
            Ok(_) => {
                return Err(write_error(
                    &destination,
                    io::Error::new(io::ErrorKind::InvalidInput, "expected an artifact file"),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(write_error(&destination, error)),
        };

        let (failed, installed) = match replace(&staged, &destination) {
            Ok(()) => match replace(source, output) {
                Ok(()) => {
                    if let Some(previous) = saved {
                        let _ = fs::remove_file(previous);
                    }
                    return Ok(());
                }
                Err(error) => (error, true),
            },
            Err(error) => (error, false),
        };
        Err(restore_sidecar(work, destination, saved, installed, failed))
    }
}

fn restore_sidecar(
    work: &mut BuildDir,
    artifact: PathBuf,
    backup: Option<PathBuf>,
    installed: bool,
    failed: BuildError,
) -> BuildError {
    let restored = match (&backup, installed) {
        (Some(previous), _) => fs::rename(previous, &artifact),
        (None, true) => fs::remove_file(&artifact),
        (None, false) => return failed,
    };
    match restored {
        Ok(()) => failed,
        Err(source) => {
            work.cleanup = backup.is_none();
            BuildError::Restore {
                failed: Box::new(failed),
                artifact,
                source,
                backup,
            }
        }
    }
}

impl BuildDir {
    /// Takes the lock of the directory `work` that was just created, held
    /// through the handle its making gave (on Unix, checked to be the empty
    /// new folder), so its identity is the folder's this build made. When the
    /// lock cannot be taken the folder is removed again, only while its name
    /// still refers to it, with the Unix limit [`Directory::remove_tree`]
    /// states.
    fn hold(
        parent: Arc<Directory>,
        name: OsString,
        path: PathBuf,
        work: Directory,
    ) -> Result<Self, BuildError> {
        let lock_path = path.join(WORK_LOCK);
        let id = work
            .id()
            .map_err(|source| write_error(&lock_path, source))?;
        let held = work
            .open_lock(OsStr::new(WORK_LOCK), true)
            .and_then(HeldLock::wait);
        drop(work);
        match held {
            Ok(lock) => Ok(Self {
                path,
                parent,
                name,
                id,
                cleanup: true,
                lock: Some(lock),
            }),
            Err(source) => {
                let _ = parent.remove_tree(&name, id);
                Err(write_error(&lock_path, source))
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for BuildDir {
    fn drop(&mut self) {
        if self.cleanup {
            // Close the lock first: Windows cannot delete a file that is open.
            drop(self.lock.take());
            let _ = self.parent.remove_tree(&self.name, self.id);
        }
        // Otherwise the directory keeps a backup the error names, and the
        // backup itself keeps it from the next build's clean-up (`found`).
    }
}

/// Makes the folder `name` inside the held folder `parent`, or opens it when
/// it is there already, through that handle and never through a link, so a
/// folder above swapped for a link after it was opened does not move where
/// this one is made. `pass_through` opens an existing folder as
/// [`Directory::open_dir_to_pass_through`] does. `path` names the folder in
/// errors; a link or a file in its place is refused.
fn held_folder(
    parent: &Directory,
    name: &str,
    path: &Path,
    pass_through: bool,
) -> Result<Directory, BuildError> {
    let name = OsStr::new(name);
    match parent.create_dir(name) {
        Ok(folder) => Ok(folder),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => if pass_through {
            parent.open_dir_to_pass_through(name)
        } else {
            parent.open_dir(name)
        }
        .map_err(|problem| write_error(path, problem.into())),
        Err(source) => Err(write_error(path, source)),
    }
}

/// The real directories in `tmp`, by name, each with what the clean-up does
/// with it. Links and files are skipped, and nothing is changed here. `None`
/// when `tmp` cannot be read, which is not the same as holding no folder.
fn work_folders(tmp: &Directory) -> Option<Vec<(OsString, Found)>> {
    work_folders_in(tmp, tmp.entries().ok()?)
}

/// [`work_folders`] over the listed `names` of `tmp`. A listing that fails
/// part way gives `None`, as one that cannot start does: the folders after
/// the error are not known, so a partial list would under-report. An entry
/// whose kind cannot be read is skipped, left and not named, as §17.3 says of
/// a folder the toolchain cannot check.
fn work_folders_in(
    tmp: &Directory,
    names: impl IntoIterator<Item = io::Result<OsString>>,
) -> Option<Vec<(OsString, Found)>> {
    let mut folders = Vec::new();
    for name in names {
        let name = name.ok()?;
        if tmp.kind(&name).is_ok_and(|kind| kind == Kind::Directory) {
            let found = found(tmp, &name);
            folders.push((name, found));
        }
    }
    Some(folders)
}

/// The work folders under `root` that hold a backup no build uses, the ones
/// [`Layout::prepare`] keeps and names, found without preparing anything: it
/// creates and removes nothing, takes no setup lock, and stops at a link or a
/// missing folder on the way to `target/mora/tmp`. A build whose clean-up
/// did not run, because the build stopped before it or the clean-up could not
/// take the setup lock or read the folders, reports these instead (§17.3).
pub(crate) fn kept_under(root: &Path) -> Vec<PathBuf> {
    let temp = root.join("target/mora/tmp");
    let held = Directory::root(root)
        .and_then(|root| root.open_dir("target".as_ref()))
        .and_then(|target| target.open_dir("mora".as_ref()))
        .and_then(|mora| mora.open_dir("tmp".as_ref()));
    let Ok(tmp) = held else {
        return Vec::new();
    };
    // This scan only reports and has no fallback of its own, so a folder it
    // cannot read names none.
    work_folders(&tmp)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(name, found)| (found == Found::Backup).then(|| temp.join(name)))
        .collect()
}

/// What the clean-up does with a work directory it finds.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// No build holds it and it holds no backup: it is removed, as long as
    /// its name still refers to the folder judged, whose identity this holds
    /// (on Unix, save an empty folder swapped in at the final step).
    Abandoned(FolderId),
    /// No build holds it and it holds a backup: it is kept and named.
    Backup,
    /// A build holds it, or its lock cannot be opened for a reason other than
    /// its absence, or its backup cannot be looked up: it is left alone and
    /// not named, since what it holds is not known (§17.3).
    Left,
}

/// What to do with the work directory `name` of `tmp`. It belongs to no build
/// when no build holds its lock or it never got a lock file. The clean-up
/// calls it under the setup lock, so a directory still being set up is never
/// seen there without its lock. [`kept_under`] does not take that lock: a
/// directory still being set up holds no backup yet, so it reads as
/// `Abandoned`, which that scan neither removes nor names.
fn found(tmp: &Directory, name: &OsStr) -> Found {
    let Ok(work) = tmp.open_dir(name) else {
        return Found::Left;
    };
    let free = match work.open_lock(OsStr::new(WORK_LOCK), false) {
        Ok(lock) => HeldLock::try_take(lock).is_some(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    };
    if free {
        backup_state(&work)
    } else {
        Found::Left
    }
}

/// What the clean-up does with the free work folder `work`: it holds a backup,
/// holds none, or cannot be looked into.
fn backup_state(work: &Directory) -> Found {
    match work.kind(OsStr::new(BACKUP)) {
        Ok(_) => Found::Backup,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            work.id().map_or(Found::Left, Found::Abandoned)
        }
        Err(_) => Found::Left,
    }
}

fn replace(source: &Path, destination: &Path) -> Result<(), BuildError> {
    fs::rename(source, destination).map_err(|error| write_error(destination, error))
}

fn make_directory(base: &Path, name: &str) -> Result<PathBuf, BuildError> {
    let path = base.join(name);
    match fs::create_dir(&path) {
        Ok(()) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            require_directory(&path).map_err(|source| write_error(&path, source))?;
            Ok(path)
        }
        Err(source) => Err(write_error(&path, source)),
    }
}

fn require_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if crate::fs::real_directory(&metadata) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a real directory",
        ))
    }
}

fn write_error(path: &Path, source: io::Error) -> BuildError {
    BuildError::Write {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests;
