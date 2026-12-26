//! The diagnostic type shared by every crate, the `MR` error-code registry and terminal rendering (§17.6).
//!
//! Every crate reports problems as a [`Diagnostic`]: a [`Code`], a
//! [`Severity`], a one-line message, a primary [`Label`], optional secondary
//! labels, an optional note and zero or more [`Fix`]es. [`render()`] prints one
//! in the terminal layout of §17.6, and [`to_json_line`] prints it for
//! `--message-format json`. Both read file paths and texts through
//! [`Sources`]. Codes come from [`codes`], generated from the
//! [`registry`]. [`expectations`] reads what tests and examples expect the
//! compiler to report or a program to print (§20.1, §20.4).

mod code;
mod diagnostic;
pub mod expectations;
mod fix;
mod json;
mod order;
pub mod registry;
mod render;
mod sources;

pub use code::{Code, ParseCodeError};
pub use diagnostic::{Diagnostic, Fix, Label, Severity, TextEdit};
pub use fix::{Applicability, EditProblem, apply_edits, check_edit, check_edits, sort_edits};
pub use json::{
    JsonDiagnostic, JsonEdit, JsonFix, JsonLabel, JsonSpan, line_column, to_json_line,
    to_json_object,
};
pub use order::sort_for_output;
pub use registry::codes;
pub use render::{render, terminal_text};
pub use sources::{Files, Sources};
