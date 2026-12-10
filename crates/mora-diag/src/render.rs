use std::borrow::Cow;

use annotate_snippets::{AnnotationKind, Group, Level, Patch, Renderer, Snippet};
use mora_span::{FileId, Span};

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
        let annotations = labels.map(|(label, kind)| {
            kind.span(clamp(text, label.span))
                .label(label.message.as_deref().map(terminal_text))
        });
        main = main.element(
            Snippet::source(text)
                .path(terminal_text(sources.path(file)))
                .annotations(annotations),
        );
    }
    if let Some(note) = &diagnostic.note {
        main = main.element(Level::NOTE.message(escape_terminal(note, |c| c == '\n')));
    }

    let mut report: Vec<Group<'_>> = vec![main];
    for fix in &diagnostic.fixes {
        let mut group = Group::with_title(Level::HELP.secondary_title(terminal_text(&fix.message)));
        for file in distinct_files(fix.edits.iter().map(|edit| edit.span)) {
            let text = sources.text(file);
            let patches = fix
                .edits
                .iter()
                .filter(|edit| edit.span.file == file)
                .map(|edit| Patch::new(clamp(text, edit.span), edit.replacement.as_str()));
            group = group.element(
                Snippet::source(text)
                    .path(terminal_text(sources.path(file)))
                    .patches(patches),
            );
        }
        report.push(group);
    }
    // The renderer replaces the ASCII controls itself but passes the C1
    // controls and the format and separator characters of source text and
    // replacements through. It writes none of them, and its color codes are
    // ASCII, so escaping every non-ASCII hidden character leaves them intact.
    escape_terminal(&renderer.render(&report), |c| c.is_ascii()).into_owned()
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

/// Whether a terminal acts on `c` or a reader cannot see it: general category
/// Cc, Cf, Zl or Zp.
pub(crate) fn is_hidden(c: char) -> bool {
    c.is_control() || is_format(c) || matches!(c, '\u{2028}' | '\u{2029}')
}

/// General category Cf as of Unicode 16, which this list was checked
/// against. The standard library has no category tables; a later Unicode
/// version that adds a Cf character needs it added here.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{890}'..='\u{891}'
            | '\u{8e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}
