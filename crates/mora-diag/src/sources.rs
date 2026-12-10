use std::ops::Range;
use std::sync::OnceLock;

use mora_span::{FileId, LineIndex, SourceText, Span};

/// The file paths and texts that diagnostics point into. The driver and the
/// LSP implement it over the analysis database; [`Files`] is a standalone
/// implementation for tools and tests.
pub trait Sources {
    /// The path shown after `-->`. An unknown file should give a placeholder
    /// such as `<unknown>`, not panic: rendering must never fail.
    fn path(&self, file: FileId) -> &str;
    /// The text of the file, or `""` for an unknown file.
    fn text(&self, file: FileId) -> &str;
    fn line_index(&self, file: FileId) -> &LineIndex;
}

/// Files kept in memory, with ids assigned in the order they are added.
#[derive(Default, Debug)]
pub struct Files {
    files: Vec<File>,
}

/// One file of [`Files`] and its line index, built once when it is added.
#[derive(Debug)]
struct File {
    path: String,
    text: String,
    lines: LineIndex,
}

impl Files {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file. A text of 4 GiB or more, which no line index can cover,
    /// is kept as an empty text, so its diagnostics show the path and no
    /// source line (§3.1).
    ///
    /// # Panics
    ///
    /// Panics after `u32::MAX` files.
    pub fn add(&mut self, path: impl Into<String>, text: impl Into<String>) -> FileId {
        let Ok(raw) = u32::try_from(self.files.len()) else {
            panic!("too many files");
        };
        let text = text.into();
        let (text, lines) = match LineIndex::new(&text) {
            Ok(lines) => (text, lines),
            Err(_) => (String::new(), LineIndex::of(&SourceText::default())),
        };
        self.files.push(File {
            path: path.into(),
            text,
            lines,
        });
        FileId::new(raw)
    }

    fn get(&self, file: FileId) -> Option<&File> {
        self.files.get(file.raw() as usize)
    }
}

impl Sources for Files {
    fn path(&self, file: FileId) -> &str {
        self.get(file).map_or("<unknown>", |file| &file.path)
    }

    fn text(&self, file: FileId) -> &str {
        self.get(file).map_or("", |file| &file.text)
    }

    fn line_index(&self, file: FileId) -> &LineIndex {
        static EMPTY: OnceLock<LineIndex> = OnceLock::new();
        self.get(file).map_or_else(
            || EMPTY.get_or_init(|| LineIndex::of(&SourceText::default())),
            |file| &file.lines,
        )
    }
}

/// The byte range of `span` moved onto character boundaries inside `text`.
///
/// A span from a buggy pass may run past the end of the text or split a
/// character; the renderer would panic on it. Clamping keeps the report
/// readable and points as close as possible to where the span meant.
pub(crate) fn clamp(text: &str, span: Span) -> Range<usize> {
    let end = text.floor_char_boundary(span.range.end().into());
    let start = text.floor_char_boundary(span.range.start().into()).min(end);
    start..end
}

/// `text` without a leading byte order mark, which §3.1 accepts and ignores,
/// and the byte length of what was left out. The mark is no column and is not
/// shown in a source line.
pub(crate) fn without_bom(text: &str) -> (&str, usize) {
    text.strip_prefix('\u{FEFF}')
        .map_or((text, 0), |rest| (rest, text.len() - rest.len()))
}

/// [`clamp`], moved onto the text without its leading byte order mark
/// ([`without_bom`]): `left_out` is the length of the mark.
pub(crate) fn clamp_shown(text: &str, span: Span, left_out: usize) -> Range<usize> {
    let range = clamp(text, span);
    range.start.saturating_sub(left_out)..range.end.saturating_sub(left_out)
}
