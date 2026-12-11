//! Projects, profiles, targets, the build graph and standard library loading (§14.15), and the
//! order of the passes that check and compile a project (§14.1).

mod cache;
mod compile;
mod db;
mod fs;
mod layout;
mod load;
mod profile;
mod project_root;
mod session;
mod stack;
#[cfg(unix)]
mod trust;

pub use cache::{CacheReport, pin_running_executable};
pub use compile::{BuildError, build, check, jit, object, std_dependency};
pub use db::Database;
pub use fs::{Discovery, ProjectIoError, discover, parse_manifest, read_manifest};
pub use layout::{Artifact, BuildDir, BuiltProject, Layout};
pub use load::{Loaded, ProjectFile, ProjectInput, load};
pub use profile::{Profile, ProfileName};
pub use project_root::find_project;
pub use session::{BuildReport, DiskBuild, Emit, Session, TargetChoice, check_loaded};
pub use stack::{COMPILER_STACK_SIZE, on_compiler_stack};

/// Build fixtures used to exercise the disk cache in development.
#[cfg(feature = "std-cache-fixture")]
#[doc(hidden)]
pub mod test_support {
    #[cfg(unix)]
    pub use crate::cache::{CacheFixture, StdCacheSample, executable_producer};
}
