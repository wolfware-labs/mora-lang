use mora_diag::{Diagnostic, Files, Label, codes, render};
use mora_span::{Span, TextRange, TextSize};

fn strip_sgr(mut text: &str) -> String {
    let mut plain = String::new();
    while let Some((before, after)) = text.split_once("\x1b[") {
        plain.push_str(before);
        let tail = after.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        let Some(rest) = tail.strip_prefix('m') else {
            panic!("unexpected escape in {text:?}");
        };
        text = rest;
    }
    plain.push_str(text);
    plain
}

#[test]
fn source_controls_appear_as_pictures_with_and_without_color() {
    let mut files = Files::new();
    let file = files.add("src/Controls.mr", "a\x1bb\x07c\x7fd\0e\x0cf\n");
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
            plain.contains("a\u{241b}b\u{2407}c\u{2421}d\u{2400}e\u{240c}f"),
            "{plain:?}"
        );
    }
}
