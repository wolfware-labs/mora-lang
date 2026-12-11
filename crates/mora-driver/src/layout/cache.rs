//! The cache directory and its exclusive publication workspace.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use super::{HeldLock, SETUP_LOCK, WORK_LOCK};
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
            make_if_missing(&self.directory, &component)?;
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
    lock: Option<HeldLock>,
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
        // As the build's own `tmp` is held: a folder its owner cannot read is
        // still one the owner can make work folders in.
        make_if_missing(&mora, "tmp")?;
        let parent = mora.open_dir_to_pass_through("tmp".as_ref())?;
        let locks = open_or_make(&mora, "locks")?;
        let _setup = HeldLock::wait(locks.open_lock(SETUP_LOCK.as_ref(), true)?)?;
        for _ in 0..8 {
            let name = temporary_name("work", &fill)?;
            match parent.create_dir(name.as_ref()) {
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
            let lock = work.directory.open_lock(WORK_LOCK.as_ref(), true)?;
            work.lock = Some(HeldLock::wait(lock)?);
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
        // Close the lock first: Windows cannot delete a file that is open.
        drop(self.lock.take());
        let _ = self.parent.remove_tree(self.name.as_ref());
    }
}

/// Opens the folder `name` in `parent`, making it first when it is missing.
/// A link or a file in its place is refused.
fn open_or_make(parent: &Directory, name: &str) -> Result<Directory, ReadProblem> {
    make_if_missing(parent, name)?;
    Ok(parent.open_dir(name.as_ref())?)
}

fn make_if_missing(parent: &Directory, name: &str) -> Result<(), ReadProblem> {
    match parent.create_dir(name.as_ref()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}
