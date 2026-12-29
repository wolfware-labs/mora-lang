//! One standard library snapshot per producer in the user's cache.

use std::cmp::Reverse;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use super::{CacheContext, ProducerId, folder};
use crate::cache::MAX_ENTRY;
use crate::fs::{Directory, Kind, ReadProblem, Refusal, make_unique, read_regular};

/// The published entry and the other entries kept after removal (§14.15).
const KEPT_ENTRIES: usize = 8;
/// The most names a publication looks at for removal (§14.15).
const MAX_LISTED: usize = 4096;
/// The most attempts to reserve a temporary name for publication (§14.15).
const TEMPORARY_TRIES: usize = 8;
/// A temporary file must be older than this at publication (§14.15).
const TEMPORARY_AGE: Duration = Duration::from_secs(3600);

const TEMPORARY_PREFIX: &str = "tmp-";
const TEMPORARY_DIGITS: usize = 2 * size_of::<u128>();

/// The lowercase hexadecimal name of this producer's entry (§14.15).
pub(super) fn entry_name(producer: ProducerId) -> String {
    blake3::Hash::from_bytes(producer.0).to_hex().to_string()
}

fn entropy(bytes: &mut [u8]) -> io::Result<()> {
    getrandom::fill(bytes).map_err(io::Error::other)
}

fn temporary_name(fill: impl FnOnce(&mut [u8]) -> io::Result<()>) -> io::Result<String> {
    let mut bytes = [0; size_of::<u128>()];
    fill(&mut bytes)?;
    Ok(temporary_name_for(u128::from_le_bytes(bytes)))
}

pub(super) fn temporary_name_for(value: u128) -> String {
    format!("{TEMPORARY_PREFIX}{value:0TEMPORARY_DIGITS$x}")
}

fn lowercase_hex(bytes: &[u8], digits: usize) -> bool {
    bytes.len() == digits && bytes.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_entry_name(name: &[u8]) -> bool {
    lowercase_hex(name, 2 * blake3::OUT_LEN)
}

fn is_temporary_name(name: &[u8]) -> bool {
    name.strip_prefix(TEMPORARY_PREFIX.as_bytes())
        .is_some_and(|suffix| lowercase_hex(suffix, TEMPORARY_DIGITS))
}

/// One listed name and its kind and modification time, if readable.
pub(super) struct Listed {
    pub(super) name: OsString,
    pub(super) status: Option<(Kind, i128)>,
}

impl Listed {
    fn read(directory: &Directory, name: OsString) -> Self {
        Self {
            status: directory.status(&name).ok(),
            name,
        }
    }
}

/// Expired temporaries followed by entries outside the retention limit.
pub(super) fn removals(
    published: &str,
    published_status: Option<(Kind, i128)>,
    listed: &[Listed],
) -> Vec<OsString> {
    const TEMPORARY_AGE_NS: i128 = TEMPORARY_AGE.as_nanos() as i128;
    let published_time = published_status
        .filter(|(kind, _)| *kind == Kind::Regular)
        .map(|(_, time)| time);
    let mut entries = Vec::new();
    let mut expired = Vec::new();
    for file in listed {
        if file.name == published {
            continue;
        }
        let Some((Kind::Regular, modified)) = file.status else {
            continue;
        };
        let bytes = file.name.as_encoded_bytes();
        if is_entry_name(bytes) {
            entries.push((Reverse(modified), &file.name));
        } else if is_temporary_name(bytes)
            && published_time.is_some_and(|time| time - modified > TEMPORARY_AGE_NS)
        {
            expired.push(file.name.clone());
        }
    }
    entries.sort_unstable();
    expired.extend(
        entries
            .into_iter()
            .skip(KEPT_ENTRIES - 1)
            .map(|(_, name)| name.clone()),
    );
    expired
}

/// The open cache folder and the entry name for one producer.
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
            TEMPORARY_TRIES,
            || temporary_name(&mut fill),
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

    /// Applies the removal rule of §14.15 to at most [`MAX_LISTED`] names.
    /// Keeps [`KEPT_ENTRIES`] entries in all, including the published entry
    /// and the newest others, breaking ties by name. Removes the remaining
    /// entries. A temporary file qualifies only if it is older than
    /// [`TEMPORARY_AGE`] at publication.
    /// Only regular files with matching names qualify. Removal by name can
    /// take a concurrent replacement. If the published entry's kind and
    /// modification time cannot be read, or it is no longer a regular file,
    /// removal still limits the other entries but keeps every temporary file.
    fn evict(&self) {
        let published = self.directory.status(self.name.as_ref()).ok();
        let listed = self
            .directory
            .entries()
            .and_then(|names| {
                names
                    .take(MAX_LISTED)
                    .map(|name| name.map(|name| Listed::read(&self.directory, name)))
                    .collect::<io::Result<Vec<_>>>()
            })
            .unwrap_or_default();
        for name in removals(&self.name, published, &listed) {
            let _ = self.directory.remove_entry(&name);
        }
    }
}

#[cfg(test)]
#[path = "store/tests.rs"]
mod tests;
