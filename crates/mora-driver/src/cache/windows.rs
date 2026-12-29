//! Windows builds use the standard library source.

use super::CacheReport;

/// Windows builds from source and never reads an executable.
pub fn pin_running_executable() {}

pub(crate) enum CacheContext {}

impl CacheContext {
    pub(crate) fn production() -> Result<Self, String> {
        Err("not available on this platform".to_owned())
    }
}

#[derive(Default)]
pub(crate) struct CacheBuild;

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
#[cfg(test)]
#[path = "key/windows.rs"]
mod windows_key;
