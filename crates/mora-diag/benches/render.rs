//! Benchmarks of showing diagnostics (§17.6).
//!
//! - `files/add` times `Files::add`, which checks a file's text and builds
//!   its line index, as a tool does once per file it shows.
//! - `order/1000` sorts 1,000 diagnostics across ten files, two per site.
//! - `render/human` times `render` of one diagnostic with a secondary
//!   label, a note and a fix, the terminal layout of §17.6, without color.
//! - `render/refused-fix` times the same report with an invalid replacement.
//! - `render/lone-cr` rejects two edits that together leave a lone CR.
//! - `render/edits` sorts scattered edits and checks them up to the last one.
//! - `json/line` times `to_json_line` of the same diagnostic, one line of
//!   `--message-format json`.
//! - `render/control-chars` and `json/control-chars` time the same two
//!   with a file name and messages that hold control, bidirectional and
//!   zero-width characters, so the escaping of terminal text runs (§17.6).
//! - `render/hidden-source` times `render` of the same diagnostic over a file
//!   whose last lines hold a C1 control and format characters, so the
//!   snippet text is copied with them replaced and the spans are moved onto
//!   the copy (§17.6).
//!
//! The file is about 1,000 lines, the size of a large source file; the
//! diagnostic points near its end. Line lookups use binary search over the
//! indexed line starts.
//!
//! `cargo bench -p mora-diag --bench render`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write;
use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mora_diag::{
    Diagnostic, Files, Fix, Label, TextEdit, codes, render, sort_for_output, to_json_line,
};
use mora_span::{FileId, Span, TextRange, TextSize};

/// About 1,000 lines of declarations, ending with the method the
/// diagnostic points into.
fn text() -> String {
    let mut text = String::new();
    for n in 0..100 {
        writeln!(
            text,
            "/// Café n° {n}.\n\
             public class Store{n} {{\n\
             \x20   private _count: int;\n\
             \n\
             \x20   public Add(x: int): int {{\n\
             \x20       _count = _count + x;\n\
             \x20       return _count;\n\
             \x20   }}\n\
             }}"
        )
        .unwrap();
    }
    text.push_str(
        "public class Pool {\n    public Return(conn: Connection) {\n        _idle.Add(conn);\n    }\n}\n",
    );
    text
}

fn span_of(file: FileId, text: &str, needle: &str) -> Span {
    let start = TextSize::try_from(text.rfind(needle).unwrap()).unwrap();
    let len = TextSize::try_from(needle.len()).unwrap();
    Span::new(file, TextRange::at(start, len))
}

/// An error with a primary and a secondary label, a note and a fix.
fn diagnostic(file: FileId, text: &str) -> Diagnostic {
    let param = span_of(file, text, "conn: Connection");
    let stored = span_of(file, text, "conn);");
    Diagnostic::error(
        codes::MR0310,
        "cannot store `conn` because `Connection` is unique",
        Label::new(stored, "storing it would leave the caller without it"),
    )
    .with_secondary(Label::new(param, "`conn` is only borrowed for this call"))
    .with_note("a unique object has one owner")
    .with_fix(Fix::review(
        "take ownership of the parameter",
        vec![TextEdit::insert(file, param.range.start(), "move ")],
    ))
}

fn files(c: &mut Criterion) {
    let text = text();
    c.bench_function("files/add", |b| {
        b.iter_batched(
            || (Files::new(), text.clone()),
            |(mut files, text)| black_box(files.add("src/Pool.mr", black_box(text))),
            BatchSize::SmallInput,
        );
    });
}

fn ordering(c: &mut Criterion) {
    let mut files = Files::new();
    let ids: Vec<_> = (0..10)
        .map(|n| files.add(format!("src/File{n}.mr"), "x".repeat(100)))
        .collect();
    let diagnostics: Vec<_> = (0..1000u32)
        .rev()
        .map(|i| {
            let file = ids[i as usize % ids.len()];
            let span = Span::new(file, TextRange::empty((i / 20).into()));
            Diagnostic::error(codes::MR0310, format!("error {i}"), Label::unlabeled(span))
        })
        .collect();
    let mut ordered: Vec<_> = diagnostics.iter().collect();
    sort_for_output(&mut ordered, &files);
    assert_eq!(
        ordered[0].primary.span,
        Span::new(ids[0], TextRange::empty(0.into()))
    );
    assert_eq!(
        ordered[999].primary.span,
        Span::new(ids[9], TextRange::empty(49.into()))
    );
    c.bench_function("order/1000", |b| {
        b.iter_batched(
            || diagnostics.iter().collect::<Vec<_>>(),
            |mut ordered| {
                sort_for_output(&mut ordered, &files);
                black_box(ordered)
            },
            BatchSize::SmallInput,
        );
    });
}

fn rendering(c: &mut Criterion) {
    let text = text();
    let mut files = Files::new();
    let file = files.add("src/Pool.mr", text.as_str());
    let diagnostic = diagnostic(file, &text);
    c.bench_function("render/human", |b| {
        b.iter(|| black_box(render(black_box(&diagnostic), &files, false).len()));
    });
    c.bench_function("json/line", |b| {
        b.iter(|| black_box(to_json_line(black_box(&diagnostic), &files).len()));
    });

    let mut lone_cr = diagnostic.clone();
    let lf = span_of(file, &text, "\n");
    lone_cr.fixes[0].edits = vec![
        TextEdit::insert(file, lf.range.start(), "\r"),
        TextEdit::replace(lf, ""),
    ];
    assert!(!render(&lone_cr, &files, false).contains("help:"));
    c.bench_function("render/lone-cr", |b| {
        b.iter(|| black_box(render(black_box(&lone_cr), &files, false).len()));
    });

    for count in [1_000u32, 10_000] {
        let mut many = diagnostic.clone();
        let other = files.add("src/Edits.mr", "x".repeat(count as usize));
        many.fixes[0].edits = (0..count)
            .map(|n| TextEdit::insert(other, (n * 7919 % count).into(), "a"))
            .chain([TextEdit::insert(other, count.into(), "\r")])
            .collect();
        assert!(!render(&many, &files, false).contains("help:"));
        c.bench_function(&format!("render/edits/{count}"), |b| {
            b.iter(|| black_box(render(black_box(&many), &files, false).len()));
        });
    }

    let mut refused = diagnostic;
    refused.fixes[0].edits[0].replacement.push('\u{202e}');
    assert!(!render(&refused, &files, false).contains("help:"));
    c.bench_function("render/refused-fix", |b| {
        b.iter(|| black_box(render(black_box(&refused), &files, false).len()));
    });

    let hidden = files.add(HIDDEN_PATH, text.as_str());
    let diagnostic = hidden_diagnostic(hidden, &text);
    c.bench_function("render/control-chars", |b| {
        b.iter(|| black_box(render(black_box(&diagnostic), &files, false).len()));
    });
    c.bench_function("json/control-chars", |b| {
        b.iter(|| black_box(to_json_line(black_box(&diagnostic), &files).len()));
    });
}

fn rendering_hidden_source(c: &mut Criterion) {
    let text = hidden_source(&text());
    let mut files = Files::new();
    let file = files.add("src/Pool.mr", text.as_str());
    let diagnostic = diagnostic(file, &text);
    c.bench_function("render/hidden-source", |b| {
        b.iter(|| black_box(render(black_box(&diagnostic), &files, false).len()));
    });
}

/// A file name with a bell, a right-to-left override and a zero-width
/// space, which the terminal layout and the JSON line both escape.
const HIDDEN_PATH: &str = "src/\u{7}Po\u{202e}ol\u{200b}.mr";

/// `text` with a C1 control and format characters in the line the diagnostic
/// points at, which the rendered snippet shows as U+FFFD.
fn hidden_source(text: &str) -> String {
    text.replace("_idle.Add(conn);", "\u{200b}_idle.\u{9b}Add(\u{200e}conn);")
}

/// The diagnostic of [`diagnostic`], with hidden characters in its message
/// and its label as well.
fn hidden_diagnostic(file: FileId, text: &str) -> Diagnostic {
    let mut diagnostic = diagnostic(file, text);
    diagnostic.message.push_str(" \u{85}\u{2028}\u{feff}");
    diagnostic.primary.message = Some("stored \u{1b}[2Jhere".to_owned());
    diagnostic
}

/// The diagnostic shows the lines it points at, so the benchmarks measure
/// the full layout and not a file shown without its text.
fn check_generated(_: &mut Criterion) {
    let text = text();
    let mut files = Files::new();
    let file = files.add("src/Pool.mr", text.as_str());
    let rendered = render(&diagnostic(file, &text), &files, false);
    assert!(rendered.contains("_idle.Add(conn);"), "{rendered}");
    assert!(rendered.contains("--> src/Pool.mr:"), "{rendered}");

    let source = hidden_source(&text);
    let file = files.add("src/Pool.mr", source.as_str());
    let rendered = render(&diagnostic(file, &source), &files, false);
    assert!(
        rendered.contains("\u{fffd}_idle.\u{fffd}Add(\u{fffd}conn);"),
        "{rendered}"
    );
    let hidden = files.add(HIDDEN_PATH, text.as_str());
    let diagnostic = hidden_diagnostic(hidden, &text);
    let rendered = render(&diagnostic, &files, false);
    assert!(
        rendered.contains(r"src/\u{7}Po\u{202e}ol\u{200b}.mr"),
        "{rendered}"
    );
    assert!(rendered.contains(r"\u{1b}[2Jhere"), "{rendered}");
    let line = to_json_line(&diagnostic, &files);
    assert!(line.contains(r"Po\u202eol\u200b.mr"), "{line}");
    assert!(line.contains(r"\u0085\u2028\ufeff"), "{line}");
}

criterion_group!(
    benches,
    check_generated,
    files,
    ordering,
    rendering,
    rendering_hidden_source
);
criterion_main!(benches);
