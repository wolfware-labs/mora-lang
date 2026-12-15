//! The linker driver: finds the bundled or system linker, start files and runtime libraries for a target (§14.14).
//!
//! [`command()`] builds the linker's command line for a [`LinkJob`] from the
//! files of a [`Toolchain`] and the facts of the [`Host`] it runs on, and
//! [`link`] reads those facts from the machine, checks that the linker and
//! every file the line names is a file, and runs it. The toolchain folder holds
//! `ld/` (the linker), `sysroot/<target>/` (start files and system
//! libraries) and `rt/<target>/` (the runtime libraries and
//! [`LIBS_FILE`](mora_target::LIBS_FILE)),
//! as §19.2 lays out `lib/`.

mod command;
mod error;
mod libs;
mod run;
mod toolchain;

pub use command::{LinkCommand, LinkJob, command, dsymutil, toolchain_files};
pub use error::LinkError;
pub use libs::recorded_libs;
pub use run::link;
pub use toolchain::{Host, MacosSdk, Toolchain};
