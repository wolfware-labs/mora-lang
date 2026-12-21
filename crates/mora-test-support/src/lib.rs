//! Helpers the crates' tests share: scratch folders, the development
//! toolchain, child test processes, running a script just written, the
//! deliverable ids of the roadmap, the repository root.
//!
//! Tests only: a crate takes this one as a dev-dependency, and the test kit
//! as a dependency (`cargo xtask layers`). It depends on no workspace crate,
//! so that every crate, the runtime's included, can use it.

mod child;
mod random;
mod repo;
mod roadmap;
mod scratch;
#[cfg(unix)]
mod script;
mod toolchain;

pub use child::{assert_child_passes, child_test, only_in_child};
pub use random::Xorshift;
pub use repo::repo_root;
pub use roadmap::{roadmap_ids, workspace_roadmap_ids};
#[cfg(unix)]
pub use scratch::ModeGuard;
pub use scratch::Scratch;
#[cfg(windows)]
pub use scratch::junction;
#[cfg(unix)]
pub use script::{output_of_written_program, write_script};
pub use toolchain::{dev_toolchain, guest_toolchain, toolchain_at};
