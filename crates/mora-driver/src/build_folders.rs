//! The folders builds use under `target/` (§17.3): one build's output,
//! work and lock folders ([`BuildFolders`]), and the standard library
//! cache's folder (§14.15).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mora_target::{ObjectFormat, Target};

use crate::compile::{Unrestored, check_project_name};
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

/// The folders one build uses: its output folder for one project, profile
/// and optional explicit target, its work folders and its lock files.
#[derive(Debug)]
pub struct BuildFolders {
    /// The folder the build publishes to.
    output: PathBuf,
    /// The output folder, held open from `prepare` on: a sidecar folder this
    /// build installed is removed through it, by the identity it had when it
    /// was moved in.
    out: Directory,
    /// `target/mora/tmp`, where the work folders are made.
    temp: PathBuf,
    /// This build's publishing lock file, in `target/mora/locks`.
    lock: PathBuf,
    /// The lock file taken while a work folder is made or removed.
    setup: PathBuf,
    /// The work folders' folder, held open from `prepare` on. Everything the
    /// build does in it goes through this handle, as with `locks`, so a
    /// folder swapped for a link later is never followed.
    tmp: Arc<Directory>,
    /// The lock files' folder, held open from `prepare` on and used as
    /// `tmp` is.
    locks: Directory,
    /// The name of this build's publishing lock in `locks`.
    lock_name: String,
    /// The backups an earlier killed build left, when `prepare` found any.
    kept: Option<Vec<PathBuf>>,
}

/// The lock file inside a work folder. A build holds it for as long as it
/// uses the folder, so a later build can tell a folder whose build was
/// killed from one that is still in use.
const WORK_LOCK: &str = ".lock";

/// The folder in a work folder that holds each artifact a build replaced,
/// one entry for each, which a failed restore, or a build killed while it
/// publishes, leaves for the user (§17.3). It is made when the first entry
/// moves into it. A work folder that holds it is never removed as
/// abandoned.
const BACKUP: &str = ".previous";

/// How many folders a debug folder may nest for the copy a run gets. The copy
/// is `.run/<name>.dSYM` in the work folder, two levels below it, and the
/// drop removes the work folder only down to
/// [`MAX_TREE_DEPTH`](crate::fs::MAX_TREE_DEPTH) levels, so
/// the copy may nest what is left of them: a deeper copy could not be
/// removed. `dsymutil` makes a bundle a few levels deep.
const MAX_COPY_DEPTH: usize = crate::fs::MAX_TREE_DEPTH - 2;

/// The lock, in `target/mora/locks/`, that a build holds while it creates a
/// work folder and takes its lock, and while it removes abandoned ones.
/// A work folder without a held lock is then never one still being set up.
pub(crate) const SETUP_LOCK: &str = "work.lock";

/// A work folder reserved for one build, removed when that build ends.
#[derive(Debug)]
pub struct WorkFolder {
    /// The folder's path.
    path: PathBuf,
    /// The folder that holds this one. The handle is the reserving
    /// [`BuildFolders`]'s own, which `publish` checks.
    parent: Arc<Directory>,
    /// This folder's name in `parent`.
    name: OsString,
    /// The folder's identity when it was made, so the drop removes this
    /// folder and not another renamed into its name; on Unix only an empty
    /// one swapped in at the final step could go instead
    /// ([`Directory::remove_tree`]).
    id: FolderId,
    /// Whether the drop removes the folder.
    cleanup: bool,
    /// The folder's lock, held until the drop.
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
    _work: WorkFolder,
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
    /// A copy kept in the work folder.
    Copy,
}

/// The files that can be published from a completed build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Artifact {
    /// The linked program, named for the object format of its target.
    Executable(ObjectFormat),
    /// The object file the executable was linked from, `<name>.o`.
    Object,
    /// The MIR text, `<name>.mir`.
    Mir,
    /// The Cranelift IR, `<name>.clif`.
    Clif,
    /// The `<name>.dSYM` folder `dsymutil` makes on macOS (§14.14).
    Debug,
}

impl Artifact {
    /// The filename for this artifact for a validated project name.
    pub fn file_name(self, project: &str) -> String {
        let extension = match self {
            Self::Executable(ObjectFormat::Coff) => ".exe",
            Self::Executable(_) => "",
            Self::Object => ".o",
            Self::Mir => ".mir",
            Self::Clif => ".clif",
            Self::Debug => ".dSYM",
        };
        format!("{project}{extension}")
    }

    /// Whether the artifact is a folder, which a publish moves whole.
    fn is_folder(self) -> bool {
        matches!(self, Self::Debug)
    }
}

/// The sidecars one publish installs beside the executable, in the order
/// they are installed (§17.3): the file `--emit` asks for, and on macOS with
/// debug information the `.dSYM` folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sidecars(Vec<Artifact>);

impl Sidecars {
    /// The sidecars `artifacts`, in order. [`BuildFolders::publish`] refuses the
    /// executable and one named twice.
    pub fn new(artifacts: impl IntoIterator<Item = Artifact>) -> Self {
        Self(artifacts.into_iter().collect())
    }

    fn contains(&self, artifact: Artifact) -> bool {
        self.0.contains(&artifact)
    }

    /// The reason these cannot be installed as sidecars, if any.
    fn problem(&self) -> Option<&'static str> {
        if self
            .0
            .iter()
            .any(|artifact| matches!(artifact, Artifact::Executable(_)))
        {
            return Some("expected a sidecar, not the executable");
        }
        let twice = self
            .0
            .iter()
            .enumerate()
            .any(|(at, artifact)| self.0[..at].contains(artifact));
        twice.then_some("expected each sidecar once, not the same sidecar twice")
    }
}

/// What a publish does to the disk, so a test can make one step fail.
trait Disk {
    /// Moves `from` to `to`, replacing a file there.
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()>;

    /// Removes what `removal` names.
    fn remove(&mut self, removal: Removal<'_>) -> io::Result<()>;
}

/// What a publish removes.
#[derive(Clone, Copy)]
enum Removal<'a> {
    /// The file or link at the path; a link is removed and not followed.
    File(&'a Path),
    /// The folder `name` of `parent`, at `path`, with all it holds, only
    /// while it is still the folder `id` ([`Directory::remove_tree`]).
    Folder {
        /// Where the folder is, which a test records.
        #[cfg_attr(not(test), expect(dead_code, reason = "only the tests read it"))]
        path: &'a Path,
        /// The handle of the folder that holds it.
        parent: &'a Directory,
        /// Its name in `parent`.
        name: &'a OsStr,
        /// The identity it must still have.
        id: FolderId,
    },
}

#[cfg(test)]
impl Removal<'_> {
    /// The path removed.
    fn path(&self) -> &Path {
        match self {
            Removal::File(path) | Removal::Folder { path, .. } => path,
        }
    }
}

/// The disk.
struct Real;

impl Disk for Real {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove(&mut self, removal: Removal<'_>) -> io::Result<()> {
        match removal {
            Removal::File(path) => fs::remove_file(path),
            Removal::Folder {
                parent, name, id, ..
            } => parent.remove_tree(name, id),
        }
    }
}

/// One sidecar's place in a publish, judged before anything moves.
struct Step {
    /// Where it goes in the output folder.
    destination: PathBuf,
    /// Where this build staged it; `None` for a stale sidecar this build
    /// only moves aside.
    staged: Option<PathBuf>,
    /// Whether it is a folder.
    folder: bool,
    /// Whether something holds its name in the output folder: a file or a
    /// link, or for a folder a real folder or a link.
    held: bool,
    /// Whether what holds the name is a real folder, which a backup removes
    /// by its identity; a link or a file goes as a file.
    held_folder: bool,
}

/// What a publish did for one [`Step`], which an undo reverses.
struct Placed {
    /// The path the build put its file or folder at.
    destination: PathBuf,
    /// Where what held the name went, in `.previous`.
    backup: Option<PathBuf>,
    /// The identity the folder that held the name had just before it was
    /// moved aside, when it was a real folder: the backup is removed only
    /// while it is still that folder.
    backup_id: Option<FolderId>,
    /// Whether this build's own sidecar is in `destination`.
    installed: bool,
    /// The identity of the folder this build staged, read before it was moved
    /// into place: an undo removes `destination` only while it is still that
    /// folder.
    installed_id: Option<FolderId>,
}

impl Placed {
    /// Removes what this build installed, through `out`, the output folder's
    /// handle, and puts back what it moved aside. A removal that fails leaves
    /// the backup where it is.
    fn undo(&self, disk: &mut dyn Disk, out: &Directory) -> io::Result<()> {
        if self.installed {
            let name = self.destination.file_name().unwrap_or_default();
            match self.installed_id {
                Some(id) => disk.remove(Removal::Folder {
                    path: &self.destination,
                    parent: out,
                    name,
                    id,
                })?,
                None => disk.remove(Removal::File(&self.destination))?,
            }
        }
        match &self.backup {
            Some(backup) => disk.rename(backup, &self.destination),
            None => Ok(()),
        }
    }
}

impl BuildFolders {
    /// Prepares its output folder and the folders under `target/mora/` beneath `root`.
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
        let output_path = make_directory(&output, profile)?;
        let held_output = match target {
            Some(target) => {
                let held = held_folder(&held_target, target, &target_dir.join(target), false)?;
                held_folder(&held, profile, &output_path, false)?
            }
            None => held_folder(&held_target, profile, &output_path, false)?,
        };
        let output = output_path;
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
        let mut folders = Self {
            output,
            out: held_output,
            temp,
            lock: locks.join(&lock_name),
            setup: locks.join(SETUP_LOCK),
            tmp: Arc::new(tmp),
            locks: held_locks,
            lock_name,
            kept: None,
        };
        folders.kept = folders.remove_abandoned_work();
        Ok(folders)
    }

    /// The work folders that [`BuildFolders::prepare`] found no build using and
    /// kept because they hold the artifact an earlier build replaced: one a
    /// failed restore left, or one a build killed while it published left.
    /// They stay until the user removes them (§17.3). `None` when the
    /// clean-up did not run, because it could not take the setup lock or read
    /// the work folders: an empty list means it ran and found none.
    pub fn kept_backups(&self) -> Option<&[PathBuf]> {
        self.kept.as_deref()
    }

    /// Reserves a work folder using an exclusive create.
    pub fn work_folder(&self) -> Result<WorkFolder, BuildError> {
        self.work_folder_made_by(|tmp, name| tmp.create_dir(name))
    }

    /// [`BuildFolders::work_folder`], making each candidate folder with `create`, the
    /// tests' seam. A candidate refused with `AlreadyExists`, a name taken
    /// already or a folder swapped in before it was opened, is left as it is
    /// and the next name is tried.
    fn work_folder_made_by(
        &self,
        mut create: impl FnMut(&Directory, &OsStr) -> io::Result<Directory>,
    ) -> Result<WorkFolder, BuildError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        const ATTEMPTS: usize = 256;

        let _setup = self.hold_setup()?;
        for _ in 0..ATTEMPTS {
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = OsString::from(format!("{}-{index}", std::process::id()));
            let path = self.temp.join(&name);
            match create(&self.tmp, &name) {
                Ok(work) => return WorkFolder::hold(Arc::clone(&self.tmp), name, path, work),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(source) => return Err(write_error(&path, source)),
            }
        }
        Err(write_error(
            &self.temp,
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "cannot reserve a unique work folder",
            ),
        ))
    }

    /// Publishes the executable and its sidecars as one writer.
    pub fn publish(
        &self,
        work: WorkFolder,
        project: &str,
        format: ObjectFormat,
        sidecars: Sidecars,
    ) -> Result<BuiltProject, BuildError> {
        self.publish_as(work, project, format, sidecars, Launch::Published)
    }

    /// Publishes like [`BuildFolders::publish`] and keeps a copy of the executable in
    /// the work folder for the run to start, so a run starts its own build
    /// even if another build has since published to the same path. The copy
    /// stays until the returned build is dropped.
    pub fn publish_for_run(
        &self,
        work: WorkFolder,
        project: &str,
        format: ObjectFormat,
        sidecars: Sidecars,
    ) -> Result<BuiltProject, BuildError> {
        self.publish_as(work, project, format, sidecars, Launch::Copy)
    }

    /// Publishes as [`BuildFolders::publish`] or [`BuildFolders::publish_for_run`] do,
    /// as `launch` says.
    pub(crate) fn publish_as(
        &self,
        mut work: WorkFolder,
        project: &str,
        format: ObjectFormat,
        sidecars: Sidecars,
        launch: Launch,
    ) -> Result<BuiltProject, BuildError> {
        check_project_name(project)?;
        // Every build of one project shares its `target/mora/tmp`, the same
        // profile and target included, so a path check would accept another
        // build's work folder; the held handle belongs to this build alone.
        if !Arc::ptr_eq(&work.parent, &self.tmp) {
            return Err(write_error(
                work.path(),
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "work folder was reserved by another build",
                ),
            ));
        }
        if let Some(problem) = sidecars.problem() {
            return Err(write_error(
                work.path(),
                io::Error::new(io::ErrorKind::InvalidInput, problem),
            ));
        }

        let name = Artifact::Executable(format).file_name(project);
        let source = work.path().join(&name);
        let output = self.output.join(&name);
        let executable = match launch {
            Launch::Copy => {
                let folder = make_directory(work.path(), ".run")?;
                let run = folder.join(&name);
                fs::copy(&source, &run).map_err(|error| write_error(&run, error))?;
                // The debugger and the backtrace printer look for the debug
                // folder beside the executable they are given.
                if sidecars.contains(Artifact::Debug) {
                    let debug = Artifact::Debug.file_name(project);
                    copy_folder(&work.path().join(&debug), &folder.join(&debug), 0)?;
                }
                run
            }
            Launch::Published => output.clone(),
        };

        let _lock = self.lock()?;
        self.install(&mut work, project, &sidecars, &source, &output)?;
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

    /// Removes the work folders of builds that were killed before they
    /// could clean up, such as by an interrupt: every real folder whose
    /// lock no build holds, unless it holds a backup, and returns those it
    /// kept for a backup. It runs under the setup lock, so a folder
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

    /// Moves the staged sidecars into the output folder, in order, and then
    /// `source` to `output`, so the executable appears only once its sidecars
    /// are in place. What holds a sidecar's name there, and a `.dSYM` that
    /// no sidecar of this build replaces, goes first into `.previous` in the
    /// work folder, a folder made when the first entry moves into it.
    /// Before any move, each name is checked to hold nothing, or the kind of
    /// thing the sidecar is (a file or link, or for a folder a real folder
    /// or a link); anything else refuses the publish. A link is moved and
    /// never followed.
    ///
    /// When a move fails, the moves made are undone in reverse order: a
    /// sidecar this build installed is removed and what it replaced is put
    /// back. An undo that fails does not stop the others; the first to fail,
    /// in that order, is the [`BuildError::Restore`], and the others are
    /// named in it. The work folder is kept while `.previous` holds an entry.
    /// Once every move has succeeded the entries are removed, so a build
    /// that is killed while its [`BuiltProject`] is alive leaves no backup
    /// behind. When that removal fails the publication still succeeded: the
    /// folder keeps `.previous` until the build's [`WorkFolder`] drops and
    /// removes it; only a build killed before that leaves it for later
    /// builds to name as a kept backup. Every move goes by path and relies on
    /// the checks [`BuildFolders::prepare`] made; a folder changed since then is
    /// outside what it defends against (§17.3).
    fn install(
        &self,
        work: &mut WorkFolder,
        project: &str,
        sidecars: &Sidecars,
        source: &Path,
        output: &Path,
    ) -> Result<(), BuildError> {
        self.install_through(&mut Real, work, project, sidecars, source, output)
    }

    /// [`BuildFolders::install`] on `disk`, the tests' seam.
    fn install_through(
        &self,
        disk: &mut dyn Disk,
        work: &mut WorkFolder,
        project: &str,
        sidecars: &Sidecars,
        source: &Path,
        output: &Path,
    ) -> Result<(), BuildError> {
        let mut steps = Vec::new();
        for artifact in &sidecars.0 {
            steps.push(self.step(work, project, *artifact, true)?);
        }
        if !sidecars.contains(Artifact::Debug) {
            let stale = self.step(work, project, Artifact::Debug, false)?;
            if stale.held {
                steps.push(stale);
            }
        }
        let mut placed = Vec::new();
        match self.move_in(disk, work, &steps, (source, output), &mut placed) {
            Ok(()) => {
                // A failure here leaves the backup, which the drop of the work
                // folder removes.
                let previous = work
                    .open()
                    .and_then(|dir| dir.open_dir(OsStr::new(BACKUP)).map_err(Into::into));
                for step in &placed {
                    let Some(backup) = &step.backup else { continue };
                    let name = backup.file_name().unwrap_or_default();
                    let _ = match (&previous, step.backup_id) {
                        (Ok(previous), Some(id)) => disk.remove(Removal::Folder {
                            path: backup,
                            parent: previous,
                            name,
                            id,
                        }),
                        (_, Some(_)) => continue,
                        (_, None) => disk.remove(Removal::File(backup)),
                    };
                }
                // Without FILE_SHARE_DELETE, this handle blocks removal on Windows.
                drop(previous);
                // Empty now, unless a removal failed, which the drop of the
                // work folder makes good.
                let _ = fs::remove_dir(work.path().join(BACKUP));
                Ok(())
            }
            Err(failed) => Err(roll_back(disk, &self.out, work, placed, failed)),
        }
    }

    /// Where `artifact` goes, and whether the name is held there; an error
    /// when what holds it is not the kind of thing it is. `staged` says
    /// whether this build has one to install.
    fn step(
        &self,
        work: &WorkFolder,
        project: &str,
        artifact: Artifact,
        staged: bool,
    ) -> Result<Step, BuildError> {
        let name = artifact.file_name(project);
        let destination = self.output.join(&name);
        let folder = artifact.is_folder();
        let mut held_folder = false;
        let held = match fs::symlink_metadata(&destination) {
            Ok(metadata) => {
                held_folder = folder && crate::fs::real_directory(&metadata);
                let fits = metadata.is_symlink()
                    || if folder {
                        crate::fs::real_directory(&metadata)
                    } else {
                        metadata.is_file()
                    };
                if !fits {
                    let expected = if folder {
                        "expected an artifact folder"
                    } else {
                        "expected an artifact file"
                    };
                    return Err(write_error(
                        &destination,
                        io::Error::new(io::ErrorKind::InvalidInput, expected),
                    ));
                }
                true
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(write_error(&destination, error)),
        };
        Ok(Step {
            staged: staged.then(|| work.path().join(name)),
            destination,
            folder,
            held,
            held_folder,
        })
    }

    /// Makes each of `steps`, then moves `source` to `output`, and records in
    /// `placed` what was done, for an undo.
    fn move_in(
        &self,
        disk: &mut dyn Disk,
        work: &WorkFolder,
        steps: &[Step],
        (source, output): (&Path, &Path),
        placed: &mut Vec<Placed>,
    ) -> Result<(), BuildError> {
        let previous = work.path().join(BACKUP);
        let staged_folders = steps
            .iter()
            .any(|step| step.folder && step.staged.is_some());
        let work_folder = if staged_folders {
            Some(
                work.open()
                    .map_err(|error| write_error(work.path(), error))?,
            )
        } else {
            None
        };
        for step in steps {
            let name = step.destination.file_name().unwrap_or_default();
            // The identities of the folders about to move, read before they do.
            let backup_id = if step.held_folder {
                let held = self
                    .out
                    .open_dir(name)
                    .and_then(|dir| dir.id().map_err(Into::into));
                Some(held.map_err(|error| write_error(&step.destination, error.into()))?)
            } else {
                None
            };
            let installed_id = match (&work_folder, &step.staged) {
                (Some(dir), Some(staged)) if step.folder => {
                    let id = dir
                        .open_dir(name)
                        .and_then(|folder| folder.id().map_err(Into::into));
                    Some(id.map_err(|error| write_error(staged, error.into()))?)
                }
                _ => None,
            };
            let backup = if step.held {
                // An earlier sidecar of this publish made it, or this one does.
                fs::create_dir_all(&previous).map_err(|error| write_error(&previous, error))?;
                let aside = previous.join(step.destination.file_name().unwrap_or_default());
                disk.rename(&step.destination, &aside)
                    .map_err(|error| write_error(&aside, error))?;
                Some(aside)
            } else {
                None
            };
            placed.push(Placed {
                destination: step.destination.clone(),
                backup,
                backup_id,
                installed: false,
                installed_id,
            });
            if let Some(staged) = &step.staged {
                disk.rename(staged, &step.destination)
                    .map_err(|error| write_error(&step.destination, error))?;
                if let Some(last) = placed.last_mut() {
                    last.installed = true;
                }
            }
        }
        disk.rename(source, output)
            .map_err(|error| write_error(output, error))
    }
}

/// Undoes `placed` in reverse order after `failed`, going on past an undo that
/// fails, and returns `failed`, or the [`BuildError::Restore`] that names the
/// first undo that failed and the others. `.previous` goes when it is empty,
/// and the work folder is kept while it holds an entry.
fn roll_back(
    disk: &mut dyn Disk,
    out: &Directory,
    work: &mut WorkFolder,
    placed: Vec<Placed>,
    failed: BuildError,
) -> BuildError {
    let mut unrestored = Vec::new();
    for step in placed.iter().rev() {
        if let Err(source) = step.undo(disk, out) {
            unrestored.push(Unrestored {
                artifact: step.destination.clone(),
                source,
                backup: step.backup.clone(),
            });
        }
    }
    let _ = fs::remove_dir(work.path().join(BACKUP));
    if unrestored.is_empty() {
        return failed;
    }
    work.cleanup = unrestored.iter().all(|entry| entry.backup.is_none());
    let first = unrestored.remove(0);
    BuildError::Restore {
        failed: Box::new(failed),
        artifact: first.artifact,
        source: first.source,
        backup: first.backup,
        also: unrestored,
    }
}

/// Copies the debug folder `from` to `to`, which a run starts beside its
/// copy of the executable, refusing a link, a special file and a folder that
/// nests deeper than [`MAX_COPY_DEPTH`].
fn copy_folder(from: &Path, to: &Path, depth: usize) -> Result<(), BuildError> {
    if depth > MAX_COPY_DEPTH {
        return Err(write_error(
            from,
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the debug folder nests too deep",
            ),
        ));
    }
    let metadata = fs::symlink_metadata(from).map_err(|error| write_error(from, error))?;
    if !crate::fs::real_directory(&metadata) {
        return Err(write_error(
            from,
            io::Error::new(io::ErrorKind::InvalidInput, "expected a real debug folder"),
        ));
    }
    fs::create_dir(to).map_err(|error| write_error(to, error))?;
    for entry in fs::read_dir(from).map_err(|error| write_error(from, error))? {
        let entry = entry.map_err(|error| write_error(from, error))?;
        let path = entry.path();
        let target = to.join(entry.file_name());
        let metadata = fs::symlink_metadata(&path).map_err(|error| write_error(&path, error))?;
        if metadata.is_symlink() {
            return Err(write_error(
                &path,
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a link in the debug folder is not copied",
                ),
            ));
        } else if crate::fs::real_directory(&metadata) {
            copy_folder(&path, &target, depth + 1)?;
        } else if metadata.is_file() {
            fs::copy(&path, &target).map_err(|error| write_error(&target, error))?;
        } else {
            return Err(write_error(
                &path,
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a special file in the debug folder is not copied",
                ),
            ));
        }
    }
    Ok(())
}

impl WorkFolder {
    /// Opens this folder through its parent's handle, only while the name
    /// still refers to the folder this build made: the handle the publish
    /// reads the staged folders' identities and removes backups through.
    fn open(&self) -> io::Result<Directory> {
        let folder = self.parent.open_dir(&self.name)?;
        if folder.id()? != self.id {
            return Err(io::Error::other(
                "the name no longer refers to the work folder",
            ));
        }
        Ok(folder)
    }

    /// Takes the lock of the folder `work` that was just created, held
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

impl Drop for WorkFolder {
    fn drop(&mut self) {
        if self.cleanup {
            // Close the lock first: Windows cannot delete a file that is open.
            drop(self.lock.take());
            let _ = self.parent.remove_tree(&self.name, self.id);
        }
        // Otherwise the work folder keeps a backup the error names, and the
        // backup itself keeps it from the next build's clean-up (`found`).
    }
}

/// Makes the folder `name` inside the held folder `parent` as the build's
/// other folders are made, or opens it, as
/// [`Directory::make_or_open_dir`] does. `path` names the folder in errors.
fn held_folder(
    parent: &Directory,
    name: &str,
    path: &Path,
    pass_through: bool,
) -> Result<Directory, BuildError> {
    parent
        .make_or_open_dir(OsStr::new(name), Directory::create_dir, pass_through)
        .map_err(|problem| write_error(path, problem.into()))
}

/// The real folders in `tmp`, by name, each with what the clean-up does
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
/// [`BuildFolders::prepare`] keeps and names, found without preparing anything: it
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

/// What the clean-up does with a work folder it finds.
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

/// What to do with the work folder `name` of `tmp`. It belongs to no build
/// when no build holds its lock or it never got a lock file. The clean-up
/// calls it under the setup lock, so a folder still being set up is never
/// seen there without its lock. [`kept_under`] does not take that lock: a
/// folder still being set up holds no backup yet, so it reads as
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
