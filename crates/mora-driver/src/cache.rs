//! The embedded standard library build cache.

#[cfg(any(test, unix))]
mod envelope;

#[cfg(unix)]
#[path = "cache/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "cache/windows.rs"]
mod platform;

#[cfg(unix)]
pub(crate) use envelope::MAX_ENTRY;
pub use platform::pin_running_executable;
pub(crate) use platform::{CacheBuild, CacheContext};
#[cfg(all(unix, feature = "test-support"))]
pub use platform::{CacheFixture, RemovalSample, StdCacheSample, executable_producer};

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
