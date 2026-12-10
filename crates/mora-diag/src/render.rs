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
                .label(label.message.as_deref())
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
    renderer.render(&report)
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

/// Escapes control characters in text shown outside a source snippet.
pub fn terminal_text(text: &str) -> Cow<'_, str> {
    escape_terminal(text, |_| false)
}

fn escape_terminal(text: &str, preserve: impl Fn(char) -> bool) -> Cow<'_, str> {
    let control = |c: char| {
        !preserve(c)
            && (c.is_control()
                || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    };
    if !text.contains(control) {
        return Cow::Borrowed(text);
    }
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        if control(c) {
            safe.extend(c.escape_debug());
        } else {
            safe.push(c);
        }
    }
    Cow::Owned(safe)
}
