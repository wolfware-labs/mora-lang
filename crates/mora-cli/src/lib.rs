//! The project commands and output of the `mora` executable (§17.1).

mod commands;

pub use commands::{
    MessageFormat, OutputOptions, ProjectCommand, exit_code_of, report_error, run_project,
};
