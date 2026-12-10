//! Project build output and per-build temporary directories (§17.3).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mora_pkg::is_project_name;
use mora_target::{ObjectFormat, is_portable_file_name};

use crate::BuildError;

/// Build outputs for one project, profile and optional explicit target.
#[derive(Debug)]
pub struct Layout {
    output: PathBuf,
    temp: PathBuf,
}

/// A directory reserved for one build, removed when that build ends.
#[derive(Debug)]
pub struct BuildDir(PathBuf);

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
    pub fn prepare(root: &Path, profile: &str, target: Option<&str>) -> Result<Self, BuildError> {
        if let Some(target) = target
            && !is_target_name(target)
        {
            return Err(write_error(
                root,
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid target name {target:?}"),
                ),
            ));
        }
        if !matches!(profile, "dev" | "release") {
            return Err(write_error(
                root,
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid profile {profile:?}"),
                ),
            ));
        }

        require_directory(root).map_err(|source| write_error(root, source))?;
        let target_dir = make_directory(root, "target")?;
        let output = match target {
            Some(target) => make_directory(&target_dir, target)?,
            None => target_dir.clone(),
        };
        let output = make_directory(&output, profile)?;
        let internal = make_directory(&target_dir, "mora")?;
        let temp = make_directory(&internal, "tmp")?;
        Ok(Self { output, temp })
    }

    /// Reserves a work directory using an exclusive create.
    pub fn work_dir(&self) -> Result<BuildDir, BuildError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        const ATTEMPTS: usize = 256;

        for _ in 0..ATTEMPTS {
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = self.temp.join(format!("{}-{index}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(BuildDir(path)),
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

    /// Atomically installs a completed file from this layout's work directory.
    pub fn publish(
        &self,
        work: &BuildDir,
        name: &str,
        artifact: Artifact,
    ) -> Result<PathBuf, BuildError> {
        if !is_project_name(name) {
            return Err(BuildError::ProjectName(name.to_owned()));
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
        let name = artifact.file_name(name);
        let source = work.path().join(&name);
        let destination = self.output.join(name);
        fs::rename(source, &destination).map_err(|error| write_error(&destination, error))?;
        Ok(destination)
    }
}

impl BuildDir {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for BuildDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn is_target_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
        && is_portable_file_name(name)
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
