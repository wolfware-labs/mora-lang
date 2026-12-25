// Helpers outside `#[test]` functions are not covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use mora_diag::{
    Code, Diagnostic, Files, Fix, JsonDiagnostic, JsonSpan, Label, Severity, TextEdit, render,
    to_json_line,
};
use mora_span::{Span, TextRange};

fn sample(files: &mut Files) -> Diagnostic {
    let a = files.add("src/A.mr", "let é = x;\r\nlet y = 2;\n");
    let b = files.add("src/B.mr", "let x = 1;\n");
    let span =
        |file, start: u32, end: u32| Span::new(file, TextRange::new(start.into(), end.into()));
    Diagnostic::error(
        Code::new(201),
        "`x` is not in scope",
        Label::new(span(a, 9, 10), "not found"),
    )
    .with_secondary(Label::unlabeled(span(b, 4, 5)))
    .with_note("names from another file need a `using`")
    .with_fix(Fix::review(
        "import it",
        vec![
            TextEdit::insert(a, 0.into(), "using B;\n"),
            TextEdit::replace(span(b, 4, 5), "z"),
        ],
    ))
}

#[test]
fn round_trips_through_serde_json() {
    let mut files = Files::new();
    let line = to_json_line(&sample(&mut files), &files);
    assert!(!line.contains('\n'), "{line}");
    let parsed: JsonDiagnostic = serde_json::from_str(&line).unwrap();
    assert_eq!(
        parsed,
        JsonDiagnostic::new(&sample(&mut Files::new()), &files)
    );
    assert_eq!(serde_json::to_string(&parsed).unwrap(), line);
}

#[test]
fn messages_and_labels_escape_controls_and_round_trip() {
    let mut files = Files::new();
    let mut diagnostic = sample(&mut files);
    diagnostic.message = "error\x1b\u{85}".to_owned();
    diagnostic.primary.message = Some("label\x01\u{9b}".to_owned());
    let line = to_json_line(&diagnostic, &files);
    assert!(line.contains(r"error\u001b\u0085"), "{line:?}");
    assert!(line.contains(r"label\u0001\u009b"), "{line:?}");
    let parsed: JsonDiagnostic = serde_json::from_str(&line).unwrap();
    assert_eq!(parsed.message, diagnostic.message);
    assert_eq!(parsed.primary.label, diagnostic.primary.message);
}

#[test]
fn has_every_field_of_the_spec() {
    let mut files = Files::new();
    let value: serde_json::Value =
        serde_json::from_str(&to_json_line(&sample(&mut files), &files)).unwrap();
    let keys = |v: &serde_json::Value| {
        let mut keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(&value),
        [
            "code",
            "fixes",
            "message",
            "note",
            "primary",
            "schema",
            "secondary",
            "severity"
        ]
    );
    assert_eq!(value["schema"], "mora.diagnostic/1");
    assert_eq!(value["code"], "MR0201");
    assert_eq!(value["severity"], "error");
    assert_eq!(value["note"], "names from another file need a `using`");
    assert_eq!(keys(&value["primary"]), ["label", "span"]);
    assert_eq!(
        keys(&value["primary"]["span"]),
        [
            "byte_end",
            "byte_start",
            "column_end",
            "column_start",
            "file",
            "line_end",
            "line_start"
        ]
    );
    assert_eq!(value["secondary"][0]["label"], serde_json::Value::Null);
    assert_eq!(
        keys(&value["fixes"][0]),
        ["applicability", "edits", "message"]
    );
    assert_eq!(value["fixes"][0]["applicability"], "review");
    assert_eq!(
        keys(&value["fixes"][0]["edits"][1]),
        ["replacement", "span"]
    );
    assert_eq!(value["fixes"][0]["edits"][1]["span"]["file"], "src/B.mr");
}

#[test]
fn each_fix_keeps_its_applicability_in_json() {
    let mut files = Files::new();
    let file = files.add("src/A.mr", "x");
    let span = Span::new(file, TextRange::new(0.into(), 1.into()));
    let edit = || vec![TextEdit::replace(span, "y")];
    let diagnostic = Diagnostic::error(Code::new(201), "unknown name", Label::unlabeled(span))
        .with_fix(Fix::safe("first", edit()))
        .with_fix(Fix::review("second", edit()))
        .with_fix(Fix::placeholder("third", edit()));
    let line = to_json_line(&diagnostic, &files);
    let value: serde_json::Value = serde_json::from_str(&line).unwrap();
    let fixes = value["fixes"].as_array().unwrap();
    assert_eq!(fixes.len(), 3);
    assert_eq!(fixes[0]["applicability"], "safe");
    assert_eq!(fixes[1]["applicability"], "review");
    assert_eq!(fixes[2]["applicability"], "placeholder");
}

#[test]
fn the_schema_comes_first_and_applicability_follows_the_fix_message() {
    let mut files = Files::new();
    let line = to_json_line(&sample(&mut files), &files);
    assert!(
        line.starts_with(r#"{"schema":"mora.diagnostic/1","#),
        "{line}"
    );
    assert!(
        line.contains(r#""message":"import it","applicability":"review","#),
        "{line}"
    );
}

#[test]
fn positions_are_one_based_character_columns() {
    let mut files = Files::new();
    let json = JsonDiagnostic::new(&sample(&mut files), &files);
    // Eight characters but nine bytes precede `x`: column 9, where a byte column would be 10.
    assert_eq!(
        json.primary.span,
        JsonSpan {
            file: "src/A.mr".into(),
            byte_start: 9,
            byte_end: 10,
            line_start: 1,
            column_start: 9,
            line_end: 1,
            column_end: 10,
        }
    );
    assert_eq!(json.severity, Severity::Error);
    assert_eq!(json.fixes[0].edits[0].span.byte_end, 0);
}

#[test]
fn rejects_malformed_codes() {
    let mut files = Files::new();
    let line = to_json_line(&sample(&mut files), &files).replace("MR0201", "MR201");
    assert!(serde_json::from_str::<JsonDiagnostic>(&line).is_err());
}

#[test]
fn either_output_omits_a_whole_fix_when_one_edit_is_invalid() {
    let mut files = Files::new();
    let file = files.add("src/C.mr", "é\n");
    let label = Span::new(file, TextRange::new(1.into(), 50.into()));
    let insert = |at: u32, text: &str| TextEdit::insert(file, at.into(), text);
    for invalid in [
        insert(4, "past the end"),
        insert(1, "inside a character"),
        TextEdit::replace(Span::new(file, TextRange::new(0.into(), 1.into())), "x"),
        insert(0, "\r"),
        insert(0, "\u{202e}"),
        insert(0, "g\u{200e}o\u{2028}od"),
        insert(0, "\u{FEFF}good"),
    ] {
        let diagnostic = Diagnostic::error(Code::new(9000), "bad", Label::unlabeled(label))
            .with_fix(Fix::review("omit this", vec![insert(0, "a"), invalid]))
            .with_fix(Fix::review("keep this", vec![insert(3, "b")]));
        let json = JsonDiagnostic::new(&diagnostic, &files);
        assert_eq!(json.primary.span.byte_start, 0);
        assert_eq!(json.primary.span.byte_end, 3);
        assert_eq!(json.fixes.len(), 1);
        assert_eq!(json.fixes[0].message, "keep this");
        let shown = render(&diagnostic, &files, false);
        assert!(shown.contains("error[MR9000]: bad"), "{shown}");
        assert!(shown.contains("help: keep this"), "{shown}");
        assert!(!shown.contains("omit this"), "{shown}");
    }
}

#[test]
fn either_output_omits_a_composed_fix_with_a_lone_cr_or_an_overlap() {
    let mut files = Files::new();
    let file = files.add("src/C.mr", "x\ny");
    let span = Span::new(file, TextRange::new(1.into(), 2.into()));
    let cr = || TextEdit::insert(file, 1.into(), "\r");
    let lf = |text| TextEdit::replace(span, text);
    let diagnostic = Diagnostic::error(Code::new(9000), "bad", Label::unlabeled(span))
        .with_fix(Fix::review("lone CR", vec![cr(), lf("")]))
        .with_fix(Fix::review("overlap", vec![lf("a"), lf("b")]))
        .with_fix(Fix::review("keep the pair", vec![cr(), lf("\n")]));
    let json = JsonDiagnostic::new(&diagnostic, &files);
    assert_eq!(json.fixes.len(), 1);
    assert_eq!(json.fixes[0].message, "keep the pair");
    assert_eq!(json.fixes[0].edits.len(), 2);
    let shown = render(&diagnostic, &files, false);
    assert!(shown.contains("error[MR9000]: bad"), "{shown}");
    assert!(shown.contains("help: keep the pair"), "{shown}");
    assert!(!shown.contains("lone CR"), "{shown}");
    assert!(!shown.contains("overlap"), "{shown}");
}

#[test]
fn bad_spans_are_clamped_onto_the_text() {
    let mut files = Files::new();
    let file = files.add("src/C.mr", "é\n");
    let span = Span::new(file, TextRange::new(1.into(), 50.into()));
    let json = JsonDiagnostic::new(
        &Diagnostic::error(Code::new(9000), "bad", Label::unlabeled(span)),
        &files,
    );
    let s = json.primary.span;
    assert_eq!((s.byte_start, s.byte_end), (0, 3));
    assert_eq!(
        (s.line_start, s.column_start, s.line_end, s.column_end),
        (1, 1, 2, 1)
    );
}

#[test]
fn wide_characters_give_the_same_column_as_the_terminal_header() {
    // `日` and `本` are two columns wide on screen but count as one each.
    let mut files = Files::new();
    let text = "let 日本 = x;";
    let file = files.add("src/W.mr", text);
    let start = u32::try_from(text.find('x').unwrap()).unwrap();
    let span = Span::new(file, TextRange::new(start.into(), (start + 1).into()));
    let diagnostic = Diagnostic::error(Code::new(201), "not in scope", Label::unlabeled(span));
    let json = JsonDiagnostic::new(&diagnostic, &files);
    assert_eq!(
        (json.primary.span.line_start, json.primary.span.column_start),
        (1, 10)
    );
    assert!(render(&diagnostic, &files, false).contains("--> src/W.mr:1:10\n"));
}

#[test]
fn a_leading_byte_order_mark_is_not_a_column() {
    let mut files = Files::new();
    let file = files.add("src/Bom.mr", "\u{FEFF}let x = 1;\nlet y = 2;\n");
    // `x` is at byte 7 (after the three bytes of the mark) and `y` at byte 18.
    let span = |start: u32| Span::new(file, TextRange::new(start.into(), (start + 1).into()));
    let diagnostic = Diagnostic::error(
        Code::new(201),
        "`x` is not in scope",
        Label::new(span(7), "here"),
    )
    .with_secondary(Label::unlabeled(span(18)));
    let json = JsonDiagnostic::new(&diagnostic, &files);
    assert_eq!(
        (json.primary.span.line_start, json.primary.span.column_start),
        (1, 5)
    );
    // Later lines are not shifted.
    let second = &json.secondary[0].span;
    assert_eq!((second.line_start, second.column_start), (2, 5));
}

#[test]
fn a_span_past_32_bit_lines_reads_back() {
    let json = r#"{
        "file": "src/A.mr",
        "byte_start": 4294967295,
        "byte_end": 4294967295,
        "line_start": 4294967296,
        "column_start": 4294967296,
        "line_end": 4294967296,
        "column_end": 4294967296
    }"#;
    let span: JsonSpan = serde_json::from_str(json).unwrap();
    assert_eq!(span.line_start.to_string(), "4294967296");
    assert_eq!(span.column_end.to_string(), "4294967296");
    let encoded = serde_json::to_string(&span).unwrap();
    assert_eq!(serde_json::from_str::<JsonSpan>(&encoded).unwrap(), span);
}
