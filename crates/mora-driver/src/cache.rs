//! The embedded standard library build cache.

#[cfg(unix)]
mod build;
#[cfg(any(test, unix))]
mod envelope;
#[cfg(all(unix, feature = "std-cache-fixture"))]
mod fixture;
#[cfg(unix)]
pub(crate) use build::{CacheBuild, CacheContext};
#[cfg(unix)]
pub(crate) use envelope::MAX_ENTRY;
#[cfg(all(unix, feature = "std-cache-fixture"))]
pub use fixture::{CacheFixture, StdCacheSample, executable_producer};
#[cfg(unix)]
mod key;
#[cfg(test)]
#[cfg(windows)]
#[path = "cache/key/windows.rs"]
mod windows_key;

#[cfg(test)]
#[cfg(unix)]
mod storage_tests;

#[cfg(test)]
#[cfg(unix)]
mod build_tests;

#[cfg(any(test, unix))]
/// Identifies the compiler that produced an entry: the hash of its executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProducerId([u8; 32]);

#[cfg(unix)]
impl ProducerId {
    const CONTEXT: &'static str = "Mora checked standard library cache producer";

    /// The hash of the file at `path`, streamed in one pass.
    fn of_file(path: &std::path::Path) -> std::io::Result<Self> {
        let mut hasher = blake3::Hasher::new_derive_key(Self::CONTEXT);
        hasher.update_reader(std::fs::File::open(path)?)?;
        Ok(Self(*hasher.finalize().as_bytes()))
    }

    /// The hash of the executable that is running, read once per build.
    fn of_running_executable() -> std::io::Result<Self> {
        Self::of_file(&std::env::current_exe()?)
    }
}

#[cfg(any(test, unix))]
/// The cache directory identity derived from the entry format version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Namespace(blake3::Hash);

#[cfg(any(test, unix))]
impl Namespace {
    pub(crate) fn directory_component(self) -> String {
        self.0.to_hex().to_string()
    }
}

/// Why a cache `resource` cannot be used, for the `--verbose` line (§14.15).
#[cfg(unix)]
fn unavailable(resource: &str, error: &std::io::Error) -> String {
    format!("{resource} unavailable ({error})")
}

#[cfg(unix)]
pub(crate) fn entropy(bytes: &mut [u8]) -> std::io::Result<()> {
    getrandom::fill(bytes).map_err(std::io::Error::other)
}

#[cfg(unix)]
pub(crate) fn temporary_name(
    prefix: &str,
    fill: impl FnOnce(&mut [u8]) -> std::io::Result<()>,
) -> std::io::Result<String> {
    let mut bytes = [0; 16];
    fill(&mut bytes)?;
    Ok(format!("{prefix}-{:032x}", u128::from_le_bytes(bytes)))
}

/// Whether one disk build consulted and used the standard library cache.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CacheReport {
    /// 1 when a valid entry gave every standard library body the build used.
    pub hits: u8,
    /// 1 when there was no entry.
    pub misses: u8,
    /// 1 when the entry failed a check or lacked a body the build asked for.
    pub rejected: u8,
    /// Why the cache could not be read or written, for `--verbose`, as plain
    /// text that the command escapes for the terminal.
    pub unavailable: Option<String>,
}

#[cfg(windows)]
pub(crate) enum CacheContext {}

#[cfg(windows)]
impl CacheContext {
    pub(crate) fn production() -> Result<Self, String> {
        Err("not available on this platform".to_owned())
    }
}

#[cfg(windows)]
#[derive(Default)]
pub(crate) struct CacheBuild;

#[cfg(windows)]
impl CacheBuild {
    pub(crate) fn begin(
        _db: &crate::Database,
        _root: &std::path::Path,
        _context: Option<&CacheContext>,
    ) -> Self {
        Self
    }

    pub(crate) fn source(&self) -> &dyn mora_codegen::BodySource {
        &mora_codegen::MirSource
    }

    pub(crate) fn finish(self, _db: &crate::Database, _published: bool) -> CacheReport {
        CacheReport::default()
    }
}

#[cfg(test)]
mod tests;
