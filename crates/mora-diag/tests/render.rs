// Helpers outside `#[test]` functions are not covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use mora_diag::{
    Code, Diagnostic, Files, Fix, Label, Sources, TextEdit, codes, render, to_json_line,
};
use mora_span::{FileId, Span, TextRange, TextSize};

const POOL: &str = "\
using Std.Collections;

namespace App;
public unique class Connection
{
}

public class ConnectionPool
{
    private _idle: List<Connection> = new();

    public Return(conn: Connection)
    {
        _idle.Add(conn);
    }
}
";

fn span_of(file: FileId, text: &str, needle: &str, nth: usize) -> Span {
    let start = text.match_indices(needle).nth(nth).unwrap().0;
    let start = TextSize::try_from(start).unwrap();
    let len = TextSize::try_from(needle.len()).unwrap();
    Span::new(file, TextRange::at(start, len))
}

/// The `MR0310` example of §17.6, built from a file whose lines 12 to 14
/// are the ones the spec shows.
fn mr0310(files: &mut Files) -> Diagnostic {
    let file = files.add("src/Pool.mr", POOL);
    let param = span_of(file, POOL, "conn: Connection", 0);
    let stored = span_of(file, POOL, "conn", 1);
    Diagnostic::error(
        Code::new(310),
        "cannot store `conn` because `Connection` is unique",
        Label::new(
            stored,
            "storing it would leave the caller with a connection it no longer owns",
        ),
    )
    .with_secondary(Label::new(param, "`conn` is only borrowed for this call"))
    .with_fix(Fix::review(
        "take ownership of the parameter",
        vec![TextEdit::insert(file, param.range.start(), "move ")],
    ))
}

/// The first code block of the given language in §17.6.
fn spec_example(language: &str) -> &'static str {
    let spec = include_str!("../../../docs/design/mora.md");
    let section = &spec[spec.find("### 17.6 Diagnostics").unwrap()..];
    let fence = format!("```{language}\n");
    let block = &section[section.find(&fence).unwrap() + fence.len()..];
    &block[..block.find("```").unwrap()]
}

#[test]
fn renders_the_spec_example_byte_for_byte() {
    let mut files = Files::new();
    let diagnostic = mr0310(&mut files);
    let rendered = render(&diagnostic, &files, false);
    assert_eq!(format!("{rendered}\n"), spec_example("text"));
}

#[test]
fn prints_the_spec_json_example() {
    let mut files = Files::new();
    let diagnostic = mr0310(&mut files);
    let line = to_json_line(&diagnostic, &files);
    assert_eq!(format!("{line}\n"), spec_example("json"));
}

#[test]
fn color_adds_escape_codes_only() {
    let mut files = Files::new();
    let diagnostic = mr0310(&mut files);
    let colored = render(&diagnostic, &files, true);
    assert!(colored.contains("\x1b["));
    assert_eq!(strip_sgr(&colored), render(&diagnostic, &files, false));
}

/// Strip only SGR style codes so any other terminal control stays visible to the test.
fn strip_sgr(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b'
            && let Some(params) = chars.as_str().strip_prefix('[')
            && let Some(rest) = params
                .trim_start_matches(|c: char| c.is_ascii_digit() || c == ';')
                .strip_prefix('m')
        {
            chars = rest.chars();
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn warning_with_note_and_a_label_in_another_file() {
    let mut files = Files::new();
    let a = files.add("src/A.mr", "let x = 1;\n");
    let b = files.add("src/B.mr", "let x = 2;\n");
    let diagnostic = Diagnostic::warning(
        Code::new(2001),
        "`x` is declared twice",
        Label::new(span_of(a, "let x = 1;\n", "x", 0), "second declaration"),
    )
    .with_secondary(Label::new(
        span_of(b, "let x = 2;\n", "x", 0),
        "first declared here",
    ))
    .with_note("each file in a project shares one namespace");
    let expected = "\
warning[MR2001]: `x` is declared twice
 --> src/A.mr:1:5
  |
1 | let x = 1;
  |     ^ second declaration
  |
 ::: src/B.mr:1:5
  |
1 | let x = 2;
  |     - first declared here
  |
  = note: each file in a project shares one namespace";
    assert_eq!(render(&diagnostic, &files, false), expected);
}

#[test]
fn columns_count_characters_in_crlf_files() {
    let mut files = Files::new();
    let text = "a\r\nlet é = ;\r\n";
    let file = files.add("src/C.mr", text);
    let diagnostic = Diagnostic::error(
        Code::new(110),
        "expected an expression",
        Label::new(
            span_of(file, text, ";", 0),
            "expression expected before `;`",
        ),
    );
    let expected = "\
error[MR0110]: expected an expression
 --> src/C.mr:2:9
  |
2 | let é = ;
  |         ^ expression expected before `;`";
    assert_eq!(render(&diagnostic, &files, false), expected);
}

#[test]
fn spans_out_of_range_or_inside_a_character_do_not_panic() {
    let mut files = Files::new();
    let text = "let é = 1;";
    let file = files.add("src/D.mr", text);
    let span = |start: u32, end: u32| Span::new(file, TextRange::new(start.into(), end.into()));
    for (start, end) in [(5, 6), (6, 6), (5, 100), (100, 200), (0, u32::MAX)] {
        let diagnostic = Diagnostic::error(
            Code::new(9000),
            "bad span",
            Label::new(span(start, end), "here"),
        )
        .with_fix(Fix::review(
            "replace it",
            vec![TextEdit::replace(span(start, end), "x")],
        ));
        let rendered = render(&diagnostic, &files, false);
        assert!(
            rendered.starts_with("error[MR9000]: bad span"),
            "{rendered}"
        );
    }
}

#[test]
fn unknown_file_renders_the_header() {
    let files = Files::new();
    let span = Span::new(FileId::new(7), TextRange::new(3.into(), 5.into()));
    let diagnostic = Diagnostic::error(Code::new(9001), "lost file", Label::unlabeled(span));
    let rendered = render(&diagnostic, &files, false);
    assert!(
        rendered.starts_with("error[MR9001]: lost file"),
        "{rendered}"
    );
}

#[test]
fn an_unknown_file_has_a_placeholder_path_no_text_and_no_lines() {
    let files = Files::new();
    let unknown = FileId::new(7);
    assert_eq!(files.path(unknown), "<unknown>");
    assert_eq!(files.text(unknown), "");
    assert!(files.line_index(unknown).is_empty());
}

#[test]
fn a_text_too_large_to_index_shows_its_path_and_no_source_line() {
    let mut files = Files::new();
    let file = mora_span::with_text_limit(3, || files.add("src/Huge.mr", "let x = 1;\n"));
    let start = Span::new(file, TextRange::empty(0.into()));
    let diagnostic = Diagnostic::error(Code::new(3), "too large", Label::unlabeled(start));

    let rendered = render(&diagnostic, &files, false);
    assert!(rendered.contains("--> src/Huge.mr"), "{rendered}");
    assert!(!rendered.contains("let x"), "{rendered}");

    let line = to_json_line(&diagnostic, &files);
    assert!(line.contains(r#""file":"src/Huge.mr""#), "{line}");
    assert!(!line.contains("let x"), "{line}");
}

/// Characters a terminal or a reader of the output would take as layout or
/// would not show: a line separator and a zero-width space.
const HIDDEN: [char; 2] = ['\u{2028}', '\u{200b}'];

fn hidden_text_diagnostic(files: &mut Files) -> Diagnostic {
    let file = files.add("src/B\u{2028}x\u{200b}.mr", "let a = 1;\n");
    let span = span_of(file, "let a = 1;\n", "a", 0);
    Diagnostic::error(
        Code::new(201),
        "no `m\u{2028}y\u{200b}` here",
        Label::new(span, "label\u{2028}\u{200b}"),
    )
    .with_note("note\u{2028}\u{200b}")
    .with_fix(Fix::review(
        "fix\u{2028}\u{200b}",
        vec![TextEdit::insert(file, span.range.start(), "x")],
    ))
}

/// Every field `render` prints outside a source line holds characters a
/// terminal acts on or a reader cannot see.
fn hostile_text_diagnostic(files: &mut Files) -> Diagnostic {
    let primary = "let a = 1;\n";
    let secondary = "let b = 2;\n";
    let edited = "let c = 3;\n";
    let a = files.add(
        "src/\u{1b}[31m\u{c9}vil\u{1b}[0m\u{7}\u{2028}\u{200b}.mr",
        primary,
    );
    let b = files.add("lib/\u{1b}]0;pwned\u{7}\r\n\tB.mr", secondary);
    let c = files.add(
        "gen/\u{9b}2J\u{85}\u{7f}\u{202e}\u{2066}\u{2028}\u{2029}\u{200b}\u{200d}\u{feff}C.mr",
        edited,
    );
    Diagnostic::error(
        Code::new(201),
        "cannot use `\u{1b}[2K\u{0}\u{e9}\u{2028}\u{200b}`",
        Label::new(
            span_of(a, primary, "a", 0),
            "label \u{1b}[5m\u{8}\r\n\u{2028}\u{200b}",
        ),
    )
    .with_secondary(Label::new(
        span_of(b, secondary, "b", 0),
        "second \u{1b}[1A\u{1b}[2K\u{2028}\u{200b}",
    ))
    .with_note("line one \u{1b}[8m\nline two\r\u{2029}\u{200b}\u{2028}")
    .with_fix(Fix::review(
        "fix \u{1b}[2J\u{9d}\u{202e}\n\u{2028}\u{200b}",
        vec![
            TextEdit::replace(span_of(a, primary, "1", 0), "2"),
            TextEdit::replace(span_of(c, edited, "3", 0), "4"),
        ],
    ))
}

#[test]
fn a_hostile_path_label_note_and_fix_message_render_escaped() {
    const EXPECTED: &str = r"error[MR0201]: cannot use `\u{1b}[2K\0é\u{2028}\u{200b}`
 --> src/\u{1b}[31mÉvil\u{1b}[0m\u{7}\u{2028}\u{200b}.mr:1:5
  |
1 | let a = 1;
  |     ^ label \u{1b}[5m\u{8}\r\n\u{2028}\u{200b}
  |
 ::: lib/\u{1b}]0;pwned\u{7}\r\n\tB.mr:1:5
  |
1 | let b = 2;
  |     - second \u{1b}[1A\u{1b}[2K\u{2028}\u{200b}
  |
  = note: line one \u{1b}[8m
          line two\r\u{2029}\u{200b}\u{2028}
help: fix \u{1b}[2J\u{9d}\u{202e}\n\u{2028}\u{200b}
  |
1 - let a = 1;
1 + let a = 2;
  |
 --> gen/\u{9b}2J\u{85}\u{7f}\u{202e}\u{2066}\u{2028}\u{2029}\u{200b}\u{200d}\u{feff}C.mr:1:9
  |
1 - let c = 3;
1 + let c = 4;
  |";
    let mut files = Files::new();
    let diagnostic = hostile_text_diagnostic(&mut files);
    assert_eq!(render(&diagnostic, &files, false), EXPECTED);
}

#[test]
fn color_adds_only_style_sequences_to_a_hostile_diagnostic() {
    let mut files = Files::new();
    let diagnostic = hostile_text_diagnostic(&mut files);
    let colored = render(&diagnostic, &files, true);
    assert!(colored.contains("\x1b["));
    let stripped = strip_sgr(&colored);
    let controls: Vec<_> = stripped
        .chars()
        .filter(|&c| c.is_control() && c != '\n')
        .collect();
    assert!(controls.is_empty(), "unexpected controls: {controls:?}");
    assert_eq!(stripped, render(&diagnostic, &files, false));
}

#[test]
fn the_json_line_shows_no_line_separator_zero_width_or_c1_character() {
    let mut files = Files::new();
    let diagnostic = hidden_text_diagnostic(&mut files);
    let line = to_json_line(&diagnostic, &files);
    assert!(!line.contains(HIDDEN), "{line:?}");
    assert!(line.contains("m\\u2028y\\u200b"), "{line}");
    let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(parsed["message"], "no `m\u{2028}y\u{200b}` here");

    let c1 = Diagnostic::error(
        Code::new(201),
        "csi\u{9b}del\u{7f}",
        Label::unlabeled(Span::file_start(diagnostic.primary.span.file)),
    );
    let line = to_json_line(&c1, &files);
    assert!(!line.contains(['\u{9b}', '\u{7f}']), "{line:?}");
    assert!(line.contains("csi\\u009bdel\\u007f"), "{line}");
}

#[test]
fn terminal_text_escapes_every_format_character() {
    use mora_diag::terminal_text;
    for c in [
        '\u{ad}',
        '\u{600}',
        '\u{61c}',
        '\u{200d}',
        '\u{2060}',
        '\u{feff}',
        '\u{e0001}',
        '\u{e0041}',
        '\u{1d173}',
    ] {
        let text = format!("a{c}b");
        let shown = terminal_text(&text);
        assert!(!shown.contains(c), "{c:?}");
        assert!(shown.contains(&format!("\\u{{{:x}}}", c as u32)), "{shown}");
    }
    assert_eq!(
        terminal_text("plain \u{e9}\u{1f600} text"),
        "plain \u{e9}\u{1f600} text"
    );
}

/// Characters a terminal acts on or a reader cannot see that the snippet
/// layout would pass through, including the joiners in the replacement.
const SNIPPET_HIDDEN: [char; 5] = ['\u{9b}', '\u{e0001}', '\u{200b}', '\u{200c}', '\u{200d}'];

/// A diagnostic and a fix on `bad`, in a line where a C1 control, a tag
/// character and a zero-width space come before it (two, four and three
/// bytes long), and a replacement that holds both allowed joiners.
fn hidden_snippet_diagnostic(files: &mut Files) -> Diagnostic {
    let text = "let a\u{9b} = \u{e0001}\u{200b}bad;\n";
    let file = files.add("src/Main.mr", text);
    let span = span_of(file, text, "bad", 0);
    Diagnostic::error(Code::new(201), "no `bad` here", Label::new(span, "here")).with_fix(
        Fix::review(
            "use good",
            vec![TextEdit::replace(span, "g\u{200c}o\u{200d}od")],
        ),
    )
}

#[test]
fn hidden_characters_in_a_snippet_keep_the_underline_and_the_column_in_place() {
    let mut files = Files::new();
    let diagnostic = hidden_snippet_diagnostic(&mut files);
    let expected = "\
error[MR0201]: no `bad` here
 --> src/Main.mr:1:12
  |
1 | let a\u{fffd} = \u{fffd}\u{fffd}bad;
  |            ^^^ here
  |
help: use good
  |
1 - let a\u{fffd} = \u{fffd}\u{fffd}bad;
1 + let a\u{fffd} = \u{fffd}\u{fffd}g\u{fffd}o\u{fffd}od;
  |";
    assert_eq!(render(&diagnostic, &files, false), expected);
}

#[test]
fn source_lines_and_fix_replacements_show_no_hidden_character() {
    let mut files = Files::new();
    let diagnostic = hidden_snippet_diagnostic(&mut files);
    for color in [false, true] {
        let rendered = render(&diagnostic, &files, color);
        assert!(!rendered.contains(SNIPPET_HIDDEN), "{rendered:?}");
        assert!(rendered.contains('\u{fffd}'), "{rendered:?}");
        assert_eq!(rendered.contains("\x1b["), color, "{rendered:?}");
    }
}

/// `SnippetText::new` relies on the renderer to show ASCII controls as pictures.
#[test]
fn source_controls_appear_as_pictures_with_and_without_color() {
    let mut files = Files::new();
    let file = files.add("src/Controls.mr", "a\x1bb\x07c\x7fd\0e\x0cf\rg\n");
    let span = Span::new(file, TextRange::at(TextSize::new(1), TextSize::new(1)));
    let diagnostic = Diagnostic::error(codes::MR0017, "control character", Label::unlabeled(span));
    for color in [false, true] {
        let output = render(&diagnostic, &files, color);
        assert_eq!(output.contains("\x1b["), color, "{output:?}");
        let plain = if color { strip_sgr(&output) } else { output };
        assert!(
            plain.bytes().all(|b| b == b'\n' || !b.is_ascii_control()),
            "{plain:?}"
        );
        assert!(
            plain.lines().any(
                |line| line.contains("a\u{241b}b\u{2407}c\u{2421}d\u{2400}e\u{240c}f\u{240d}g")
            ),
            "{plain:?}"
        );
    }
}

#[test]
fn a_leading_byte_order_mark_is_not_a_column_nor_printed() {
    let mut files = Files::new();
    let text = "\u{FEFF}let x = 1;\n";
    let file = files.add("src/Bom.mr", text);
    let at = span_of(file, text, "x", 0);
    let diagnostic = Diagnostic::warning(Code::new(2001), "`x` is unused", Label::new(at, "here"))
        .with_fix(Fix::review("rename it", vec![TextEdit::replace(at, "y")]));
    let without = {
        let mut files = Files::new();
        let plain = "let x = 1;\n";
        let file = files.add("src/Bom.mr", plain);
        let at = span_of(file, plain, "x", 0);
        let diagnostic =
            Diagnostic::warning(Code::new(2001), "`x` is unused", Label::new(at, "here"))
                .with_fix(Fix::review("rename it", vec![TextEdit::replace(at, "y")]));
        render(&diagnostic, &files, false)
    };
    let rendered = render(&diagnostic, &files, false);
    assert!(rendered.contains("src/Bom.mr:1:5"), "{rendered}");
    assert!(!rendered.contains('\u{FEFF}'), "{rendered:?}");
    assert_eq!(rendered, without);
}

/// After a leading byte order mark, which is left out, a hidden character
/// still keeps the column and the underline in place. A byte order mark
/// in the replacement disqualifies the entire fix.
#[test]
fn a_source_byte_order_mark_is_skipped_and_one_in_a_replacement_omits_the_fix() {
    let mut files = Files::new();
    let text = "\u{FEFF}let a\u{200b} = bad;\n";
    let file = files.add("src/Main.mr", text);
    let span = span_of(file, text, "bad", 0);
    let diagnostic =
        Diagnostic::error(Code::new(201), "no `bad` here", Label::new(span, "here")).with_fix(
            Fix::review("use good", vec![TextEdit::replace(span, "\u{FEFF}good")]),
        );
    let expected = "\
error[MR0201]: no `bad` here
 --> src/Main.mr:1:10
  |
1 | let a\u{fffd} = bad;
  |          ^^^ here";
    assert_eq!(render(&diagnostic, &files, false), expected);
}

/// A hidden character shorter in bytes than U+FFFD (a C1 control is two)
/// moves every offset after it in the shown text; a span starting right after
/// it keeps its column and its underline.
#[test]
fn a_span_right_after_a_shorter_hidden_character_keeps_its_place() {
    let mut files = Files::new();
    let text = "a\u{9b}bad;\n";
    let file = files.add("src/Main.mr", text);
    let span = span_of(file, text, "bad", 0);
    let diagnostic = Diagnostic::error(Code::new(201), "no `bad` here", Label::new(span, "here"));
    let expected = "\
error[MR0201]: no `bad` here
 --> src/Main.mr:1:3
  |
1 | a\u{fffd}bad;
  |   ^^^ here";
    assert_eq!(render(&diagnostic, &files, false), expected);
}
