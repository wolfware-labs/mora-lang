use mora_span::{is_allowed_in_source, newline_len};
use serde::{Deserialize, Serialize};

use crate::{Fix, Sources, TextEdit};

/// How much review a suggested fix needs (§17.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Applicability {
    Safe,
    Review,
    Placeholder,
}

/// Why an edit cannot be applied to the source text (§17.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditProblem {
    OutOfBounds,
    SplitCharacter,
    InvalidCharacter(char),
    LoneCarriageReturn,
}

/// Checks a single edit against the original text of its file.
///
/// # Errors
///
/// Returns the first problem with the range, the replacement or a
/// carriage return left without a line feed at either boundary.
pub fn check_edit(text: &str, edit: &TextEdit) -> Result<(), EditProblem> {
    let range = edit.span.range;
    let start = usize::from(range.start());
    let end = usize::from(range.end());
    if end > text.len() {
        return Err(EditProblem::OutOfBounds);
    }
    if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
        return Err(EditProblem::SplitCharacter);
    }
    let preceding_cr = text[..start].ends_with('\r').then_some('\r');
    let mut changed = preceding_cr.into_iter().chain(edit.replacement.chars());
    while let Some(c) = changed.next() {
        if !is_allowed_in_source(c) {
            return Err(EditProblem::InvalidCharacter(c));
        }
        if c == '\r' {
            let rest = changed.clone().chain(text[end..].chars());
            if newline_len(std::iter::once(c).chain(rest)).is_none() {
                return Err(EditProblem::LoneCarriageReturn);
            }
        }
    }
    Ok(())
}

impl Fix {
    pub(crate) fn is_displayable(&self, sources: &dyn Sources) -> bool {
        self.edits
            .iter()
            .all(|edit| check_edit(sources.text(edit.span.file), edit).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mora_span::{FileId, Span, TextRange};

    #[test]
    fn an_edit_needs_two_character_boundaries_in_the_file() {
        let replace = |start: u32, end: u32| {
            let span = Span::new(FileId::new(0), TextRange::new(start.into(), end.into()));
            check_edit("é", &TextEdit::replace(span, ""))
        };
        assert_eq!(replace(0, 2), Ok(()));
        assert_eq!(replace(2, 2), Ok(()));
        assert_eq!(replace(0, 3), Err(EditProblem::OutOfBounds));
        assert_eq!(replace(1, 2), Err(EditProblem::SplitCharacter));
        assert_eq!(replace(0, 1), Err(EditProblem::SplitCharacter));
    }

    #[test]
    fn a_carriage_return_needs_a_line_feed_in_the_edited_text() {
        let replace = |text: &str, start: u32, end: u32, replacement: &str| {
            let span = Span::new(FileId::new(0), TextRange::new(start.into(), end.into()));
            check_edit(text, &TextEdit::replace(span, replacement))
        };
        for (text, start, end, replacement) in [
            ("", 0, 0, "\r"),
            ("x", 0, 0, "a\r"),
            ("", 0, 0, "\r\n\rx"),
            ("\r\n", 1, 2, ""),
            ("\r\nx", 1, 2, "x"),
            ("\r\n", 1, 1, "\r"),
            ("é\r\n", 3, 3, "a"),
        ] {
            assert_eq!(
                replace(text, start, end, replacement),
                Err(EditProblem::LoneCarriageReturn),
                "{text:?} {replacement:?}"
            );
        }
        assert_eq!(replace("", 0, 0, "\r\n"), Ok(()));
        assert_eq!(replace("\n", 0, 0, "\r"), Ok(()));
        assert_eq!(replace("\r\n", 0, 1, "x"), Ok(()));
        assert_eq!(replace("\r\n", 1, 2, "\n"), Ok(()));
        assert_eq!(replace("\r\n\n", 1, 2, ""), Ok(()));
        assert_eq!(replace("\r\n", 1, 1, "\nabc\r"), Ok(()));
        assert_eq!(replace("\rx", 2, 2, "x"), Ok(()));
    }

    #[test]
    fn replacements_allow_line_breaks_tabs_and_joiners() {
        let insert = |c| {
            check_edit(
                "",
                &TextEdit::insert(FileId::new(0), 0.into(), format!("x{c}y")),
            )
        };
        for c in ['é', '\t', '\n', '\u{200c}', '\u{200d}'] {
            assert_eq!(insert(c), Ok(()), "{c:?}");
        }
        for c in [
            '\x1b', '\u{85}', '\u{202e}', '\u{2028}', '\u{2029}', '\u{feff}',
        ] {
            assert_eq!(insert(c), Err(EditProblem::InvalidCharacter(c)));
        }
    }
}
