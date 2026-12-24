use std::borrow::Cow;
use std::ops::Range;

use annotate_snippets::{AnnotationKind, Group, Level, Patch, Renderer, Snippet};
use mora_span::{FileId, Span, is_hidden, without_bom};

use crate::sources::clamp;
use crate::{Diagnostic, Severity, Sources};

/// Renders a diagnostic in the terminal layout of §17.6, with ANSI colors
/// when `color` is true. The text ends without a newline.
pub fn render(diagnostic: &Diagnostic, sources: &dyn Sources, color: bool) -> String {
    let renderer = if color {
        Renderer::styled()
    } else {
        Renderer::plain()
    };
    let level = match diagnostic.severity {
        Severity::Error => Level::ERROR,
        Severity::Warning => Level::WARNING,
    };
    let code = diagnostic.code.to_string();

    let mut main = Group::with_title(
        level
            .primary_title(terminal_text(&diagnostic.message))
            .id(code.as_str()),
    );
    let spans = std::iter::once(&diagnostic.primary)
        .chain(&diagnostic.secondary)
        .map(|label| label.span);
    for file in distinct_files(spans) {
        let labels = std::iter::once((&diagnostic.primary, AnnotationKind::Primary))
            .chain(
                diagnostic
                    .secondary
                    .iter()
                    .map(|l| (l, AnnotationKind::Context)),
            )
            .filter(|(label, _)| label.span.file == file);
        let text = sources.text(file);
        let shown = SnippetText::new(text);
        let annotations: Vec<_> = labels
            .map(|(label, kind)| {
                kind.span(shown.range(clamp(text, label.span)))
                    .label(label.message.as_deref().map(terminal_text))
            })
            .collect();
        main = main.element(
            Snippet::source(shown.text)
                .path(terminal_text(sources.path(file)))
                .annotations(annotations),
        );
    }
    if let Some(note) = &diagnostic.note {
        main = main.element(Level::NOTE.message(escape_terminal(note, |c| c == '\n')));
    }

    let mut report: Vec<Group<'_>> = vec![main];
    for fix in diagnostic
        .fixes
        .iter()
        .filter(|fix| fix.is_displayable(sources))
    {
        let mut group = Group::with_title(Level::HELP.secondary_title(terminal_text(&fix.message)));
        for file in distinct_files(fix.edits.iter().map(|edit| edit.span)) {
            let text = sources.text(file);
            let shown = SnippetText::new(text);
            let patches: Vec<_> = fix
                .edits
                .iter()
                .filter(|edit| edit.span.file == file)
                .map(|edit| {
                    Patch::new(
                        shown.range(edit.span.range.into()),
                        SnippetText::of_replacement(&edit.replacement).text,
                    )
                })
                .collect();
            group = group.element(
                Snippet::source(shown.text)
                    .path(terminal_text(sources.path(file)))
                    .patches(patches),
            );
        }
        report.push(group);
    }
    renderer.render(&report)
}

/// A source text or a fix's replacement as a snippet shows it. A source
/// text loses its leading byte order mark, which is no column and is not
/// shown (§3.1). Each non-ASCII character that [`is_hidden`] holds for
/// becomes U+FFFD. The renderer replaces the ASCII controls and the
/// bidirectional controls itself, the latter with U+FFFD too, but passes the
/// C1 controls and the other format and separator characters through. One
/// character for one keeps the character count the `-->` column is taken from
/// and the width the underlines are laid out by, which an escape several
/// characters long would shift.
///
/// [`SnippetText::range`] maps a range of the original text onto the shown
/// one.
struct SnippetText<'a> {
    text: Cow<'a, str>,
    /// The bytes of the original text before `text` starts: the length of
    /// the byte order mark that was left out, or 0.
    mark: usize,
    /// For each replaced character, in order, its end in the text after the
    /// mark and its end in `text`.
    ends: Vec<(usize, usize)>,
}

impl<'a> SnippetText<'a> {
    /// A source text, without its leading byte order mark.
    fn new(original: &'a str) -> Self {
        let body = without_bom(original);
        Self::replacing_hidden(body, original.len() - body.len())
    }

    /// Show allowed joiners in a replacement as visible characters.
    fn of_replacement(replacement: &'a str) -> Self {
        Self::replacing_hidden(replacement, 0)
    }

    fn replacing_hidden(body: &'a str, mark: usize) -> Self {
        let replaced = |c: char| !c.is_ascii() && is_hidden(c);
        let Some(first) = body.find(replaced) else {
            return Self {
                text: Cow::Borrowed(body),
                mark,
                ends: Vec::new(),
            };
        };
        let mut text = String::with_capacity(body.len());
        text.push_str(&body[..first]);
        let mut ends = Vec::new();
        for (at, c) in body[first..].char_indices() {
            let at = first + at;
            if replaced(c) {
                text.push(char::REPLACEMENT_CHARACTER);
                ends.push((at + c.len_utf8(), text.len()));
            } else {
                text.push(c);
            }
        }
        Self {
            text: Cow::Owned(text),
            mark,
            ends,
        }
    }

    /// `range` of the original text, as a range of the shown text. Both ends
    /// lie on character boundaries of the original, as [`clamp`] leaves them.
    fn range(&self, range: Range<usize>) -> Range<usize> {
        self.offset(range.start)..self.offset(range.end)
    }

    fn offset(&self, offset: usize) -> usize {
        let offset = offset.saturating_sub(self.mark);
        let replaced = self.ends.partition_point(|&(end, _)| end <= offset);
        match replaced.checked_sub(1).and_then(|last| self.ends.get(last)) {
            Some(&(end, shown_end)) => shown_end + (offset - end),
            None => offset,
        }
    }
}

/// The files of `spans`, each once, in the order they first appear. A
/// diagnostic touches a handful of files, so a linear search is enough.
fn distinct_files(spans: impl IntoIterator<Item = Span>) -> Vec<FileId> {
    let mut files = Vec::new();
    for span in spans {
        if !files.contains(&span.file) {
            files.push(span.file);
        }
    }
    files
}

/// Escapes the characters of `text` that a terminal acts on or a reader cannot
/// see, in text shown outside a source snippet: control characters, format
/// characters (zero-width and bidirectional controls among them) and the line
/// and paragraph separators.
pub fn terminal_text(text: &str) -> Cow<'_, str> {
    escape_terminal(text, |_| false)
}

fn escape_terminal(text: &str, preserve: impl Fn(char) -> bool) -> Cow<'_, str> {
    let hidden = |c: char| !preserve(c) && is_hidden(c);
    if !text.contains(hidden) {
        return Cow::Borrowed(text);
    }
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        if !hidden(c) {
            safe.push(c);
        } else if c.is_control() {
            safe.extend(c.escape_debug());
        } else {
            safe.extend(c.escape_unicode());
        }
    }
    Cow::Owned(safe)
}
