use std::fmt::Write;
use std::ops::Range;

use mora_span::{FileId, LineIndex, TextSize, is_hidden, to_text_size, without_bom};
use serde::{Deserialize, Serialize};

use crate::sources::clamp;
use crate::{Applicability, Code, Diagnostic, Label, Severity, Sources};

/// A diagnostic as `--message-format json` prints it: one object per line,
/// with every field of §17.6 and spans resolved to paths, lines and columns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonDiagnostic {
    pub schema: String,
    pub code: Code,
    pub severity: Severity,
    pub message: String,
    pub primary: JsonLabel,
    pub secondary: Vec<JsonLabel>,
    pub note: Option<String>,
    pub fixes: Vec<JsonFix>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonLabel {
    pub span: JsonSpan,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonFix {
    pub message: String,
    pub applicability: Applicability,
    pub edits: Vec<JsonEdit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonEdit {
    pub span: JsonSpan,
    pub replacement: String,
}

/// A span with byte offsets for tools that edit text, and one-based lines
/// and columns, counted in characters, as the terminal shows them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonSpan {
    pub file: String,
    pub byte_start: u32,
    pub byte_end: u32,
    pub line_start: u64,
    pub column_start: u64,
    pub line_end: u64,
    pub column_end: u64,
}

impl JsonDiagnostic {
    pub const SCHEMA: &'static str = "mora.diagnostic/1";

    pub fn new(diagnostic: &Diagnostic, sources: &dyn Sources) -> Self {
        let label = |label: &Label| JsonLabel {
            span: JsonSpan::new(
                label.span.file,
                clamp(sources.text(label.span.file), label.span),
                sources,
            ),
            label: label.message.clone(),
        };
        Self {
            schema: Self::SCHEMA.to_owned(),
            code: diagnostic.code,
            severity: diagnostic.severity,
            message: diagnostic.message.clone(),
            primary: label(&diagnostic.primary),
            secondary: diagnostic.secondary.iter().map(label).collect(),
            note: diagnostic.note.clone(),
            fixes: diagnostic
                .fixes
                .iter()
                .filter(|fix| fix.is_displayable(sources))
                .map(|fix| JsonFix {
                    message: fix.message.clone(),
                    applicability: fix.applicability,
                    edits: fix
                        .edits
                        .iter()
                        .map(|edit| JsonEdit {
                            span: JsonSpan::new(edit.span.file, edit.span.range.into(), sources),
                            replacement: edit.replacement.clone(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

impl JsonSpan {
    fn new(file: FileId, range: Range<usize>, sources: &dyn Sources) -> Self {
        let (line_start, column_start) = position(sources, file, range.start);
        let (line_end, column_end) = position(sources, file, range.end);
        Self {
            file: sources.path(file).to_owned(),
            byte_start: to_text_size(range.start).into(),
            byte_end: to_text_size(range.end).into(),
            line_start,
            column_start,
            line_end,
            column_end,
        }
    }
}

/// One-based line and character column of a byte offset on a char boundary.
fn position(sources: &dyn Sources, file: FileId, offset: usize) -> (u64, u64) {
    line_column(sources.text(file), sources.line_index(file), offset).unwrap_or((1, 1))
}

/// At the end of the largest file, adding one to a zero-based line or
/// column can give 4294967296 (§3.1).
fn one_based(zero_based: u32) -> u64 {
    u64::from(zero_based) + 1
}

/// The one-based line and the one-based column of a byte offset of `text`,
/// counted in characters as the terminal shows them, without a leading byte
/// order mark (§3.1). `lines` is the line index of `text`.
///
/// Returns `None` for offsets inside a character or past the end of the
/// text. Offsets above `u32::MAX` always return `None` because even the
/// largest text has only `u32::MAX` bytes.
pub fn line_column(text: &str, lines: &LineIndex, offset: usize) -> Option<(u64, u64)> {
    let pos = lines.line_col(TextSize::try_from(offset).ok()?)?;
    let line_start = offset - pos.col as usize;
    // A leading byte order mark is accepted and ignored (§3.1): no column.
    let mark = text.len() - without_bom(text).len();
    let line_start_shown = if line_start == 0 { mark } else { line_start };
    let chars = text
        .get(line_start_shown..offset)
        .map_or(0, |prefix| prefix.chars().count());
    let column = u32::try_from(chars).unwrap_or(u32::MAX);
    Some((one_based(pos.line), one_based(column)))
}

/// One JSON object for `--message-format json`, without a trailing newline.
pub fn to_json_line(diagnostic: &Diagnostic, sources: &dyn Sources) -> String {
    let json = JsonDiagnostic::new(diagnostic, sources);
    // Serializing plain structs of strings and integers cannot fail.
    to_json_object(&json).unwrap_or_default()
}

/// Serializes a toolchain JSON object on one line, escaping hidden characters
/// and leaving the trailing newline to the caller (§17.10).
///
/// # Errors
///
/// Returns the serialization error if the value cannot be encoded as JSON.
pub fn to_json_object<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    serde_json::to_string(value).map(escape_hidden)
}

/// Writes the characters a terminal acts on that serde_json leaves raw (the C1
/// controls, format characters and the line and paragraph separators) as
/// `\u` escapes. Every one of them is inside a string of the line, where the
/// escape reads back as the same character.
fn escape_hidden(line: String) -> String {
    if !line.contains(is_hidden) {
        return line;
    }
    let mut safe = String::with_capacity(line.len());
    let mut units = [0u16; 2];
    for c in line.chars() {
        if is_hidden(c) {
            for unit in c.encode_utf16(&mut units) {
                // Writing to a `String` cannot fail.
                let _ = write!(safe, "\\u{unit:04x}");
            }
        } else {
            safe.push(c);
        }
    }
    safe
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_objects_escape_control_and_format_characters_and_line_separators() {
        let value = serde_json::json!({"text": "\x1b\u{85}\u{202e}\u{2028}"});
        let line = to_json_object(&value).unwrap();
        assert_eq!(line, r#"{"text":"\u001b\u0085\u202e\u2028"}"#);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap(),
            value
        );
    }

    #[test]
    fn columns_count_characters_and_lines_start_at_one() {
        let text = "ab\n\u{e9}\u{1F600}x\n";
        let lines = LineIndex::new(text).unwrap();
        let at = |needle: &str| line_column(text, &lines, text.find(needle).unwrap());
        assert_eq!(line_column(text, &lines, 0), Some((1, 1)));
        assert_eq!(at("b"), Some((1, 2)));
        assert_eq!(at("x"), Some((2, 3)));
        assert_eq!(at("\u{1F600}"), Some((2, 2)));
        assert_eq!(line_column(text, &lines, text.len()), Some((3, 1)));
        assert_eq!(
            line_column("ab", &LineIndex::new("ab").unwrap(), 2),
            Some((1, 3))
        );
        assert_eq!(
            line_column("", &LineIndex::new("").unwrap(), 0),
            Some((1, 1))
        );
        // Inside a character, and past the end.
        assert_eq!(line_column(text, &lines, 4), None);
        assert_eq!(line_column(text, &lines, text.len() + 1), None);
        assert_eq!(line_column(text, &lines, usize::MAX), None);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(line_column(text, &lines, LineIndex::MAX_LEN + 1), None);
    }

    #[test]
    fn one_based_counts_past_32_bits() {
        assert_eq!(one_based(0).to_string(), "1");
        assert_eq!(one_based(u32::MAX).to_string(), "4294967296");
    }
}
