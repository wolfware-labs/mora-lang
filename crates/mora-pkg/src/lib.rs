//! The `mora.toml` manifest and `mora.lock` lockfile; path dependencies in the MVP (§17.2).

mod manifest;
mod name;

pub use manifest::{DebugInfo, Manifest, ProfileKeys};
pub use name::is_project_name;
