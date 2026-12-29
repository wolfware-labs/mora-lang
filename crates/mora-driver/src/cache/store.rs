//! One standard library snapshot per producer in the user's cache.

use std::cmp::Reverse;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use super::{CacheContext, ProducerId, entropy, folder, temporary_name};
use crate::cache::MAX_ENTRY;
use crate::fs::{Directory, Kind, ReadProblem, Refusal, make_unique, read_regular};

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
        self.evict();
        Ok(())
    }

    fn evict(&self) {
        const HOUR_NS: i128 = 3_600_000_000_000;
        let Ok((Kind::Regular, published)) = self.directory.status(self.name.as_ref()) else {
            return;
        };
        let Ok(names) = self.directory.entries() else {
            return;
        };
        let mut entries = Vec::new();
        let mut expired = Vec::new();
        for name in names.take(4096) {
            let Ok(name) = name else {
                return;
            };
            if name == self.name.as_str() {
                continue;
            }
            let bytes = name.as_encoded_bytes();
            let temporary = bytes.strip_prefix(b"tmp-").is_some_and(|suffix| {
                suffix.len() == 32 && suffix.iter().all(u8::is_ascii_hexdigit)
            });
            let entry =
                bytes.len() == 64 && bytes.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            if !entry && !temporary {
                continue;
            }
            let Ok((Kind::Regular, modified)) = self.directory.status(&name) else {
                continue;
            };
            if entry {
                entries.push((Reverse(modified), name));
            } else if published - modified > HOUR_NS {
                expired.push(name);
            }
        }
        entries.sort_unstable();
        expired.extend(entries.into_iter().skip(7).map(|(_, name)| name));
        for name in expired {
            let _ = self.directory.remove_entry(&name);
        }
    }
}

#[cfg(test)]
#[path = "store/tests.rs"]
mod tests;
