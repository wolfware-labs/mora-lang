//! The cache directory and its exclusive publication workspace.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use super::{SETUP_LOCK, WORK_LOCK};
use crate::cache::{MAX_ENTRY, Namespace, entropy, temporary_name};
use crate::fs::{Directory, OpenProblem, ReadProblem, Refusal, read_regular};

const ENTRY: &str = "entry";

pub(crate) struct CacheDirectory {
    project: Directory,
    directory: Directory,
    missing: VecDeque<String>,
}

impl CacheDirectory {
    pub(super) fn open(root: &Path, namespace: Namespace) -> Result<Self, ReadProblem> {
        let project = Directory::cache_root(root)?;
        let mut directory = project.try_clone()?;
        let mut missing = VecDeque::from([
            "target".to_owned(),
            "mora".to_owned(),
            "std-cache".to_owned(),
            namespace.directory_component(),
        ]);
        while let Some(component) = missing.front() {
            match directory.open_dir(component.as_ref()) {
                Ok(next) => {
                    directory = next;
                    missing.pop_front();
                }
                Err(OpenProblem::Io(error)) if error.kind() == io::ErrorKind::NotFound => break,
                Err(problem) => return Err(problem.into()),
            }
        }
        Ok(Self {
            project,
            directory,
            missing,
        })
    }

    #[cfg(test)]
    pub(crate) fn reserve_work(&self) -> Result<Work, ReadProblem> {
        Work::reserve(&self.project)
    }

    pub(crate) fn project(&self) -> &Directory {
        &self.project
    }

    pub(crate) fn read(&self) -> Result<Option<Vec<u8>>, ReadProblem> {
        if !self.missing.is_empty() {
            return Ok(None);
        }
        match read_regular(&self.directory, ENTRY.as_ref(), MAX_ENTRY as u64) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(ReadProblem::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(problem) => Err(problem),
        }
    }

    pub(crate) fn publish(mut self, bytes: &[u8]) -> Result<(), ReadProblem> {
        if bytes.len() > MAX_ENTRY {
            return Err(ReadProblem::Refused(Refusal::TooLong(bytes.len() as u64)));
        }
        for component in self.missing {
            match self.directory.make_dir(component.as_ref()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
            self.directory = self.directory.open_dir(component.as_ref())?;
        }
        self.directory.check_cache_parent()?;
        let work = Work::reserve(&self.project)?;
        work.write(bytes)?;
        work.directory
            .replace_file(ENTRY.as_ref(), &self.directory, ENTRY.as_ref())?;
        Ok(())
    }
}

/// The folder where a cache entry is written before it is moved into place.
/// It is one of the build work folders in `target/mora/tmp` (§17.3), made
/// and locked under the same setup lock, so a later build removes it when
/// the publication was killed. `target/mora` holds the cache and the work
/// folders, so the final move stays on one file system.
pub(crate) struct Work {
    parent: Directory,
    directory: Directory,
    name: String,
    lock: Option<File>,
}

impl Work {
    /// Reserves a work folder, every folder on the way opened from `project`
    /// without following a link, and made when it is missing.
    fn reserve(project: &Directory) -> Result<Self, ReadProblem> {
        Self::reserve_with(project, entropy)
    }

    /// [`Self::reserve`] with `fill` as the source of the folder's name, so a
    /// test can make names collide.
    pub(super) fn reserve_with(
        project: &Directory,
        fill: impl Fn(&mut [u8]) -> io::Result<()>,
    ) -> Result<Self, ReadProblem> {
        let mora = open_or_make(&open_or_make(project, "target")?, "mora")?;
        let parent = open_or_make(&mora, "tmp")?;
        let locks = open_or_make(&mora, "locks")?;
        let setup = locks.open_lock(SETUP_LOCK.as_ref())?;
        setup.lock()?;
        for _ in 0..8 {
            let name = temporary_name("work", &fill)?;
            match parent.make_dir(name.as_ref()) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
            // A folder that cannot be opened is left empty and without a
            // lock, which the next build's clean-up removes.
            let directory = parent.open_dir(name.as_ref())?;
            // From here the folder is removed when the work is dropped.
            let mut work = Work {
                parent: parent.try_clone()?,
                directory,
                name,
                lock: None,
            };
            work.directory.check_cache_parent()?;
            let lock = work.directory.open_lock(WORK_LOCK.as_ref())?;
            lock.lock()?;
            work.lock = Some(lock);
            return Ok(work);
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot reserve a cache workspace",
        )
        .into())
    }

    #[cfg(test)]
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Leaves the folder as a killed publication would: its lock released and
    /// nothing removed.
    #[cfg(test)]
    pub(crate) fn abandon(mut self) {
        drop(self.lock.take());
        std::mem::forget(self);
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut file: File = self.directory.make_file(ENTRY.as_ref())?;
        file.write_all(bytes)?;
        file.sync_all()
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = self.directory.remove_file(ENTRY.as_ref());
        let _ = self.directory.remove_file(WORK_LOCK.as_ref());
        if self
            .parent
            .is_directory(self.name.as_ref(), &self.directory)
        {
            let _ = self.parent.remove_dir(self.name.as_ref());
        }
        // Held to the end, though a clean-up that runs once the lock file is
        // gone finds the folder free and removes it too, which is what this
        // drop does anyway.
        drop(self.lock.take());
    }
}

/// Opens the folder `name` in `parent`, making it first when it is missing.
/// A link or a file in its place is refused.
fn open_or_make(parent: &Directory, name: &str) -> Result<Directory, ReadProblem> {
    match parent.make_dir(name.as_ref()) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    Ok(parent.open_dir(name.as_ref())?)
}
