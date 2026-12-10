//! The cache directory and its exclusive publication workspace.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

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
        let work = Work::reserve(&self.directory)?;
        work.write(bytes)?;
        work.directory
            .replace_file(ENTRY.as_ref(), &self.directory, ENTRY.as_ref())?;
        Ok(())
    }
}

struct Work<'a> {
    parent: &'a Directory,
    directory: Directory,
    name: String,
}

impl<'a> Work<'a> {
    fn reserve(parent: &'a Directory) -> Result<Self, ReadProblem> {
        for _ in 0..8 {
            let name = temporary_name("work", entropy)?;
            match parent.make_dir(name.as_ref()) {
                Ok(()) => {
                    let directory = parent.open_dir(name.as_ref())?;
                    directory.check_cache_parent()?;
                    return Ok(Work {
                        parent,
                        directory,
                        name,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot reserve a cache workspace",
        )
        .into())
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut file: File = self.directory.make_file(ENTRY.as_ref())?;
        file.write_all(bytes)?;
        file.sync_all()
    }
}

impl Drop for Work<'_> {
    fn drop(&mut self) {
        let _ = self.directory.remove_file(ENTRY.as_ref());
        if self
            .parent
            .is_directory(self.name.as_ref(), &self.directory)
        {
            let _ = self.parent.remove_dir(self.name.as_ref());
        }
    }
}
