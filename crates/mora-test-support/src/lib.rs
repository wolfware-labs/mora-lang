//! Helpers the crates' tests share: scratch folders, the development toolchain, child test processes.
//!
//! Tests only: a crate takes this one as a dev-dependency, and the test kit
//! as a dependency (`cargo xtask layers`). It depends on no workspace crate,
//! so that every crate, the runtime's included, can use it.

mod child;
mod scratch;
mod toolchain;

pub use child::{child_test, only_in_child};
pub use scratch::Scratch;
pub use toolchain::{dev_toolchain, dev_toolchain_in, target_dir};
