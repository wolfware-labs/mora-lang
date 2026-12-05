//! The language server, on the shared analysis database (§17.8).
//!
//! [`document_text`] checks the text of each document the editor opens or
//! changes, and of each file the server reads, the way the driver checks a
//! source file (§3.1).

mod document;

pub use document::document_text;
