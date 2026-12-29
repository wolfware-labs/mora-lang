//! Development-only helpers for fresh-process and component benchmarks.

use std::io;
use std::path::{Path, PathBuf};

use mora_hir::CodecError;
use mora_mir::StdBodies;
use mora_span::Project;

use crate::Database;
use crate::fs::Kind;

use super::build::read_error;
use super::envelope::{MAX_PAYLOAD, read_entry, write_entry};
use super::store::{EntryFolder, Listed, entry_name, removals, temporary_name_for};
use super::{CacheBuild, CacheContext, CacheReport, ProducerId};

/// The producer identity the cache takes from the executable at `path`.
pub fn executable_producer(path: &Path) -> io::Result<[u8; 32]> {
    ProducerId::of_file(path).map(|producer| producer.0)
}

/// A fixture producer with an explicitly selected private cache folder.
pub struct CacheFixture(pub(crate) CacheContext);

impl CacheFixture {
    pub fn new(producer: [u8; 32], base: PathBuf) -> Self {
        Self(CacheContext::fixture(producer, base))
    }

    pub fn prepare_folder(&self, project: &Path) -> io::Result<()> {
        self.directory(project).map(|_| ())
    }

    pub fn has_entry(&self, project: &Path) -> io::Result<bool> {
        Ok(self
            .directory(project)?
            .read()
            .map_err(read_error)?
            .is_some())
    }

    pub fn prepare_publish(
        &self,
        project: &Path,
        sample: &StdCacheSample,
    ) -> impl FnOnce() -> CacheReport + use<> {
        let build = CacheBuild::begin(&sample.db, project, Some(&self.0));
        move || build.finish(true)
    }

    pub fn stage_entry(&self, project: &Path, payload: &[u8]) -> io::Result<StagedEntry> {
        let directory = self.directory(project)?;
        let bytes = write_entry(self.0.producer, payload)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "entry exceeds its bounds"))?;
        Ok(StagedEntry { directory, bytes })
    }

    pub fn read_entry(&self, project: &Path, sample: &StdCacheSample) -> CacheReport {
        CacheBuild::begin(&sample.db, project, Some(&self.0)).finish(false)
    }

    fn directory(&self, project: &Path) -> io::Result<EntryFolder> {
        EntryFolder::open(project, &self.0)
    }
}

/// A folder listing for timing the removal rule without file system calls.
pub struct RemovalSample;

impl RemovalSample {
    /// Builds a sample with every entry at one time, so the ranking compares names.
    /// The default arm lists the published name at index zero.
    pub fn prepare(count: usize) -> impl Fn() -> usize {
        let entry = |id: usize| {
            let mut bytes = [0; 32];
            bytes[..size_of::<usize>()].copy_from_slice(&id.to_be_bytes());
            entry_name(ProducerId(bytes))
        };
        let published = entry(0);
        let now = std::time::Duration::from_secs(7200).as_nanos() as i128;
        let listed: Vec<_> = (0..count)
            .map(|i| {
                let temporary = || temporary_name_for(i as u128);
                let (name, status) = match i {
                    1 => (temporary(), Some((Kind::Regular, 0))),
                    2 => (temporary(), Some((Kind::Regular, now))),
                    3 => (String::from("odd"), Some((Kind::Regular, 0))),
                    4 => (entry(i), Some((Kind::Directory, 0))),
                    5 => (entry(i), Some((Kind::Other, 0))),
                    6 => (entry(i), None),
                    7 => (temporary(), Some((Kind::Directory, 0))),
                    _ => (entry(i), Some((Kind::Regular, 0))),
                };
                Listed {
                    name: name.into(),
                    status,
                }
            })
            .collect();
        move || {
            removals(&published, Some((Kind::Regular, now)), &listed).len()
                + removals(&published, Some((Kind::Directory, now)), &listed).len()
        }
    }
}

pub struct StagedEntry {
    directory: EntryFolder,
    bytes: Vec<u8>,
}

impl StagedEntry {
    pub fn damage_tag(&mut self) {
        if let Some(last) = self.bytes.last_mut() {
            *last ^= 1;
        }
    }

    pub fn publish(self) -> io::Result<()> {
        self.directory.publish(&self.bytes).map_err(read_error)
    }
}

/// The producer under which fuzzing reads entries.
pub(super) const FUZZ_PRODUCER: ProducerId = ProducerId([0x46; 32]);

const CONSTANTS_BIT: u8 = 2;

/// An independent database with a standard library loaded.
pub struct StdCacheSample {
    db: Database,
    project: Project,
    fuzz_mode: u8,
}

impl Default for StdCacheSample {
    fn default() -> Self {
        let db = Database::new();
        let project = db.unlisted()[0].project;
        Self {
            db,
            project,
            fuzz_mode: 0,
        }
    }
}

impl StdCacheSample {
    pub fn with_source(source: &str) -> Self {
        let mut db = Database::on(salsa::Storage::default());
        let project = crate::test_support::fixture_std(&mut db, source);
        Self {
            db: db.with_std(project),
            project,
            fuzz_mode: 0,
        }
    }

    /// The sample with constants selected by bit 1 of the fuzz mode byte.
    pub fn constants() -> Self {
        Self {
            fuzz_mode: CONSTANTS_BIT,
            ..Self::with_source(&Self::constant_sources().0)
        }
    }

    pub fn constant_sources() -> (String, String) {
        use std::fmt::Write;

        let mut source = String::from(
            "public struct Inner { public const K: int = 7; public X: int = K; }\n\
             public struct Outer { public Part: Inner; }\n\
             public const Pending: int = default;\n",
        );
        let mut app = String::from("var total = 0;\n");
        for i in 0..100 {
            let _ = writeln!(source, "public const Number{i}: int = {i};");
            let _ = writeln!(app, "total += Std.Number{i};");
        }
        app.push_str("return total;\n");
        let values = [
            "byte = 1",
            "sbyte = -1",
            "short = 2",
            "ushort = 3",
            "uint = 4",
            "long = 5L",
            "ulong = 6",
            "nint = 7",
            "nuint = 8",
            "float = 1.5f",
            "double = 2.5",
            "bool = true",
            "char = 'a'",
            "string = \"answer\"",
            "(int, bool) = (42, false)",
            "Outer = new Outer { Part = new Inner {} }",
        ];
        for (i, value) in values.iter().cycle().take(898).enumerate() {
            let _ = writeln!(source, "public const Value{i}: {value};");
        }
        (source, app)
    }

    pub fn prepare_consumer(
        mut self,
        app: &str,
        payload: &[u8],
    ) -> Result<impl Fn() -> Result<usize, mora_codegen::CollectError> + use<>, CodecError> {
        let file = self.db.file(
            "src/Program.mr",
            "app/Program.mr",
            mora_span::SourceText::new(app.to_owned()).map_err(|_| CodecError::Limit)?,
        );
        let project = Project::new(
            &self.db,
            "app".to_owned(),
            vec![file],
            "App".to_owned(),
            mora_span::ProjectKind::App,
            "src/Program.mr".to_owned(),
            self.db.unlisted().to_vec(),
            false,
        );
        let bodies = self.decode(payload)?;
        bodies.provide_values(&self.db);
        let cache = CacheBuild::from_bodies(self.project, bodies);
        Ok(move || {
            mora_codegen::Program::collect(&self.db, project, cache.source())
                .map(|program| program.functions().len())
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        StdBodies::encode(&self.db, self.project, MAX_PAYLOAD)
    }

    pub fn decode(&self, payload: &[u8]) -> Result<StdBodies, CodecError> {
        StdBodies::decode(&self.db, self.project, payload, MAX_PAYLOAD)
    }

    /// The payload and whole entry for [`Self::accepts_fuzz_input`]. Bit 0
    /// selects a whole entry. Only [`Self::constants`] sets bit 1.
    /// Custom sources keep bit 1 clear like the shipped standard library.
    pub fn fuzz_seeds(&self) -> Result<[Vec<u8>; 2], CodecError> {
        let payload = self.encode()?;
        let entry = write_entry(FUZZ_PRODUCER, &payload).map_err(|_| CodecError::Limit)?;
        let mode = self.fuzz_mode;
        Ok([
            [&[mode][..], &payload].concat(),
            [&[mode | 1][..], &entry].concat(),
        ])
    }

    /// Reads a fuzz input, loading each sample once per thread. Bit 1 of
    /// the mode byte selects [`Self::constants`] instead of the shipped
    /// standard library. Bit 0 selects a whole entry. Other bits are ignored.
    pub fn accepts_fuzz_input(data: &[u8]) -> bool {
        thread_local! {
            static SHIPPED: StdCacheSample = StdCacheSample::default();
            static CONSTANTS: StdCacheSample = StdCacheSample::constants();
        }
        let Some(mode) = data.first() else {
            return false;
        };
        let sample = if mode & CONSTANTS_BIT == 0 {
            &SHIPPED
        } else {
            &CONSTANTS
        };
        sample.with(|sample| sample.accepts_entry_bytes(data))
    }

    /// Reads `data` the way a build reads a stored entry for a fixed producer.
    /// Bit 0 of the mode byte selects a whole entry. When clear, the reader
    /// frames and hashes the payload. [`Self::accepts_fuzz_input`] has already
    /// selected this sample by bit 1.
    pub fn accepts_entry_bytes(&self, data: &[u8]) -> bool {
        let Some((mode, rest)) = data.split_first() else {
            return false;
        };
        let entry = if mode % 2 == 0 {
            match write_entry(FUZZ_PRODUCER, rest) {
                Ok(entry) => entry,
                Err(_) => return false,
            }
        } else {
            rest.to_vec()
        };
        read_entry(FUZZ_PRODUCER, entry, |payload| {
            StdBodies::decode(&self.db, self.project, payload, MAX_PAYLOAD)
        })
        .is_ok()
    }
}

#[cfg(test)]
#[path = "fixture/tests.rs"]
mod tests;
