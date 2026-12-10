//! Framing and authentication of one bounded, owned cache snapshot.

use mora_hir::CodecError;

use super::{Namespace, ProducerId};

const MAGIC: [u8; 8] = *b"MORA-ST\0";
pub(super) const FORMAT_VERSION: u32 = 1;
const HEADER_LEN: usize = 48;
const TAG_LEN: usize = blake3::OUT_LEN;
pub(crate) const MAX_ENTRY: usize = 64 * 1024 * 1024;
pub(super) const MAX_PAYLOAD: usize = MAX_ENTRY - HEADER_LEN - TAG_LEN;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum EntryError {
    Framing,
    Namespace,
    Authentication,
    Payload(CodecError),
}

pub(super) fn namespace(producer: ProducerId, version: u32) -> Namespace {
    let mut input = [0; 36];
    input[..4].copy_from_slice(&version.to_le_bytes());
    input[4..].copy_from_slice(&producer.0);
    let digest = blake3::derive_key("Mora checked standard library cache namespace", &input);
    Namespace(blake3::Hash::from_bytes(digest))
}

pub(super) fn write_entry(
    producer: ProducerId,
    key: &[u8; blake3::KEY_LEN],
    payload: &[u8],
) -> Result<Vec<u8>, EntryError> {
    if payload.len() > MAX_PAYLOAD {
        return Err(EntryError::Framing);
    }
    let length = u32::try_from(payload.len()).map_err(|_| EntryError::Framing)?;
    let mut buffer = Vec::with_capacity(HEADER_LEN + payload.len() + TAG_LEN);
    buffer.extend_from_slice(&MAGIC);
    buffer.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    buffer.extend_from_slice(&producer.0);
    buffer.extend_from_slice(&length.to_le_bytes());
    buffer.extend_from_slice(payload);
    let tag = blake3::keyed_hash(key, &buffer);
    buffer.extend_from_slice(tag.as_bytes());
    Ok(buffer)
}

pub(super) fn read_entry<T>(
    producer: ProducerId,
    key: &[u8; blake3::KEY_LEN],
    buffer: Vec<u8>,
    decode: impl FnOnce(&[u8]) -> Result<T, CodecError>,
) -> Result<T, EntryError> {
    if !(HEADER_LEN + TAG_LEN..=MAX_ENTRY).contains(&buffer.len()) {
        return Err(EntryError::Framing);
    }
    let (message, tag) = buffer.split_at(buffer.len() - TAG_LEN);
    let (header, payload) = message.split_at(HEADER_LEN);
    if header[..8] != MAGIC {
        return Err(EntryError::Framing);
    }
    if header[8..12] != FORMAT_VERSION.to_le_bytes() || header[12..44] != producer.0 {
        return Err(EntryError::Namespace);
    }
    let length = u32::try_from(payload.len()).map_err(|_| EntryError::Framing)?;
    if header[44..48] != length.to_le_bytes() {
        return Err(EntryError::Framing);
    }
    let tag = blake3::Hash::from_slice(tag).map_err(|_| EntryError::Framing)?;
    if blake3::keyed_hash(key, message) != tag {
        return Err(EntryError::Authentication);
    }
    decode(payload).map_err(EntryError::Payload)
}

#[cfg(test)]
mod tests;
