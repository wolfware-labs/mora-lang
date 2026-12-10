//! Project build output and per-build temporary directories (§17.3).

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mora_pkg::is_project_name;
use mora_target::{ObjectFormat, Target};

use crate::{BuildError, ProfileName};

/// Build outputs for one project, profile and optional explicit target.
#[derive(Debug)]
pub struct Layout {
    output: PathBuf,
    temp: PathBuf,
    lock: PathBuf,
}

/// The lock file inside a work directory. A build holds it for as long as it
/// uses the directory, so a later build can tell a directory whose build was
/// killed from one that is still in use.
const WORK_LOCK: &str = ".lock";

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
    /// Every directory component must be a real directory.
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
        remove_abandoned_work(&temp);
        let lock = locks.join(format!("{}-{profile}.lock", target.unwrap_or("")));
        Ok(Self { output, temp, lock })
    }

    /// Reserves a work directory using an exclusive create.
    pub fn work_dir(&self) -> Result<BuildDir, BuildError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        const ATTEMPTS: usize = 256;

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
    /// A run keeps its own executable until the returned build is dropped.
    pub fn publish(
        &self,
        mut work: BuildDir,
        project: &str,
        format: ObjectFormat,
        emitted: Option<Artifact>,
        keep_for_run: bool,
    ) -> Result<BuiltProject, BuildError> {
        if !is_project_name(project) {
            return Err(BuildError::ProjectName(project.to_owned()));
        }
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
        let executable = if keep_for_run {
            let run = make_directory(work.path(), ".run")?.join(&name);
            fs::copy(&source, &run).map_err(|error| write_error(&run, error))?;
            run
        } else {
            output.clone()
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
        let file =
            crate::fs::open_lock(&self.lock).map_err(|error| write_error(&self.lock, error))?;
        file.lock()
            .map_err(|error| write_error(&self.lock, error))?;
        Ok(file)
    }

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
        let previous = work.path().join(".previous");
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
        // Close the lock first: Windows cannot delete a file that is open.
        drop(self.lock.take());
        if self.cleanup {
            let _ = fs::remove_dir_all(&self.path);
        } else {
            // The directory keeps a backup the error names. Without its lock
            // file no later build takes it for an abandoned one.
            let _ = fs::remove_file(self.path.join(WORK_LOCK));
        }
    }
}

/// Removes the work directories of builds that were killed before they could
/// clean up, such as by an interrupt. Only a real directory whose lock file
/// exists and is free is removed, so a directory a running build holds, one
/// that is still being set up and one that is not a work directory stay.
/// Failures are ignored: the next build tries again.
fn remove_abandoned_work(temp: &Path) {
    let Ok(entries) = fs::read_dir(temp) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_directory =
            fs::symlink_metadata(&path).is_ok_and(|metadata| crate::fs::real_directory(&metadata));
        if !is_directory {
            continue;
        }
        let Ok(lock) = crate::fs::open_existing_lock(&path.join(WORK_LOCK)) else {
            continue;
        };
        if lock.try_lock().is_ok() {
            drop(lock);
            let _ = fs::remove_dir_all(&path);
        }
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
