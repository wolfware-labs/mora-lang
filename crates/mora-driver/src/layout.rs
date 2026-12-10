//! Project build output and per-build temporary directories (§17.3).

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mora_target::{ObjectFormat, Target};

use crate::compile::check_project_name;
use crate::{BuildError, ProfileName};

/// Build outputs for one project, profile and optional explicit target.
#[derive(Debug)]
pub struct Layout {
    output: PathBuf,
    temp: PathBuf,
    lock: PathBuf,
    setup: PathBuf,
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
    cleanup: bool,
    lock: Option<File>,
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
    /// Every directory component must be a real directory. They are checked
    /// here only: later writes go by path, so a folder swapped for a link or
    /// junction while the build runs is not caught, which is outside what the
    /// toolchain defends against (§17.3, D-164).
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
        let target_dir = make_directory(root, "target")?;
        let profile = profile.as_str();
        let output = match target {
            Some(target) => make_directory(&target_dir, target)?,
            None => target_dir.clone(),
        };
        let output = make_directory(&output, profile)?;
        let internal = make_directory(&target_dir, "mora")?;
        let temp = make_directory(&internal, "tmp")?;
        let locks = make_directory(&internal, "locks")?;
        let mut layout = Self {
            output,
            temp,
            lock: locks.join(match target {
                Some(target) => format!("{target}-{profile}.lock"),
                None => format!("{profile}.lock"),
            }),
            setup: locks.join(SETUP_LOCK),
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
        static NEXT: AtomicU64 = AtomicU64::new(0);
        const ATTEMPTS: usize = 256;

        let _setup = Self::hold(&self.setup)?;
        for _ in 0..ATTEMPTS {
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = self.temp.join(format!("{}-{index}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return BuildDir::hold(path),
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
        if work.path().parent() != Some(&self.temp) {
            return Err(write_error(
                work.path(),
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "work directory belongs to a different project",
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

    fn lock(&self) -> Result<File, BuildError> {
        Self::hold(&self.lock)
    }

    /// Opens the lock file at `path` and waits until this build holds it.
    fn hold(path: &Path) -> Result<File, BuildError> {
        let file = crate::fs::open_lock(path).map_err(|error| write_error(path, error))?;
        file.lock().map_err(|error| write_error(path, error))?;
        Ok(file)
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
        let _setup = Self::hold(&self.setup).ok()?;
        let mut kept = Vec::new();
        for (path, found) in work_folders(&self.temp)? {
            match found {
                Found::Abandoned => {
                    let _ = fs::remove_dir_all(&path);
                }
                Found::Backup => kept.push(path),
                Found::Left => {}
            }
        }
        Some(kept)
    }

    /// Moves `source` to `output` and, when `emitted` names a sidecar, first
    /// the staged sidecar into the output folder, putting back the sidecar it
    /// replaced if a move fails. Every move goes by path and relies on the
    /// checks [`Layout::prepare`] made; a folder changed since then is outside
    /// what it defends against (§17.3).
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
                Ok(()) => return Ok(()),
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
    /// Takes the lock of a directory that was just created.
    fn hold(path: PathBuf) -> Result<Self, BuildError> {
        let lock_path = path.join(WORK_LOCK);
        let held = crate::fs::open_lock(&lock_path).and_then(|lock| {
            lock.lock()?;
            Ok(lock)
        });
        match held {
            Ok(lock) => Ok(Self {
                path,
                cleanup: true,
                lock: Some(lock),
            }),
            Err(source) => {
                let _ = fs::remove_dir_all(&path);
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
            let _ = fs::remove_dir_all(&self.path);
        }
        // Otherwise the directory keeps a backup the error names, and the
        // backup itself keeps it from the next build's clean-up (`found`).
    }
}

/// Whether `path` is a real directory, never one reached through a link.
fn is_real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| crate::fs::real_directory(&metadata))
}

/// The real directories in `temp`, each with what the clean-up does with it.
/// Links and files are skipped, and nothing is changed here. `None` when
/// `temp` cannot be read, which is not the same as holding no folder.
fn work_folders(temp: &Path) -> Option<Vec<(PathBuf, Found)>> {
    let entries = fs::read_dir(temp).ok()?;
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_real_directory(&path) {
            let found = found(&path);
            folders.push((path, found));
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
    let mut temp = root.to_owned();
    for part in ["target", "mora", "tmp"] {
        temp.push(part);
        if !is_real_directory(&temp) {
            return Vec::new();
        }
    }
    // This scan only reports and has no fallback of its own, so a folder it
    // cannot read names none.
    work_folders(&temp)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(path, found)| (found == Found::Backup).then_some(path))
        .collect()
}

/// What the clean-up does with a work directory it finds.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// No build holds it and it holds no backup: it is removed.
    Abandoned,
    /// No build holds it and it holds a backup: it is kept and named.
    Backup,
    /// A build holds it, or its lock cannot be opened for a reason other than
    /// its absence, or its backup cannot be looked up: it is left alone and
    /// not named, since what it holds is not known (§17.3).
    Left,
}

/// What to do with the work directory at `path`. It belongs to no build when
/// no build holds its lock or it never got a lock file. The clean-up calls it
/// under the setup lock, so a directory still being set up is never seen
/// there without its lock. [`kept_under`] does not take that lock: a directory
/// still being set up holds no backup yet, so it reads as `Abandoned`, which
/// that scan neither removes nor names.
fn found(path: &Path) -> Found {
    let free = match crate::fs::open_existing_lock(&path.join(WORK_LOCK)) {
        Ok(lock) => lock.try_lock().is_ok(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    };
    if !free {
        return Found::Left;
    }
    match fs::symlink_metadata(path.join(BACKUP)) {
        Ok(_) => Found::Backup,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Found::Abandoned,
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
