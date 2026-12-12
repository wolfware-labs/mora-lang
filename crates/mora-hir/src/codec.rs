//! Bounded wire values and live identities for the checked standard library.

mod ids;
mod locals;
mod ty;
mod wire;

#[cfg(test)]
mod tests;

pub use ids::StdIds;
pub use locals::{LocalDeclaration, local_declarations};
pub use ty::{read_primitive, write_primitive};
pub use wire::{CodecError, Decoder, Encoder};
