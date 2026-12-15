use serde::{Deserialize, Serialize};

use crate::render::is_hidden;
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
}

/// Checks a single edit against the original text of its file.
///
/// # Errors
///
/// Returns the first problem with the range or the replacement.
pub fn check_edit(text: &str, edit: &TextEdit) -> Result<(), EditProblem> {
    let range = edit.span.range;
    let end = usize::from(range.end());
    if end > text.len() {
        return Err(EditProblem::OutOfBounds);
    }
    if !text.is_char_boundary(range.start().into()) || !text.is_char_boundary(end) {
        return Err(EditProblem::SplitCharacter);
    }
    for c in edit.replacement.chars() {
        if is_hidden(c) && !matches!(c, '\t' | '\n' | '\r' | '\u{200c}' | '\u{200d}') {
            return Err(EditProblem::InvalidCharacter(c));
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
    fn replacements_allow_line_breaks_tabs_and_joiners() {
        let insert = |c| {
            check_edit(
                "",
                &TextEdit::insert(FileId::new(0), 0.into(), format!("x{c}y")),
            )
        };
        for c in ['é', '\t', '\n', '\r', '\u{200c}', '\u{200d}'] {
            assert_eq!(insert(c), Ok(()), "{c:?}");
        }
        for c in [
            '\x1b', '\u{85}', '\u{202e}', '\u{2028}', '\u{2029}', '\u{feff}',
        ] {
            assert_eq!(insert(c), Err(EditProblem::InvalidCharacter(c)));
        }
    }
}
