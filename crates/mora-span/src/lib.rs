//! File ids, spans, line indexes and the base analysis database (§14.2, §14.3).
//!
//! Everything the compiler reports or caches is anchored to a [`Span`]: a
//! [`FileId`] and a byte range in that file. [`LineIndex`] turns byte offsets
//! into the line and column positions people and editors use, in UTF-8 bytes
//! for diagnostics and in UTF-16 code units for the LSP. [`SourceText`] is a
//! file's text checked once, UTF-8 and under 4 GiB (§3.1). [`Db`] is the
//! `salsa` database trait every later crate extends, with the source text and
//! project layout as its inputs.

mod db;
mod file;
mod lines;
mod text;

pub use db::{
    Db, Dependency, Project, ProjectKind, SourceFile, line_index, transitive_dependencies,
};
pub use file::{FileId, Span};
pub use lines::{LineCol, LineIndex, Utf16LineCol, to_text_size};
#[cfg(feature = "test-support")]
pub use text::with_text_limit;
pub use text::{
    BYTE_ORDER_MARK, SourceText, TextError, is_allowed_in_identifier, is_allowed_in_source,
    is_default_ignorable, is_hidden, newline_len, without_bom,
};
pub use text_size::{TextRange, TextSize};
