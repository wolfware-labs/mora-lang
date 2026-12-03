//! The standard library's Mora source from `std/`, embedded in the
//! toolchain, and the project input that compiles it (§14.2, §14.15).

mod embedded;

pub use embedded::{FILES, project, repository_path};
