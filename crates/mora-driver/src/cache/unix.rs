//! The Unix standard library cache and running executable.

use super::envelope::ProducerId;
use super::{CacheReport, envelope};

#[path = "build.rs"]
mod build;
#[cfg(feature = "test-support")]
#[path = "fixture.rs"]
mod fixture;
#[path = "key.rs"]
mod key;

pub(crate) use build::{CacheBuild, CacheContext};
#[cfg(feature = "test-support")]
pub use fixture::{CacheFixture, StdCacheSample, executable_producer};

impl ProducerId {
    const CONTEXT: &'static str = "Mora checked standard library cache producer";

    /// The hash of the file at `path`, streamed in one pass. Only the tests
    /// and the fixtures name a compiler by path; a build hashes the running
    /// image through its handle.
    #[cfg(any(test, feature = "test-support"))]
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
struct Positioned<'a> {
    file: &'a std::fs::File,
    offset: u64,
}

impl std::io::Read for Positioned<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        use std::os::unix::fs::FileExt;

        let read = self.file.read_at(buffer, self.offset)?;
        self.offset += read as u64;
        Ok(read)
    }
}

/// The running executable, opened once and kept, or why it could not be.
static RUNNING_IMAGE: std::sync::OnceLock<Result<std::fs::File, (std::io::ErrorKind, String)>> =
    std::sync::OnceLock::new();

/// Opens the image of the running executable and keeps the handle, so the
/// producer of a build names the program that is running, not whatever a
/// rename has put at its path since (§14.15). The command calls it first;
/// on Linux the procfs link names the running inode at any time, elsewhere
/// the path is read once, here.
pub fn pin_running_executable() {
    let _ = running_image();
}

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

#[cfg(not(target_os = "linux"))]
fn open_running_image() -> std::io::Result<std::fs::File> {
    std::fs::File::open(std::env::current_exe()?)
}

/// Why a cache `resource` cannot be used, for the `--verbose` line (§14.15).
fn unavailable(resource: &str, error: &std::io::Error) -> String {
    format!("{resource} unavailable ({error})")
}

pub(crate) fn entropy(bytes: &mut [u8]) -> std::io::Result<()> {
    getrandom::fill(bytes).map_err(std::io::Error::other)
}

pub(crate) fn temporary_name(
    prefix: &str,
    fill: impl FnOnce(&mut [u8]) -> std::io::Result<()>,
) -> std::io::Result<String> {
    let mut bytes = [0; 16];
    fill(&mut bytes)?;
    Ok(format!("{prefix}-{:032x}", u128::from_le_bytes(bytes)))
}

#[cfg(test)]
mod build_tests;
#[cfg(test)]
mod storage_tests;
#[cfg(test)]
mod tests;
