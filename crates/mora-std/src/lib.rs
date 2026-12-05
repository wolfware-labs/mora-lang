//! The standard library's Mora source from `std/`, embedded in the
//! toolchain, the project input that compiles it, and a storage where it is
//! loaded once for every database of a process (§14.2, §14.15).

mod embedded;
mod shared;

pub use embedded::{FILES, project, repository_path};
pub use shared::SharedStd;
