//! The embedded standard library build cache.

mod envelope;
#[cfg(unix)]
pub(crate) use envelope::MAX_ENTRY;
#[cfg(unix)]
mod key;
#[cfg(all(test, windows))]
#[path = "cache/key/windows.rs"]
mod windows_key;

#[cfg(all(test, unix))]
mod storage_tests;

/// Identifies the compiler that produced an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProducerId([u8; 32]);

/// The cache directory identity derived from the producer and wire format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Namespace(blake3::Hash);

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

#[cfg(test)]
mod tests;
