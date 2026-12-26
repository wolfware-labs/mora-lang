use mora_span::{LineIndex, is_allowed_in_source, newline_len};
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
    OverlappingRanges,
    InvalidCharacter(char),
    LoneCarriageReturn,
    TooLarge,
}

/// Checks a single edit against the original text of its file.
///
/// # Errors
///
/// Returns the first problem with the range, the replacement or a
/// carriage return left without a line feed at either boundary.
pub fn check_edit(text: &str, edit: &TextEdit) -> Result<(), EditProblem> {
    check_edits(text, &[edit])
}

/// Sorts edits by file, start and end, keeping insertions at the same
/// offset in their given order (§17.6).
pub fn sort_edits(edits: &mut [&TextEdit]) {
    edits.sort_by_key(|edit| {
        let span = edit.span;
        (span.file, span.range.start(), span.range.end())
    });
}

/// Checks one file in range order. Touching replacements form one stream
/// even when a deletion puts two distant characters next to each other.
///
/// # Errors
///
/// Returns the same range, ordering, replacement and size errors as [`apply_edits`].
pub fn check_edits(text: &str, edits: &[&TextEdit]) -> Result<(), EditProblem> {
    check_edits_within(text, edits, LineIndex::MAX_LEN).map(|_| ())
}

fn check_edits_within(text: &str, edits: &[&TextEdit], limit: usize) -> Result<usize, EditProblem> {
    let mut len = 0usize;
    let mut previous_end = 0;
    for edit in edits {
        let range = edit.span.range;
        let start = usize::from(range.start());
        let end = usize::from(range.end());
        if end > text.len() {
            return Err(EditProblem::OutOfBounds);
        }
        if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return Err(EditProblem::SplitCharacter);
        }
        if start < previous_end {
            return Err(EditProblem::OverlappingRanges);
        }
        len = len
            .checked_add(start - previous_end)
            .and_then(|n| n.checked_add(edit.replacement.len()))
            .ok_or(EditProblem::TooLarge)?;
        previous_end = end;
    }
    for run in edits.chunk_by(|a, b| a.span.range.end() == b.span.range.start()) {
        let start = usize::from(run[0].span.range.start());
        let end = usize::from(run[run.len() - 1].span.range.end());
        let preceding_cr = text[..start].ends_with('\r').then_some('\r');
        let replacements = run.iter().flat_map(|edit| edit.replacement.chars());
        let mut changed = preceding_cr.into_iter().chain(replacements).peekable();
        while let Some(c) = changed.next() {
            if !is_allowed_in_source(c) {
                return Err(EditProblem::InvalidCharacter(c));
            }
            if c == '\r' {
                let next = changed
                    .peek()
                    .copied()
                    .or_else(|| text[end..].chars().next());
                if newline_len(std::iter::once(c).chain(next)).is_none() {
                    return Err(EditProblem::LoneCarriageReturn);
                }
            }
        }
    }
    len.checked_add(text.len() - previous_end)
        .filter(|&n| n <= limit)
        .ok_or(EditProblem::TooLarge)
}

/// Applies one file's edits in order of their original byte ranges (§17.6).
/// The caller sorts the edits with [`sort_edits`] first.
///
/// # Errors
///
/// Returns the first invalid edit, overlap or ordering problem, or
/// [`EditProblem::TooLarge`] if the resulting file would be too large.
pub fn apply_edits(text: &str, edits: &[&TextEdit]) -> Result<String, EditProblem> {
    let len = check_edits_within(text, edits, LineIndex::MAX_LEN)?;
    let mut result = String::with_capacity(len);
    let mut at = 0;
    for edit in edits {
        let range = edit.span.range;
        result.push_str(&text[at..usize::from(range.start())]);
        result.push_str(&edit.replacement);
        at = usize::from(range.end());
    }
    result.push_str(&text[at..]);
    Ok(result)
}

impl Fix {
    pub(crate) fn is_displayable(&self, sources: &dyn Sources) -> bool {
        if let [edit] = &self.edits[..] {
            return check_edit(sources.text(edit.span.file), edit).is_ok();
        }
        let mut edits: Vec<_> = self.edits.iter().collect();
        sort_edits(&mut edits);
        edits
            .chunk_by(|a, b| a.span.file == b.span.file)
            .all(|file| check_edits(sources.text(file[0].span.file), file).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mora_span::{FileId, Span, TextRange};

    fn file_edit(start: u32, end: u32, replacement: &str) -> TextEdit {
        edit(FileId::new(0), start, end, replacement)
    }

    #[test]
    fn sort_edits_orders_files_and_ranges_and_keeps_insertion_order() {
        let other = edit(FileId::new(1), 0, 0, "other");
        let long = file_edit(1, 3, "long");
        let short = file_edit(1, 2, "short");
        let first = file_edit(1, 1, "y");
        let second = file_edit(1, 1, "x");
        let earlier = file_edit(0, 1, "earlier");
        let mut edits = [&other, &long, &first, &earlier, &second, &short];
        sort_edits(&mut edits);
        assert_eq!(edits, [&earlier, &first, &second, &short, &long, &other]);
    }

    #[test]
    fn edits_use_original_byte_offsets_and_keep_the_rest_of_the_file() {
        let text = "\u{feff}aébc\r\n";
        let edits = [
            &file_edit(3, 4, "alpha"),
            &file_edit(6, 7, ""),
            &file_edit(7, 7, "!"),
        ];
        assert_eq!(apply_edits(text, &edits).unwrap(), "\u{feff}alphaé!c\r\n");
        assert_eq!(apply_edits(text, &[]).unwrap(), text);
    }

    #[test]
    fn inserts_can_surround_a_replacement_or_sit_between_two() {
        let edits = [
            &file_edit(0, 0, "["),
            &file_edit(0, 1, "x"),
            &file_edit(1, 1, "]"),
            &file_edit(1, 2, "y"),
        ];
        assert_eq!(apply_edits("ab", &edits).unwrap(), "[x]y");
        let same = [&file_edit(1, 1, "x"), &file_edit(1, 1, "y")];
        assert_eq!(apply_edits("abc", &same).unwrap(), "axybc");
    }

    #[test]
    fn overlapping_or_unsorted_edits_are_refused() {
        for edits in [
            [&file_edit(0, 2, "x"), &file_edit(1, 3, "y")],
            [&file_edit(0, 2, "x"), &file_edit(1, 1, "y")],
            [&file_edit(1, 2, "x"), &file_edit(0, 1, "y")],
            [&file_edit(0, 1, "x"), &file_edit(0, 0, "y")],
        ] {
            assert_eq!(
                apply_edits("abc", &edits),
                Err(EditProblem::OverlappingRanges),
                "{edits:?}"
            );
        }
    }

    #[test]
    fn a_bad_edit_refuses_the_whole_change() {
        for (bad, problem) in [
            (file_edit(0, 4, ""), EditProblem::OutOfBounds),
            (file_edit(1, 2, ""), EditProblem::SplitCharacter),
            (
                file_edit(0, 2, "\u{202e}"),
                EditProblem::InvalidCharacter('\u{202e}'),
            ),
        ] {
            assert_eq!(
                apply_edits("é", &[&file_edit(0, 0, "a"), &bad]),
                Err(problem)
            );
        }
    }

    #[test]
    fn only_the_final_size_in_bytes_counts_toward_the_limit() {
        let edits = [&file_edit(0, 0, "é"), &file_edit(1, 3, "")];
        assert_eq!(
            check_edits_within("abc", &[&file_edit(0, 0, "x")], 3),
            Err(EditProblem::TooLarge)
        );
        assert_eq!(check_edits_within("abc", &edits, 3), Ok(3));
        assert_eq!(
            check_edits_within("abc", &edits, 2),
            Err(EditProblem::TooLarge)
        );
    }

    #[test]
    fn the_size_counts_the_text_between_separated_edits() {
        let text = "abcdef";
        let edits = [&file_edit(1, 2, "X"), &file_edit(4, 5, "Y")];
        assert_eq!(check_edits_within(text, &edits, 6), Ok(6));
        assert_eq!(
            check_edits_within(text, &edits, 5),
            Err(EditProblem::TooLarge)
        );
    }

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

    fn edit(file: FileId, start: u32, end: u32, text: &str) -> TextEdit {
        TextEdit::replace(
            Span::new(file, TextRange::new(start.into(), end.into())),
            text,
        )
    }

    #[test]
    fn a_composed_fix_reports_the_problem_in_the_final_text() {
        let file = FileId::new(0);
        let text = "x\ny";
        let replacement = edit(file, 0, 2, "a");
        for overlap in [
            edit(file, 1, 1, "z"),
            edit(file, 1, 3, ""),
            edit(file, 0, 2, "b"),
        ] {
            assert_eq!(
                check_edits(text, &[&replacement, &overlap]),
                Err(EditProblem::OverlappingRanges)
            );
        }

        let cr = edit(file, 1, 1, "\r");
        assert_eq!(
            check_edits(text, &[&cr, &edit(file, 1, 2, "")]),
            Err(EditProblem::LoneCarriageReturn)
        );
        assert_eq!(check_edits(text, &[&cr, &edit(file, 1, 2, "\n")]), Ok(()));
    }

    #[test]
    fn untouched_text_separates_the_edits_of_a_composed_fix() {
        let mut files = crate::Files::new();
        let file = files.add("A.mr", "x\ny");
        let edits = vec![edit(file, 0, 0, "\r"), edit(file, 2, 3, "\n")];
        assert!(!Fix::review("change", edits).is_displayable(&files));
    }

    #[test]
    fn a_line_feed_can_complete_a_carriage_return_at_end_of_file() {
        let mut files = crate::Files::new();
        let file = files.add("A.mr", "x\r");
        assert!(Fix::review("change", vec![edit(file, 2, 2, "\n")]).is_displayable(&files));
    }

    #[test]
    fn a_composed_fix_checks_the_final_neighbors() {
        let mut files = crate::Files::new();
        let file = files.add("A.mr", "x\nyz\r\n");
        let edit = |start, end, text| edit(file, start, end, text);
        let shown = |edits| Fix::review("change", edits).is_displayable(&files);
        assert!(shown(vec![edit(1, 1, "\r")]));
        assert!(shown(vec![edit(1, 2, "")]));
        assert!(!shown(vec![edit(1, 1, "\r"), edit(1, 2, "")]));
        assert!(shown(vec![edit(1, 2, "\n"), edit(1, 1, "\r")]));
        assert!(shown(vec![
            edit(3, 4, "\n"),
            edit(1, 2, "\r"),
            edit(2, 3, "")
        ]));
        assert!(!shown(vec![
            edit(1, 2, "\r"),
            edit(2, 3, ""),
            edit(3, 4, "x")
        ]));
        assert!(shown(vec![edit(4, 5, ""), edit(5, 6, "z")]));
        assert!(!shown(vec![edit(5, 6, ""), edit(5, 5, "")]));
        assert!(shown(vec![edit(0, 0, "\r"), edit(0, 0, "\n")]));
        assert!(!shown(vec![edit(0, 0, "\n"), edit(0, 0, "\r")]));
        assert!(!shown(vec![edit(0, 1, "\r"), edit(2, 3, "\r")]));
    }

    #[test]
    fn a_composed_fix_refuses_overlaps_only_within_one_file() {
        let mut files = crate::Files::new();
        let a = files.add("A.mr", "xyz");
        let b = files.add("B.mr", "x\ny");
        let shown = |edits| Fix::review("change", edits).is_displayable(&files);
        assert!(!shown(vec![edit(a, 1, 3, ""), edit(a, 0, 2, "")]));
        assert!(!shown(vec![edit(a, 0, 2, ""), edit(a, 1, 1, "z")]));
        assert!(shown(vec![edit(a, 1, 3, ""), edit(b, 0, 2, "")]));
        assert!(shown(vec![edit(b, 1, 1, "\r"), edit(a, 1, 2, "")]));
        assert!(!shown(vec![edit(a, 0, 1, "\r"), edit(b, 1, 2, "\n")]));
        assert!(!shown(vec![
            edit(b, 1, 1, "\r"),
            edit(a, 1, 1, "q"),
            edit(b, 1, 2, ""),
        ]));
        assert!(!shown(vec![
            edit(b, 1, 2, ""),
            edit(a, 1, 2, "x"),
            edit(b, 1, 1, "\r"),
        ]));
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
