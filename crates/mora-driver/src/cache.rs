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

    /// The hash of the file at `path`, streamed in one pass. Only the tests
    /// and the fixtures name a compiler by path; a build hashes the running
    /// image through its handle.
    #[cfg(any(test, feature = "std-cache-fixture"))]
    fn of_file(path: &std::path::Path) -> std::io::Result<Self> {
        Self::of_open_file(&std::fs::File::open(path)?)
    }

    /// The hash of `file`, read by position so a shared handle can be hashed
    /// again and again.
    fn of_open_file(file: &std::fs::File) -> std::io::Result<Self> {
        let mut hasher = blake3::Hasher::new_derive_key(Self::CONTEXT);
        hasher.update_reader(Positioned { file, offset: 0 })?;
        Ok(Self(*hasher.finalize().as_bytes()))
    }

    /// The hash of the image that is running, read through the handle that
    /// [`pin_running_executable`] keeps, so a file renamed over the path
    /// later does not change it. Hashed once per build.
    fn of_running_executable() -> std::io::Result<Self> {
        Self::of_open_file(running_image()?)
    }
}

/// A reader of a file from its start that leaves the handle's own offset
/// alone.
#[cfg(unix)]
struct Positioned<'a> {
    file: &'a std::fs::File,
    offset: u64,
}

#[cfg(unix)]
impl std::io::Read for Positioned<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        use std::os::unix::fs::FileExt;

        let read = self.file.read_at(buffer, self.offset)?;
        self.offset += read as u64;
        Ok(read)
    }
}

/// The running executable, opened once and kept, or why it could not be.
#[cfg(unix)]
static RUNNING_IMAGE: std::sync::OnceLock<Result<std::fs::File, (std::io::ErrorKind, String)>> =
    std::sync::OnceLock::new();

/// Opens the image of the running executable and keeps the handle, so the
/// producer of a build names the program that is running, not whatever a
/// rename has put at its path since (§14.15). The command calls it first;
/// on Linux the procfs link names the running inode at any time, elsewhere
/// the path is read once, here.
#[cfg(unix)]
pub fn pin_running_executable() {
    let _ = running_image();
}

/// Windows builds from source and never reads an executable.
#[cfg(windows)]
pub fn pin_running_executable() {}

#[cfg(unix)]
fn running_image() -> std::io::Result<&'static std::fs::File> {
    RUNNING_IMAGE
        .get_or_init(|| open_running_image().map_err(|error| (error.kind(), error.to_string())))
        .as_ref()
        .map_err(|(kind, message)| std::io::Error::new(*kind, message.clone()))
}

/// The procfs link opens the mapped inode itself, also after the file was
/// renamed or removed. A mount without procfs makes the cache unavailable
/// instead of falling back to the path.
#[cfg(target_os = "linux")]
fn open_running_image() -> std::io::Result<std::fs::File> {
    std::fs::File::open("/proc/self/exe")
}

#[cfg(all(unix, not(target_os = "linux")))]
fn open_running_image() -> std::io::Result<std::fs::File> {
    std::fs::File::open(std::env::current_exe()?)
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
