//! One standard library snapshot per producer in the user's cache.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use super::{CacheContext, ProducerId, entropy, folder, temporary_name};
use crate::cache::MAX_ENTRY;
use crate::fs::{Directory, ReadProblem, Refusal, make_unique, read_regular};

pub(super) fn entry_name(producer: ProducerId) -> String {
    blake3::Hash::from_bytes(producer.0).to_hex().to_string()
}

pub(super) struct EntryFolder {
    directory: Directory,
    name: String,
}

impl EntryFolder {
    pub(super) fn open(root: &Path, context: &CacheContext) -> io::Result<Self> {
        let project = Directory::cache_root(root)?;
        Ok(Self {
            directory: folder::cache_folder(&context.location, &project)?,
            name: entry_name(context.producer),
        })
    }

    pub(super) fn read(&self) -> Result<Option<Vec<u8>>, ReadProblem> {
        match read_regular(&self.directory, self.name.as_ref(), MAX_ENTRY as u64) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(ReadProblem::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(problem) => Err(problem),
        }
    }

    pub(super) fn publish(&self, bytes: &[u8]) -> Result<(), ReadProblem> {
        self.publish_with(bytes, entropy, File::write_all)
    }

    fn publish_with(
        &self,
        bytes: &[u8],
        mut fill: impl FnMut(&mut [u8]) -> io::Result<()>,
        write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    ) -> Result<(), ReadProblem> {
        if bytes.len() > MAX_ENTRY {
            return Err(ReadProblem::Refused(Refusal::TooLong(bytes.len() as u64)));
        }
        let (name, mut file) = make_unique(
            8,
            || temporary_name("tmp", &mut fill),
            |name| self.directory.make_file(name),
        )?
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "cannot reserve a temporary cache entry",
            )
        })?;
        let result = write(&mut file, bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                self.directory
                    .replace_file(name.as_ref(), &self.directory, self.name.as_ref())
            });
        if let Err(error) = result {
            let _ = self.directory.remove_entry(name.as_ref());
            return Err(error.into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "store/tests.rs"]
mod tests;
