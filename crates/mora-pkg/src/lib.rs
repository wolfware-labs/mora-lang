//! The `mora.toml` project manifest (§17.2); the lockfile and path dependencies arrive with
//! M3.14.

mod manifest;
mod name;

pub use manifest::{DebugInfo, Manifest, ProfileKeys};
pub use name::is_project_name;
