//! The project commands and output of the `mora` executable (§17.1).

mod commands;

/// Runs compiler commands with explicit development fixtures.
#[cfg(all(unix, feature = "std-cache-fixture"))]
#[doc(hidden)]
pub mod test_support {
    pub use crate::commands::run_project_with_fixture;
}

pub use commands::{
    MessageFormat, OutputOptions, ProjectCommand, exit_code_of, report_error, run_project,
};
