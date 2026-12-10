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
pub use fixture::{CacheFixture, StdCacheSample};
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
/// Identifies the compiler that produced an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProducerId([u8; 32]);

#[cfg(any(test, unix))]
/// The cache directory identity derived from the producer and wire format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Namespace(blake3::Hash);

#[cfg(any(test, unix))]
impl Namespace {
    pub(crate) fn directory_component(self) -> String {
        self.0.to_hex().to_string()
    }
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
    pub hits: u8,
    pub misses: u8,
    pub rejected: u8,
    pub unavailable: Option<String>,
}

#[cfg(windows)]
pub(crate) enum CacheContext {}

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
