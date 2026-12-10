//! Development-only helpers for fresh-process and component benchmarks.

use std::io;
use std::path::{Path, PathBuf};

use mora_hir::CodecError;
use mora_mir::StdBodies;
use mora_span::Project;

use crate::Database;
use crate::fs::Directory;
use crate::layout::{CacheDirectory, cache_directory};

use super::envelope::{FORMAT_VERSION, MAX_PAYLOAD, namespace, write_entry};
use super::{CacheBuild, CacheContext, CacheReport, ProducerId, key};

/// The producer identity the cache takes from the executable at `path`.
pub fn executable_producer(path: &Path) -> io::Result<[u8; 32]> {
    ProducerId::of_file(path).map(|producer| producer.0)
}

/// A fixture producer with an explicitly selected private key directory.
pub struct CacheFixture(pub(crate) CacheContext);

impl CacheFixture {
    pub fn new(producer: [u8; 32], keys: PathBuf) -> Self {
        Self(CacheContext::fixture(producer, keys))
    }

    pub fn prepare_key(&self, project: &Path) -> io::Result<()> {
        let project = Directory::cache_root(project)?;
        key::cache_key(&self.0.keys, &project).map(|_| ())
    }

    pub fn has_entry(&self, project: &Path) -> io::Result<bool> {
        Ok(self.directory(project)?.read()?.is_some())
    }

    pub fn stage_entry(&self, project: &Path, payload: &[u8]) -> io::Result<StagedEntry> {
        let directory = self.directory(project)?;
        let key = key::cache_key(&self.0.keys, directory.project())?;
        let bytes = write_entry(self.0.producer, &key, payload)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "entry exceeds its bounds"))?;
        Ok(StagedEntry { directory, bytes })
    }

    pub fn read_entry(&self, project: &Path, sample: &StdCacheSample) -> CacheReport {
        CacheBuild::begin(&sample.db, project, Some(&self.0)).finish(&sample.db, false)
    }

    fn directory(&self, project: &Path) -> io::Result<CacheDirectory> {
        Ok(cache_directory(
            project,
            namespace(self.0.producer, FORMAT_VERSION),
        )?)
    }
}

pub struct StagedEntry {
    directory: CacheDirectory,
    bytes: Vec<u8>,
}

impl StagedEntry {
    pub fn damage_tag(&mut self) {
        if let Some(last) = self.bytes.last_mut() {
            *last ^= 1;
        }
    }

    pub fn publish(self) -> io::Result<()> {
        self.directory.publish(&self.bytes).map_err(Into::into)
    }
}

/// An independent database with the shipped standard library loaded.
pub struct StdCacheSample {
    db: Database,
    project: Project,
}

impl Default for StdCacheSample {
    fn default() -> Self {
        let db = Database::new();
        let project = db.unlisted()[0].project;
        Self { db, project }
    }
}

impl StdCacheSample {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        StdBodies::encode(&self.db, self.project, MAX_PAYLOAD)
    }

    pub fn decode(&self, payload: &[u8]) -> Result<StdBodies, CodecError> {
        StdBodies::decode(&self.db, self.project, payload, MAX_PAYLOAD)
    }
}
