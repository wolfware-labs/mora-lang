//! The cache decision for one disk build and its selected body source.

use std::cell::Cell;
use std::io;
use std::path::Path;

use mora_codegen::{BodyKey, BodySource, MirSource};
use mora_mir::{Mir, StdBodies, StdBody, Waiting};
use mora_span::{Db, Project};

use crate::Database;
use crate::compile::passes;
use crate::fs::{ReadProblem, Refusal};

use super::envelope::{MAX_PAYLOAD, read_entry, write_entry};
use super::folder::CacheLocation;
use super::store::EntryFolder;
use super::{CacheReport, ProducerId, unavailable};

/// The identity and cache location supplied to a single build.
pub(crate) struct CacheContext {
    pub(super) producer: ProducerId,
    pub(super) location: CacheLocation,
}

impl CacheContext {
    /// The running executable as the producer, and the user's cache folder
    /// for entries, or the reason the cache cannot be used. Hashes the
    /// executable, so call it once per build.
    pub(crate) fn production() -> Result<Self, String> {
        Self::of_this_user().map_err(|error| unavailable("cache identity", &error))
    }

    fn of_this_user() -> std::io::Result<Self> {
        let location = CacheLocation::from_environment().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no absolute HOME or XDG_CACHE_HOME",
            )
        })?;
        Ok(Self {
            producer: ProducerId::of_running_executable()?,
            location,
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl CacheContext {
    pub(crate) fn fixture(producer: [u8; 32], location: std::path::PathBuf) -> Self {
        Self {
            producer: ProducerId(producer),
            location: CacheLocation::at(&location),
        }
    }
}

#[derive(Default)]
pub(crate) struct CacheBuild {
    report: CacheReport,
    source: Option<CachedSource>,
    pending: Option<Pending>,
}

impl CacheBuild {
    pub(crate) fn begin(db: &Database, root: &Path, context: Option<&CacheContext>) -> Self {
        let Some(context) = context else {
            return Self::default();
        };
        let Some(std) = db.unlisted().first().map(|dependency| dependency.project) else {
            return Self::default();
        };
        let directory = match EntryFolder::open(root, context) {
            Ok(directory) => directory,
            Err(error) => return Self::unavailable("cache folder", error),
        };
        let pending = Pending {
            directory,
            producer: context.producer,
        };
        let mut report = CacheReport::default();
        match pending.directory.read() {
            Ok(None) => report.misses = 1,
            Ok(Some(bytes)) => {
                let decoded = read_entry(context.producer, bytes, |payload| {
                    StdBodies::decode(db, std, payload, MAX_PAYLOAD)
                });
                if let Ok(bodies) = decoded {
                    bodies.provide_values(db);
                    return Self {
                        // Kept to repair the entry when the build asks for a
                        // record the table does not hold.
                        pending: Some(pending),
                        ..Self::from_bodies(std, bodies)
                    };
                }
                report.rejected = 1;
            }
            Err(ReadProblem::Refused(_)) => report.rejected = 1,
            Err(ReadProblem::Io(error)) => return Self::unavailable("cache entry", error),
        }
        Self {
            report,
            source: None,
            pending: Some(pending),
        }
    }

    pub(crate) fn from_bodies(std: Project, bodies: StdBodies) -> Self {
        Self {
            report: CacheReport {
                hits: 1,
                ..CacheReport::default()
            },
            source: Some(CachedSource {
                std,
                bodies,
                missing: Cell::new(false),
            }),
            pending: None,
        }
    }

    fn unavailable(resource: &str, error: std::io::Error) -> Self {
        Self {
            report: CacheReport {
                unavailable: Some(unavailable(resource, &error)),
                ..CacheReport::default()
            },
            ..Self::default()
        }
    }

    pub(crate) fn source(&self) -> &dyn BodySource {
        match &self.source {
            Some(source) => source,
            None => &MirSource,
        }
    }

    pub(crate) fn finish(mut self, published: bool) -> CacheReport {
        let missing = self
            .source
            .as_ref()
            .is_some_and(|source| source.missing.get());
        if missing {
            self.report.hits = 0;
            self.report.rejected = 1;
        }
        // A complete hit leaves the entry as it is.
        let rewrite = self.source.is_none() || missing;
        if published
            && rewrite
            && let Some(pending) = self.pending
            && let Err(reason) = pending.publish()
        {
            self.report.unavailable = Some(reason);
        }
        self.report
    }

    pub(crate) fn encode(db: &Database, producer: [u8; 32]) -> Result<Vec<u8>, String> {
        let Some(std) = db.unlisted().first().map(|dependency| dependency.project) else {
            return Err("standard library source failed its checks".to_owned());
        };
        if passes(db, std).iter().any(mora_diag::Diagnostic::is_error) {
            return Err("standard library source failed its checks".to_owned());
        }
        let payload = StdBodies::encode(db, std, MAX_PAYLOAD).map_err(|error| error.to_string())?;
        write_entry(ProducerId(producer), &payload)
            .map_err(|_| "checked standard library entry exceeds the cache bounds".to_owned())
    }
}

struct Pending {
    directory: EntryFolder,
    producer: ProducerId,
}

impl Pending {
    fn publish(self) -> Result<(), String> {
        let bytes = CacheBuild::encode(&Database::new(), self.producer.0)?;
        self.directory
            .publish(&bytes)
            .map_err(|problem| format!("cannot publish cache entry ({})", read_error(problem)))
    }
}

struct CachedSource {
    std: Project,
    bodies: StdBodies,
    missing: Cell<bool>,
}

impl BodySource for CachedSource {
    fn body<'a>(&'a self, db: &'a dyn Db, key: BodyKey) -> Result<&'a Mir, Waiting> {
        if key.project == self.std {
            match self.bodies.get(key.project, key.file, key.owner) {
                Some(StdBody::Mir(mir)) => return Ok(mir),
                Some(StdBody::Waiting(waiting)) => return Err(waiting.clone()),
                None => self.missing.set(true),
            }
        }
        MirSource.body(db, key)
    }
}

pub(super) fn read_error(problem: ReadProblem) -> io::Error {
    match problem {
        ReadProblem::Io(error) => error,
        ReadProblem::Refused(Refusal::NonRegular) => {
            io::Error::new(io::ErrorKind::InvalidData, "expected a regular cache path")
        }
        ReadProblem::Refused(Refusal::TooLong(_)) => {
            io::Error::new(io::ErrorKind::InvalidData, "cache entry is too large")
        }
    }
}
