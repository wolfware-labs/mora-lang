//! Fixed-width values shared by both layers of the standard library codec.

use std::fmt;
use std::mem::size_of;

const MAX_WORK: usize = 16 * 1024 * 1024;

/// Why a checked standard library payload could not be read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecError {
    Invalid,
    Limit,
}

impl fmt::Display for CodecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Invalid => "invalid standard library payload",
            Self::Limit => "standard library payload exceeds a codec limit",
        })
    }
}

impl std::error::Error for CodecError {}

/// An input bounded by its wire length and aggregate decoded work.
pub struct Decoder<'a> {
    remaining: &'a [u8],
    work: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(bytes: &'a [u8], limit: usize) -> Result<Self, CodecError> {
        if bytes.len() > limit {
            return Err(CodecError::Limit);
        }
        Ok(Self {
            remaining: bytes,
            work: MAX_WORK,
        })
    }

    pub fn finish(self) -> Result<(), CodecError> {
        if self.remaining.is_empty() {
            Ok(())
        } else {
            Err(CodecError::Invalid)
        }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], CodecError> {
        let (bytes, tail) = self
            .remaining
            .split_at_checked(length)
            .ok_or(CodecError::Invalid)?;
        self.remaining = tail;
        Ok(bytes)
    }

    fn number<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        self.take(N)?.try_into().map_err(|_| CodecError::Invalid)
    }

    pub fn byte(&mut self) -> Result<u8, CodecError> {
        self.number().map(u8::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32, CodecError> {
        self.number().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64, CodecError> {
        self.number().map(u64::from_le_bytes)
    }

    pub fn i128(&mut self) -> Result<i128, CodecError> {
        self.number().map(i128::from_le_bytes)
    }

    pub fn index(&mut self) -> Result<usize, CodecError> {
        usize::try_from(self.u32()?).map_err(|_| CodecError::Limit)
    }

    pub fn boolean(&mut self) -> Result<bool, CodecError> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(CodecError::Invalid),
        }
    }

    pub fn optional<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, CodecError>,
    ) -> Result<Option<T>, CodecError> {
        self.boolean()?.then(|| read(self)).transpose()
    }

    pub fn text(&mut self) -> Result<&'a str, CodecError> {
        let length = self.index()?;
        charge(&mut self.work, length, 1)?;
        std::str::from_utf8(self.take(length)?).map_err(|_| CodecError::Invalid)
    }

    /// Checks wire size and work before any caller reserves or loops.
    pub fn count<T>(&mut self, minimum_wire_size: usize) -> Result<usize, CodecError> {
        let count = self.index()?;
        let needed = count
            .checked_mul(minimum_wire_size)
            .ok_or(CodecError::Limit)?;
        if needed > self.remaining.len() {
            return Err(CodecError::Invalid);
        }
        charge(&mut self.work, count, size_of::<T>())?;
        Ok(count)
    }

    pub fn sequence<T>(
        &mut self,
        minimum_wire_size: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, CodecError>,
    ) -> Result<Vec<T>, CodecError> {
        let count = self.count::<T>(minimum_wire_size)?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(count)
            .map_err(|_| CodecError::Limit)?;
        for _ in 0..count {
            values.push(read(self)?);
        }
        Ok(values)
    }
}

/// An output with the same wire and aggregate work limits as the reader.
pub struct Encoder {
    bytes: Vec<u8>,
    limit: usize,
    work: usize,
}

impl Encoder {
    pub fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            work: MAX_WORK,
        }
    }

    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }

    fn append(&mut self, bytes: &[u8]) -> Result<(), CodecError> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(CodecError::Limit);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    pub fn byte(&mut self, value: u8) -> Result<(), CodecError> {
        self.append(&[value])
    }

    pub fn u32(&mut self, value: u32) -> Result<(), CodecError> {
        self.append(&value.to_le_bytes())
    }

    pub fn u64(&mut self, value: u64) -> Result<(), CodecError> {
        self.append(&value.to_le_bytes())
    }

    pub fn i128(&mut self, value: i128) -> Result<(), CodecError> {
        self.append(&value.to_le_bytes())
    }

    pub fn index(&mut self, value: usize) -> Result<(), CodecError> {
        self.u32(u32::try_from(value).map_err(|_| CodecError::Limit)?)
    }

    pub fn boolean(&mut self, value: bool) -> Result<(), CodecError> {
        self.byte(u8::from(value))
    }

    pub fn optional<T>(
        &mut self,
        value: Option<T>,
        write: impl FnOnce(&mut Self, T) -> Result<(), CodecError>,
    ) -> Result<(), CodecError> {
        self.boolean(value.is_some())?;
        if let Some(value) = value {
            write(self, value)?;
        }
        Ok(())
    }

    pub fn text(&mut self, text: &str) -> Result<(), CodecError> {
        charge(&mut self.work, text.len(), 1)?;
        self.index(text.len())?;
        self.append(text.as_bytes())
    }

    pub fn count<T>(&mut self, count: usize) -> Result<(), CodecError> {
        charge(&mut self.work, count, size_of::<T>())?;
        self.index(count)
    }

    pub fn sequence<T>(
        &mut self,
        values: &[T],
        mut write: impl FnMut(&mut Self, &T) -> Result<(), CodecError>,
    ) -> Result<(), CodecError> {
        self.count::<T>(values.len())?;
        for value in values {
            write(self, value)?;
        }
        Ok(())
    }
}

fn charge(work: &mut usize, count: usize, item_size: usize) -> Result<(), CodecError> {
    let cost = count
        .checked_mul(item_size.max(1))
        .ok_or(CodecError::Limit)?;
    *work = work.checked_sub(cost).ok_or(CodecError::Limit)?;
    Ok(())
}
