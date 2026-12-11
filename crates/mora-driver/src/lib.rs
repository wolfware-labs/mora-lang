//! Projects, profiles, targets, the build graph and standard library loading (§14.15), and the
//! order of the passes that check and compile a project (§14.1).

mod compile;
mod db;
mod load;
mod stack;

pub use compile::{BuildError, build, check, is_project_name, jit, object, std_dependency};
pub use db::Database;
pub use load::{Loaded, ProjectFile, ProjectInput, load};
pub use stack::{COMPILER_STACK_SIZE, on_compiler_stack};
