use mora_diag::expectations::{MarkdownItem, markdown_items};
use mora_span::TextSize;

use super::*;

/// The kinds and texts of the tokens of `text`, without whitespace.
fn tokens(text: &str) -> Vec<(SyntaxKind, &str)> {
    let lexed = lex(text);
    assert_lossless(text, &lexed);
    lexed
        .tokens
        .iter()
        .filter(|t| t.kind != SyntaxKind::Whitespace)
        .map(|t| (t.kind, &text[t.range]))
        .collect()
}

/// The codes and texts of the errors in `text`.
fn errors(text: &str) -> Vec<(Code, &str)> {
    let lexed = lex(text);
    assert_lossless(text, &lexed);
    lexed
        .errors
        .iter()
        .map(|e| (e.code, &text[e.range]))
        .collect()
}

fn assert_lossless(text: &str, lexed: &Lexed) {
    let mut end = TextSize::new(0);
    for token in &lexed.tokens {
        assert_eq!(
            token.range.start(),
            end,
            "gap or overlap before {token:?} in {text:?}"
        );
        assert!(!token.range.is_empty(), "empty {token:?} in {text:?}");
        end = token.range.end();
    }
    assert_eq!(
        end,
        to_text_size(text.len()),
        "tokens stop early in {text:?}"
    );
}

use SyntaxKind as K;

#[test]
fn every_keyword_and_punctuation_lexes_as_itself() {
    for &kind in SyntaxKind::KEYWORDS.iter().chain(SyntaxKind::PUNCTUATION) {
        let text = kind.text().unwrap();
        assert_eq!(tokens(text), [(kind, text)], "{text}");
        assert!(errors(text).is_empty(), "{text}");
    }
    assert_eq!(SyntaxKind::KEYWORDS.len(), 68);
}

#[test]
fn contextual_keywords_are_identifiers() {
    for &kind in SyntaxKind::CONTEXTUAL_KEYWORDS {
        let word = kind.text().unwrap();
        assert_eq!(tokens(word), [(K::Ident, word)], "{word}");
    }
    for kind in [K::ExtensionKw, K::StoredKw, K::NsKw, K::UsesKw] {
        assert!(SyntaxKind::CONTEXTUAL_KEYWORDS.contains(&kind), "{kind:?}");
        assert!(!SyntaxKind::KEYWORDS.contains(&kind), "{kind:?}");
    }
}

#[test]
fn removed_keywords_are_identifiers() {
    assert_eq!(tokens("namespace"), [(K::Ident, "namespace")]);
    assert_eq!(SyntaxKind::keyword("namespace"), None);
    // D-129: `switch` is an identifier, and `match` is contextual.
    assert_eq!(tokens("switch"), [(K::Ident, "switch")]);
    assert_eq!(SyntaxKind::keyword("switch"), None);
    assert_eq!(tokens("match"), [(K::Ident, "match")]);
    assert!(SyntaxKind::CONTEXTUAL_KEYWORDS.contains(&K::MatchKw));
    assert!(!SyntaxKind::KEYWORDS.contains(&K::MatchKw));
}

#[test]
fn identifiers() {
    assert_eq!(
        tokens("_x9 café 𝑥 _"),
        [
            (K::Ident, "_x9"),
            (K::Ident, "café"),
            (K::Ident, "𝑥"),
            (K::Ident, "_"),
        ]
    );
    // `@` is the attribute sign, never part of a name, so a keyword after
    // it stays a keyword (§3.3).
    assert_eq!(
        tokens("@class @Json"),
        [
            (K::At, "@"),
            (K::ClassKw, "class"),
            (K::At, "@"),
            (K::Ident, "Json")
        ]
    );
    // `é` precomposed and as `e` plus a combining acute accent.
    assert_eq!(tokens("cafe\u{301}"), [(K::Ident, "cafe\u{301}")]);
    assert_eq!(ident_name("cafe\u{301}"), ident_name("caf\u{e9}"));
    assert!(matches!(ident_name("caf\u{e9}"), Cow::Borrowed(_)));
    assert_eq!(ident_name("cafe\u{301}"), "caf\u{e9}");
    assert_eq!(ident_name("_x9"), "_x9");
}

#[test]
fn shift_operators_are_single_greater_thans() {
    assert_eq!(
        tokens("a >>= b >>> c"),
        [
            (K::Ident, "a"),
            (K::Gt, ">"),
            (K::Gt, ">"),
            (K::Eq, "="),
            (K::Ident, "b"),
            (K::Gt, ">"),
            (K::Gt, ">"),
            (K::Gt, ">"),
            (K::Ident, "c"),
        ]
    );
    let lexed = lex("List<List<int>> x");
    let kinds: Vec<_> = lexed.tokens.iter().map(|t| t.kind).collect();
    let first_gt = kinds.iter().position(|&k| k == K::Gt).unwrap();
    assert!(lexed.is_joined(first_gt));
    assert!(!lexed.is_joined(first_gt + 1));
    assert_eq!(
        tokens("x ? [1] : y?.z ?? w")[1..4],
        [(K::Question, "?"), (K::LBracket, "["), (K::IntNumber, "1"),]
    );
}

#[test]
fn numbers() {
    assert_eq!(
        tokens("1 0x4D2 0b1001 10ul 1.5 1e9 1.5e-3f 2d 1..5 1.ToString()"),
        [
            (K::IntNumber, "1"),
            (K::IntNumber, "0x4D2"),
            (K::IntNumber, "0b1001"),
            (K::IntNumber, "10ul"),
            (K::RealNumber, "1.5"),
            (K::RealNumber, "1e9"),
            (K::RealNumber, "1.5e-3f"),
            (K::RealNumber, "2d"),
            (K::IntNumber, "1"),
            (K::DotDot, ".."),
            (K::IntNumber, "5"),
            (K::IntNumber, "1"),
            (K::Dot, "."),
            (K::Ident, "ToString"),
            (K::LParen, "("),
            (K::RParen, ")"),
        ]
    );
    // A real needs a digit after the dot: `1._5` is member access.
    assert_eq!(
        tokens("1._5"),
        [(K::IntNumber, "1"), (K::Dot, "."), (K::Ident, "_5")]
    );
    assert!(errors("1._5").is_empty());
    assert!(errors("`\n  `").is_empty());
    assert_eq!(
        errors("18446744073709551616 1e400 0xZ 1.5m"),
        [
            (codes::MR0010, "18446744073709551616"),
            (codes::MR0010, "1e400"),
            (codes::MR0014, "0xZ"),
            (codes::MR0014, "1.5m"),
        ]
    );
}

#[test]
fn a_carriage_return_before_a_line_feed_is_allowed() {
    for text in [
        "//a\r\nx",
        "\"a\"\r\nx",
        "a\r\nb",
        "/*a\r\nb*/",
        "`\r\n  a\r\n  `",
    ] {
        assert!(errors(text).is_empty(), "{text:?}");
    }
    assert_eq!(errors("$\"{x:a\r\nx"), [(codes::MR0012, "$\"")]);
    for text in ["a\r", "a\r\r\nb"] {
        assert_eq!(error_ranges(text), [(codes::MR0017, 1, 2)], "{text:?}");
    }
}

#[test]
fn a_backslash_before_a_lone_cr_leaves_the_literal_closed() {
    for (text, kind) in [("'\\\r'", K::Char), ("\"\\\rx\"", K::String)] {
        assert_eq!(tokens(text), [(kind, text)]);
        assert_eq!(error_ranges(text), [(codes::MR0017, 2, 3)]);
    }
}

#[test]
fn a_lone_cr_ends_no_comment() {
    let check = |text: &str, comment: &str| {
        let expected: Vec<_> = comment
            .match_indices('\r')
            .map(|(at, _)| (codes::MR0017, at, at + 1))
            .collect();
        assert_eq!(error_ranges(text), expected, "{text:?}");
    };
    for (prefix, kind) in [("//", K::LineComment), ("///", K::DocComment)] {
        for suffix in ["\rx", "a\r"] {
            let text = format!("{prefix}{suffix}");
            check(&text, &text);
            assert_eq!(tokens(&text), [(kind, text.as_str())]);
        }
        for (body, ending) in [("", "\n"), ("", "\r\n"), ("a\r", "\r\n"), ("a\rb\rc", "\n")] {
            let comment = format!("{prefix}{body}");
            let text = format!("{comment}{ending}x");
            check(&text, &comment);
            assert_eq!(
                tokens(&text),
                [
                    (kind, comment.as_str()),
                    (K::Newline, ending),
                    (K::Ident, "x")
                ]
            );
        }
    }
    assert_eq!(error_ranges("////a\rb\nx"), [(codes::MR0017, 5, 6)]);
    assert_eq!(
        tokens("////a\rb\nx"),
        [
            (K::LineComment, "////a\rb"),
            (K::Newline, "\n"),
            (K::Ident, "x")
        ]
    );
    assert_eq!(
        error_ranges("// c\r evil();\nlet x = 1;"),
        [(codes::MR0017, 4, 5)]
    );
    assert_eq!(
        tokens("// c\r evil();\nlet x = 1;")[..3],
        [
            (K::LineComment, "// c\r evil();"),
            (K::Newline, "\n"),
            (K::LetKw, "let")
        ]
    );
}

#[test]
fn a_crlf_ends_a_hole_format_before_its_cr() {
    assert_eq!(
        tokens("$\"{x:a\r\nx")[3..],
        [(K::HoleFormat, ":a"), (K::Newline, "\r\n"), (K::Ident, "x")]
    );
    assert_eq!(tokens("$\"{x:a\rb}\"")[3], (K::HoleFormat, ":a\rb"));
    assert_eq!(error_ranges("$\"{x:a\rb}\""), [(codes::MR0017, 6, 7)]);
}

#[test]
fn a_lone_cr_stays_on_its_line_for_the_lexer_and_the_line_index() {
    use mora_span::{LineCol, LineIndex};

    for (text, kind, body) in [
        ("// a\rb\nx", K::LineComment, "// a\rb"),
        ("\"a\rb\"\nx", K::String, "\"a\rb\""),
        ("$\"a\rb\"\nx", K::InterpText, "a\rb"),
        ("'\r'\nx", K::Char, "'\r'"),
    ] {
        let pieces = tokens(text);
        assert!(pieces.contains(&(kind, body)), "{text:?}");
        assert_eq!(
            pieces[pieces.len() - 2..],
            [(K::Newline, "\n"), (K::Ident, "x")]
        );
        let index = LineIndex::new(text).unwrap();
        assert_eq!(
            index.line_col(to_text_size(text.len() - 1)),
            Some(LineCol { line: 1, col: 0 })
        );
        let at = text.find('\r').unwrap();
        assert_eq!(
            error_ranges(text),
            [(codes::MR0017, at, at + 1)],
            "{text:?}"
        );
    }
}

fn error_ranges(text: &str) -> Vec<(Code, usize, usize)> {
    let lexed = lex(text);
    assert_lossless(text, &lexed);
    let mut ranges: Vec<_> = lexed
        .errors
        .iter()
        .map(|e| {
            (
                e.code,
                usize::from(e.range.start()),
                usize::from(e.range.end()),
            )
        })
        .collect();
    ranges.sort_by_key(|&(code, start, _)| (start, code));
    ranges
}

fn inside_tokens(c: char) -> [(String, K, usize); 8] {
    [
        (format!("//a{c}b"), K::LineComment, 3),
        (format!("///a{c}b"), K::DocComment, 4),
        (format!("/*a{c}b*/"), K::BlockComment, 3),
        (format!("\"a{c}b\""), K::String, 2),
        (format!("'{c}'"), K::Char, 1),
        (format!("`a{c}b`"), K::RawString, 2),
        (format!("$\"a{c}b\""), K::InterpText, 3),
        (format!("$\"{{x:{c}}}\""), K::HoleFormat, 5),
    ]
}

#[test]
fn refused_characters_are_mr0017_in_every_kind_of_token() {
    fn check(error: &SyntaxError, c: char) {
        assert_eq!(
            error.message,
            format!("U+{:04X} is not allowed in source text", u32::from(c))
        );
        let note = error.note.as_deref().unwrap();
        if c == '\r' {
            assert_eq!(
                note,
                "a carriage return may only end a line, right before a line feed; \
                 delete it, or in a string or character literal write it as the escape \\r"
            );
        } else {
            assert_eq!(
                note,
                format!(
                    "control and format characters, and the line and paragraph separators, can \
                     make code read differently from how it compiles; delete the character, \
                     or in a string or character literal write it as the escape {}",
                    c.escape_unicode()
                )
            );
        }
        assert!(!note.contains(c));
    }

    let controls = ('\0'..='\u{8}')
        .chain('\u{b}'..='\u{1f}')
        .chain('\u{7f}'..='\u{9f}');
    let others = [
        '\u{ad}',
        '\u{600}',
        '\u{605}',
        '\u{61c}',
        '\u{180e}',
        '\u{200b}',
        '\u{200e}',
        '\u{200f}',
        '\u{202a}',
        '\u{202b}',
        '\u{202c}',
        '\u{202d}',
        '\u{202e}',
        '\u{2060}',
        '\u{2066}',
        '\u{2067}',
        '\u{2068}',
        '\u{2069}',
        '\u{feff}',
        '\u{110bd}',
        '\u{1343f}',
        '\u{1d173}',
        '\u{e0001}',
        '\u{e007f}',
        '\u{2028}',
        '\u{2029}',
    ];
    for c in controls.chain(others) {
        for (text, kind, start) in inside_tokens(c) {
            assert_eq!(
                error_ranges(&text),
                [(codes::MR0017, start, start + c.len_utf8())],
                "{text:?}"
            );
            let lexed = lex(&text);
            assert!(
                lexed
                    .tokens
                    .iter()
                    .any(|t| t.kind == kind && t.range.contains(to_text_size(start))),
                "{text:?}"
            );
            check(&lexed.errors[0], c);
        }
        let text = format!("a{c}b");
        assert_eq!(
            error_ranges(&text),
            [(codes::MR0017, 1, 1 + c.len_utf8())],
            "{text:?}"
        );
        let kind = if matches!(c, '\u{c}' | '\r') {
            K::Whitespace
        } else {
            K::Unknown
        };
        let lexed = lex(&text);
        check(&lexed.errors[0], c);
        assert_eq!(
            lexed.tokens.iter().map(|t| t.kind).collect::<Vec<_>>(),
            [K::Ident, kind, K::Ident]
        );
    }
}

#[test]
fn allowed_hidden_characters_pass_in_every_kind_of_token() {
    for c in ['\t', '\u{200c}', '\u{200d}'] {
        for (text, kind, _) in inside_tokens(c) {
            assert!(errors(&text).is_empty(), "{text:?}");
            assert!(
                tokens(&text)
                    .iter()
                    .any(|&(k, t)| k == kind && t.contains(c))
            );
        }
    }
    for text in ["/*a\nb*/", "`\n  a\n  `"] {
        assert!(errors(text).is_empty(), "{text:?}");
    }
    let joined = "a\u{200c}b\u{200d}c";
    assert_eq!(tokens(joined), [(K::Ident, joined)]);
    assert!(errors(joined).is_empty());
    let lone = "\u{200d}x";
    assert_eq!(tokens(lone), [(K::Unknown, "\u{200d}"), (K::Ident, "x")]);
    assert_eq!(error_ranges(lone), [(codes::MR0017, 0, 3)]);
    assert!(lex(lone).errors[0].message.contains("cannot start a token"));
}

#[test]
fn unknown_non_ascii_tokens_are_named_by_code_point() {
    for (text, message) in [
        ("\u{200d}", "U+200D cannot start a token"),
        ("\u{200c}", "U+200C cannot start a token"),
        ("\u{a0}", "U+00A0 cannot start a token"),
        ("\u{3000}", "U+3000 cannot start a token"),
        ("\u{fe0f}", "U+FE0F cannot start a token"),
        ("€", "U+20AC cannot start a token"),
        ("\u{2800}", "U+2800 cannot start a token"),
        ("\u{301}", "U+0301 cannot start a token"),
        ("\u{e000}", "U+E000 cannot start a token"),
        ("\u{1d11e}", "U+1D11E cannot start a token"),
    ] {
        let lexed = lex(text);
        let [error] = lexed.errors.as_slice() else {
            panic!("{text:?}: {:?}", lexed.errors);
        };
        assert_eq!(error.code, codes::MR0017);
        assert_eq!(error.message, message, "{text:?}");
    }
}

#[test]
fn the_issue_examples_report_each_refused_character_once() {
    let joined = "let a\u{200d}b = 1;";
    let cases: &[(&str, &[(usize, usize)])] = &[
        ("// \u{202e} } if (admin) {\nlet x = 1;", &[(3, 6)]),
        ("/* \u{202e}\u{2066} */ let x = 1;", &[(3, 6), (6, 9)]),
        (
            "let s = \"\u{202e}\u{2066}user\u{2069}\u{2066}\";",
            &[(9, 12), (12, 15), (19, 22), (22, 25)],
        ),
        (joined, &[]),
        (
            "let s = \"\u{1b}[2J\u{1b}]0;title\u{7}\";",
            &[(9, 10), (13, 14), (22, 23)],
        ),
        (
            "// \u{1b}[2K\u{1b}[1A hidden\nlet x = 1;",
            &[(3, 4), (7, 8)],
        ),
        ("// c\r evil();\nlet x = 1;", &[(4, 5)]),
    ];
    for &(text, ranges) in cases {
        let expected: Vec<_> = ranges.iter().map(|&(a, b)| (codes::MR0017, a, b)).collect();
        assert_eq!(error_ranges(text), expected, "{text:?}");
    }
    assert_eq!(tokens(joined)[1], (K::Ident, &joined[4..9]));
}

#[test]
fn refused_characters_and_structural_errors_are_both_reported() {
    for (text, expected) in [
        ("/*\u{202e}", [(codes::MR0012, 0, 2), (codes::MR0017, 2, 5)]),
        ("\"a\0", [(codes::MR0012, 0, 3), (codes::MR0017, 2, 3)]),
        (
            "'a\u{2028}'",
            [(codes::MR0015, 0, 6), (codes::MR0017, 2, 5)],
        ),
        (
            "\"\\q\u{1b}\"",
            [(codes::MR0013, 1, 3), (codes::MR0017, 3, 4)],
        ),
        (
            "$\"\u{200b}",
            [(codes::MR0012, 0, 2), (codes::MR0017, 2, 5)],
        ),
    ] {
        assert_eq!(error_ranges(text), expected, "{text:?}");
    }
    for (text, start, end) in [
        ("\"a\u{1b}\"u8", 2, 3),
        ("`a\u{200b}`u8", 2, 5),
        ("@JsonName(\"\u{200f}\")", 11, 14),
        ("$\"{a\u{200b}b}\"", 4, 7),
    ] {
        assert_eq!(
            error_ranges(text),
            [(codes::MR0017, start, end)],
            "{text:?}"
        );
    }
}

#[test]
fn escapes_of_refused_characters_are_allowed() {
    for text in [
        r#""\0\a\f\u001B\u{202E}\u{FEFF}""#,
        r"'\u{2066}'",
        r"`\u{202E}`",
    ] {
        assert!(errors(text).is_empty(), "{text:?}");
    }
}

#[test]
fn only_a_byte_order_mark_at_the_start_is_allowed() {
    assert!(errors("\u{feff}x").is_empty());
    assert_eq!(error_ranges("\u{feff}\u{feff}x"), [(codes::MR0017, 3, 6)]);
    assert_eq!(error_ranges("\"\u{feff}\""), [(codes::MR0017, 1, 4)]);
    assert_eq!(error_ranges("a\u{feff}b"), [(codes::MR0017, 1, 4)]);
}

#[test]
fn the_character_error_limit_matches_the_spec() {
    assert_eq!(MAX_CHARACTER_ERRORS, 100, "spec §3.6 and D-178 state 100");
}

#[test]
fn character_errors_stop_at_the_cap_with_a_closing_count() {
    let cap = MAX_CHARACTER_ERRORS;
    let check = |text: &str, extra: usize, first: usize| {
        let lexed = lex(text);
        assert_lossless(text, &lexed);
        assert_eq!(lexed.errors.len(), cap + usize::from(extra > 0));
        assert!(lexed.errors.iter().all(|error| error.code == codes::MR0017));
        assert!(
            lexed.errors[..cap]
                .iter()
                .all(|e| !e.message.contains("more character"))
        );
        if extra > 0 {
            let last = &lexed.errors[cap];
            let noun = if extra == 1 {
                "character"
            } else {
                "characters"
            };
            assert!(last.message.starts_with(&format!("{extra} more {noun} ")));
            assert_eq!(
                last.range,
                TextRange::new(to_text_size(first), to_text_size(first + 1))
            );
            assert_eq!(
                last.note.as_deref(),
                Some(
                    "this file holds more than 100 of them; remove the ones reported above, \
                      or check that this is a source file and not binary data"
                )
            );
        }
        lexed
    };
    for extra in [0, 1, 150] {
        let count = cap + extra;
        check(&format!("//{}", "\x1b".repeat(count)), extra, cap + 2);
        let split = format!("//\x1b\n\"\x1b\"{}", "\x1b".repeat(count - 2));
        check(&split, extra, cap + 5);
        let unknown = check(&"\\".repeat(count), extra, cap);
        assert_eq!(unknown.tokens.len(), count);
        assert!(unknown.tokens.iter().all(|t| t.kind == K::Unknown));
    }
    let mixed = format!("{}//\x1b", "\\".repeat(cap));
    check(&mixed, 1, cap + 2);
}

#[test]
fn comments_and_trivia() {
    let text = "\u{feff}a // line\r\n/// doc\n//// not doc\n/* block\n */b\r c";
    assert_eq!(
        tokens(text),
        [
            (K::Ident, "a"),
            (K::LineComment, "// line"),
            (K::Newline, "\r\n"),
            (K::DocComment, "/// doc"),
            (K::Newline, "\n"),
            (K::LineComment, "//// not doc"),
            (K::Newline, "\n"),
            (K::BlockComment, "/* block\n */"),
            (K::Ident, "b"),
            (K::Ident, "c"),
        ]
    );
    assert_eq!(lex("\u{feff}").tokens[0].kind, K::Whitespace);
    assert_eq!(errors("a\u{feff}b"), [(codes::MR0017, "\u{feff}")]);
    let at = text.rfind('\r').unwrap();
    assert_eq!(error_ranges(text), [(codes::MR0017, at, at + 1)]);
    assert_eq!(lex("\r").tokens[0].kind, K::Whitespace);
    assert_eq!(error_ranges("\r"), [(codes::MR0017, 0, 1)]);
    // Block comments do not nest (§3.2).
    assert_eq!(
        tokens("/* a /* b */ c */"),
        [
            (K::BlockComment, "/* a /* b */"),
            (K::Ident, "c"),
            (K::Star, "*"),
            (K::Slash, "/"),
        ]
    );
    assert_eq!(errors("x /* open"), [(codes::MR0012, "/*")]);
}

#[test]
fn hash_is_a_token_at_the_start_of_a_line() {
    let text = "#region Setup\n  #Log(x)";
    assert_eq!(
        tokens(text),
        [
            (K::Hash, "#"),
            (K::Ident, "region"),
            (K::Ident, "Setup"),
            (K::Newline, "\n"),
            (K::Hash, "#"),
            (K::Ident, "Log"),
            (K::LParen, "("),
            (K::Ident, "x"),
            (K::RParen, ")"),
        ]
    );
}

#[test]
fn characters() {
    assert_eq!(
        tokens(r"'a' '𝄞' '\n' '\u{1F600}' '\''"),
        [
            (K::Char, "'a'"),
            (K::Char, "'𝄞'"),
            (K::Char, r"'\n'"),
            (K::Char, r"'\u{1F600}'"),
            (K::Char, r"'\''"),
        ]
    );
    assert_eq!(
        errors(r"'' 'ab' '\q' 'a"),
        [
            (codes::MR0015, "''"),
            (codes::MR0015, "'ab'"),
            (codes::MR0013, r"\q"),
            (codes::MR0012, "'a"),
        ]
    );
    assert_eq!(tokens("'\n"), [(K::Char, "'"), (K::Newline, "\n")]);
    // A lone carriage return does not end the line (§3.1).
    assert_eq!(
        error_ranges("'a\rb'"),
        [(codes::MR0015, 0, 5), (codes::MR0017, 2, 3)]
    );
    // A quote on the next line does not close the literal.
    for text in ["'ab\n'", "'ab\r\n'"] {
        assert_eq!(
            errors(text),
            [(codes::MR0012, "'a"), (codes::MR0012, "'")],
            "{text:?}"
        );
    }
}

#[test]
fn strings() {
    let text = r#""a\tb" "x"u8 """#;
    assert_eq!(
        tokens(text),
        [
            (K::String, r#""a\tb""#),
            (K::String, r#""x"u8"#),
            (K::String, r#""""#),
        ]
    );
    assert!(errors(text).is_empty());
    assert_eq!(
        tokens(r#""a"u8x"#),
        [(K::String, r#""a""#), (K::Ident, "u8x")]
    );
    assert_eq!(errors("\"open\nx"), [(codes::MR0012, "\"open")]);
    // A backslash before the line break does not carry the string onto the next line.
    assert_eq!(
        tokens("\"a\\\nb\""),
        [
            (K::String, "\"a\\"),
            (K::Newline, "\n"),
            (K::Ident, "b"),
            (K::String, "\""),
        ]
    );
    assert_eq!(
        errors("'\\\n"),
        [(codes::MR0013, "\\"), (codes::MR0012, "'\\")]
    );
    assert_eq!(errors(r#""\z""#), [(codes::MR0013, r"\z")]);
}

#[test]
fn raw_strings() {
    let text = "`C:\\data` `one \"line\"` ``a`b```c`` `\n    a\n      b\n    `u8";
    assert_eq!(
        tokens(text),
        [
            (K::RawString, "`C:\\data`"),
            (K::RawString, "`one \"line\"`"),
            (K::RawString, "``a`b```c``"),
            (K::RawString, "`\n    a\n      b\n    `u8"),
        ]
    );
    assert!(errors(text).is_empty());
    assert_eq!(
        tokens("`a``b` ``"),
        [(K::RawString, "`a``b`"), (K::RawString, "``")]
    );
    assert_eq!(errors("`\n  a\n b\n  `"), [(codes::MR0016, " ")]);
    assert_eq!(errors("`x\n  `"), [(codes::MR0016, "`")]);
    assert_eq!(errors("`\n  x\n  y `"), [(codes::MR0016, "`")]);
    assert_eq!(errors("`\n  x"), [(codes::MR0012, "`\n  x")]);
    assert_eq!(errors("x = ``a`"), [(codes::MR0012, "``a`")]);
    assert!(errors("``\n  ` quoted\n  ``").is_empty());
}

#[test]
fn interpolated_strings() {
    assert_eq!(
        tokens(r#"$"x = {x}, {{y}} {a + b,5:F2}!""#),
        [
            (K::InterpStart, "$\""),
            (K::InterpText, "x = "),
            (K::HoleOpen, "{"),
            (K::Ident, "x"),
            (K::HoleClose, "}"),
            (K::InterpText, ", {{y}} "),
            (K::HoleOpen, "{"),
            (K::Ident, "a"),
            (K::Plus, "+"),
            (K::Ident, "b"),
            (K::Comma, ","),
            (K::IntNumber, "5"),
            (K::HoleFormat, ":F2"),
            (K::HoleClose, "}"),
            (K::InterpText, "!"),
            (K::InterpEnd, "\""),
        ]
    );
    assert_eq!(
        tokens(r#"$`{a}"` $"" $"{x::Y}""#),
        [
            (K::InterpStart, "$`"),
            (K::HoleOpen, "{"),
            (K::Ident, "a"),
            (K::HoleClose, "}"),
            (K::InterpText, "\""),
            (K::InterpEnd, "`"),
            (K::InterpStart, "$\""),
            (K::InterpEnd, "\""),
            (K::InterpStart, "$\""),
            (K::HoleOpen, "{"),
            (K::Ident, "x"),
            (K::HoleFormat, "::Y"),
            (K::HoleClose, "}"),
            (K::InterpEnd, "\""),
        ]
    );
    // A top-level `:` in a hole starts the format; a conditional
    // goes in parentheses.
    assert_eq!(
        tokens(r#"$"{x ? 1 : 2}""#)[4..6],
        [(K::IntNumber, "1"), (K::HoleFormat, ": 2")]
    );
    assert!(tokens(r#"$"{(x ? 1 : 2)}""#).contains(&(K::Colon, ":")));
}

#[test]
fn holes_nest() {
    let text = r#"$"a{f($"b{new[] { 1 }[0]}c", "d")}e""#;
    assert_eq!(
        tokens(text),
        [
            (K::InterpStart, "$\""),
            (K::InterpText, "a"),
            (K::HoleOpen, "{"),
            (K::Ident, "f"),
            (K::LParen, "("),
            (K::InterpStart, "$\""),
            (K::InterpText, "b"),
            (K::HoleOpen, "{"),
            (K::NewKw, "new"),
            (K::LBracket, "["),
            (K::RBracket, "]"),
            (K::LBrace, "{"),
            (K::IntNumber, "1"),
            (K::RBrace, "}"),
            (K::LBracket, "["),
            (K::IntNumber, "0"),
            (K::RBracket, "]"),
            (K::HoleClose, "}"),
            (K::InterpText, "c"),
            (K::InterpEnd, "\""),
            (K::Comma, ","),
            (K::String, "\"d\""),
            (K::RParen, ")"),
            (K::HoleClose, "}"),
            (K::InterpText, "e"),
            (K::InterpEnd, "\""),
        ]
    );
    assert!(errors(text).is_empty());
}

fn lexer_files() -> Vec<(std::path::PathBuf, String)> {
    let root = mora_test_support::repo_root();
    let dirs = ["tests", "std", "crates/mora-syntax/tests", "xtask/fixtures"];
    crate::test_files::mr_files(dirs.map(|d| root.join(d)).to_vec())
}

#[test]
fn a_lexer_past_its_budget_takes_the_rest_into_one_error() {
    let text = "$\"{x} café\"";
    assert!(lex(text).errors.is_empty());
    let stopped = lex_within(text, 2);
    assert_lossless(text, &stopped);
    let rest = TextRange::new(TextSize::new(3), to_text_size(text.len()));
    assert_eq!(stopped.tokens.len(), 3);
    assert_eq!(
        stopped.tokens[2],
        Token {
            kind: K::Unknown,
            range: rest
        }
    );
    assert_eq!(
        stopped.errors,
        [SyntaxError::new(
            codes::MR0110,
            rest,
            "internal error: the lexer stopped making progress here, and the rest of the file is not checked",
        )]
    );
}

#[test]
fn a_lexer_within_its_budget_reports_nothing_more() {
    assert_eq!(step_budget(5), 12);
    let text = "let a = 1;\n";
    let lexed = lex_within(text, step_budget(text.len()));
    assert!(lexed.errors.is_empty());
    assert_lossless(text, &lexed);
}

#[test]
fn metering_preserves_tokens_and_errors() {
    for (path, text) in lexer_files() {
        assert_eq!(lex_counted(&text, None).0, lex(&text), "{}", path.display());
    }
}

fn scan_steps_scale_linearly(make: impl Fn(usize) -> String) {
    let text = make(8);
    let (lexed, mut steps) = lex_counted(&text, None);
    assert_eq!(lexed, lex(&text), "{text:?}");
    // Limit each scan as it runs, including the first large input.
    for n in [32, 128, 512, 2_000, 8_000] {
        assert!(steps > 0, "no scan steps before size {n}");
        steps = lex_counted(&make(n), Some(5 * steps)).1;
    }
}

fn nested_raw(n: usize, newline: &str) -> String {
    format!(
        "{}a{}",
        format!("$`{newline}{{").repeat(n),
        format!("}}{newline}`").repeat(n)
    )
}

fn nested_raw_shared(n: usize) -> String {
    format!(
        "{}a\n{}{}",
        "$`\n{".repeat(n),
        " ".repeat(n),
        "}`".repeat(n)
    )
}

#[test]
fn nested_raw_shared_line() {
    scan_steps_scale_linearly(nested_raw_shared);
}

#[test]
fn plain_brace_runs() {
    for n in 1..=6 {
        let open = "{".repeat(n);
        let close = "}".repeat(n);
        let mut expected = vec![(K::InterpStart, "$\"")];
        let pairs = &open[..n / 2 * 2];
        if !pairs.is_empty() {
            expected.push((K::InterpText, pairs));
        }
        let tail = if n % 2 == 1 {
            expected.extend([(K::HoleOpen, "{"), (K::Ident, "x"), (K::HoleClose, "}")]);
            "x}"
        } else {
            ""
        };
        expected.push((K::InterpEnd, "\""));
        let text = format!("$\"{open}{tail}\"");
        assert_eq!(tokens(&text), expected, "{text}");
        assert!(errors(&text).is_empty(), "{text}");

        let text = format!("$\"{close}\"");
        assert_eq!(
            tokens(&text),
            [
                (K::InterpStart, "$\""),
                (K::InterpText, close.as_str()),
                (K::InterpEnd, "\""),
            ],
            "{text}"
        );
        if n % 2 == 1 {
            assert_eq!(errors(&text), [(codes::MR0016, "}")], "{text}");
            assert_eq!(lex(&text).errors[0].range.start(), to_text_size(n + 1));
        } else {
            assert!(errors(&text).is_empty(), "{text}");
        }
    }
}

#[test]
fn plain_brace_pairs_open() {
    scan_steps_scale_linearly(|n| format!("$\"{}\"", "{{".repeat(n)));
}

#[test]
fn plain_brace_pairs_close() {
    scan_steps_scale_linearly(|n| format!("$\"{}\"", "}}".repeat(n)));
}

#[test]
fn short_closing_brace_tokens() {
    for n in 1..=4 {
        let text = format!("$$$$$`{}{}", "{".repeat(5), "}".repeat(n));
        let mut expected = vec![(K::InterpStart, "$$$$$`"), (K::HoleOpen, "{{{{{")];
        expected.extend(std::iter::repeat_n((K::RBrace, "}"), n));
        assert_eq!(tokens(&text), expected, "{text}");
        assert_eq!(errors(&text), [(codes::MR0012, "$$$$$`")], "{text}");
    }
}

#[test]
fn short_closing_brace_run() {
    scan_steps_scale_linearly(|n| {
        format!("{}`{}{}", "$".repeat(n), "{".repeat(n), "}".repeat(n - 1))
    });
}

#[test]
fn raw_holes() {
    scan_steps_scale_linearly(|n| format!("$`\n{}`", "{a}\n".repeat(n)));
}

#[test]
fn nested_raw_lines() {
    scan_steps_scale_linearly(|n| nested_raw(n, "\n"));
}

#[test]
fn nested_raw_inline() {
    scan_steps_scale_linearly(|n| nested_raw(n, ""));
}

impl Lexer<'_, Unmetered> {
    fn scanned_raw(
        &mut self,
        open: usize,
        delim_len: usize,
        close: usize,
        holes: &[(usize, usize)],
    ) {
        let content_start = open + delim_len;
        let content = &self.text[content_start..close];
        let Some(first_newline) = content.find('\n') else {
            return;
        };
        // Multi-line: the opening line holds nothing but whitespace.
        let first_line = content[..first_newline].trim_end_matches('\r');
        if !first_line.chars().all(char::is_whitespace) {
            self.error(
                codes::MR0016,
                open..content_start,
                "a multi-line raw string starts its content on the line after the opening delimiter",
            );
            return;
        }
        let last_newline = content.rfind('\n').unwrap_or(first_newline);
        let indent = &content[last_newline + 1..];
        if !indent.chars().all(char::is_whitespace) {
            self.error(
                codes::MR0016,
                close..close + delim_len,
                "the closing delimiter of a multi-line raw string goes on its own line",
            );
            return;
        }
        let mut line_start = content_start + first_newline + 1;
        for text in content[first_newline + 1..=last_newline].split_inclusive('\n') {
            let line = text.trim_end_matches(['\n', '\r']);
            let in_hole = holes
                .iter()
                .any(|&(a, b)| a < line_start && line_start <= b);
            if !in_hole && !line.chars().all(char::is_whitespace) && !line.starts_with(indent) {
                self.error(
                    codes::MR0016,
                    line_start..line_start + (line.len() - line.trim_start().len()).max(1),
                    "this line does not start with the indentation of the closing delimiter",
                );
            }
            line_start += text.len();
        }
    }
}

fn compare_raw_errors(text: &str) {
    let mut lexer = lex_all(text, &UNMETERED, None);
    let lexed = std::mem::take(&mut lexer.out);
    let mut strings = Vec::new();
    let mut holes = Vec::new();
    let mut open_holes = Vec::new();
    for token in &lexed.tokens {
        let piece = &text[token.range];
        let start = usize::from(token.range.start());
        let end = usize::from(token.range.end());
        match token.kind {
            K::RawString => {
                let delim = run(piece, b'`');
                let body = piece.strip_suffix("u8").unwrap_or(piece);
                let close = body.trim_end_matches('`').len();
                if close >= delim && body.len() - close == delim {
                    lexer.scanned_raw(start, delim, start + close, &[]);
                }
            }
            K::InterpStart if piece.ends_with('`') => {
                let open = start + run(piece, b'$');
                strings.push((open, end - open, holes.len()));
            }
            K::InterpEnd if piece.starts_with('`') => {
                let (open, delim, first) = strings.pop().unwrap();
                lexer.scanned_raw(open, delim, start, &holes[first..]);
            }
            K::HoleOpen => {
                open_holes.push(holes.len());
                holes.push((start, usize::MAX));
            }
            K::HoleClose => {
                let hole = open_holes.pop().unwrap();
                holes[hole].1 = end;
            }
            _ => {}
        }
    }
    let actual: Vec<_> = lexed
        .errors
        .into_iter()
        .filter(|error| {
            matches!(
                error.message.as_str(),
                "a multi-line raw string starts its content on the line after the opening delimiter"
                    | "the closing delimiter of a multi-line raw string goes on its own line"
                    | "this line does not start with the indentation of the closing delimiter"
            )
        })
        .collect();
    assert_eq!(actual, lexer.out.errors, "{text:?}");
}

#[test]
fn raw_line_errors_match_the_scan() {
    for (_, text) in lexer_files() {
        compare_raw_errors(&text);
    }
    for text in [
        nested_raw(50, "\n"),
        nested_raw(50, ""),
        nested_raw_shared(8),
        "`\r\n  ok\r\n bad\r\n  `u8".to_owned(),
        "$$`\n  {{a:\nfmt}}\n bad\n  `".to_owned(),
        "$`\n  {$`\n bad\n  `}\n bad\n  `".to_owned(),
    ] {
        compare_raw_errors(&text);
    }
}

#[test]
fn raw_lines_at_hole_boundaries() {
    for (text, expected) in [
        ("$`\n{x}\n  `", vec![(codes::MR0016, "{")]),
        ("$`\n  {$`\n`\nx}\n  `", vec![]),
        (
            "$`\n  {$\"x\n}\nbad\n  `",
            vec![(codes::MR0012, "$\""), (codes::MR0016, "b")],
        ),
        ("$`\r\n  {x}\r\n bad\r\n  `", vec![(codes::MR0016, " ")]),
        ("$`x\ry`", vec![(codes::MR0017, "\r")]),
        ("$`{x\n}\n`", vec![(codes::MR0016, "`")]),
        ("$`\n{x\n}`", vec![(codes::MR0016, "`")]),
    ] {
        assert_eq!(errors(text), expected, "{text:?}");
        compare_raw_errors(text);
    }
}

#[test]
fn raw_interpolated_strings() {
    let text = "$$`\n  {x} {{y}} {{{z}}}\n  `";
    assert_eq!(
        tokens(text),
        [
            (K::InterpStart, "$$`"),
            (K::InterpText, "\n  {x} "),
            (K::HoleOpen, "{{"),
            (K::Ident, "y"),
            (K::HoleClose, "}}"),
            (K::InterpText, " {"),
            (K::HoleOpen, "{{"),
            (K::Ident, "z"),
            (K::HoleClose, "}}"),
            (K::InterpText, "}\n  "),
            (K::InterpEnd, "`"),
        ]
    );
    assert!(errors(text).is_empty());
    assert_eq!(
        tokens("$``a`{b}\"``"),
        [
            (K::InterpStart, "$``"),
            (K::InterpText, "a`"),
            (K::HoleOpen, "{"),
            (K::Ident, "b"),
            (K::HoleClose, "}"),
            (K::InterpText, "\""),
            (K::InterpEnd, "``"),
        ]
    );
    // A hole may span lines without breaking the indentation rule.
    assert!(errors("$`\n  a{\nf(x)\n}\n  `").is_empty());
    assert!(errors("$`\n{x\n}\n`").is_empty());
    // A line that starts with a hole still needs the indentation.
    assert_eq!(errors("$`\n{x}\n  `"), [(codes::MR0016, "{")]);
    assert_eq!(errors("$`\n  a\n b\n  `"), [(codes::MR0016, " ")]);
    assert_eq!(errors("$`a {x}"), [(codes::MR0012, "$`")]);
}

#[test]
fn interpolation_errors() {
    assert_eq!(errors(r#"$"a}b""#), [(codes::MR0016, "}")]);
    assert_eq!(errors("$\"a {x\n"), [(codes::MR0012, "$\"")]);
    assert_eq!(errors("$\"open\nx"), [(codes::MR0012, "$\"")]);
    assert_eq!(errors(r#"$$"{{x}}""#), [(codes::MR0016, "$$\"")]);
    assert_eq!(errors(r#"$"\q{x}""#), [(codes::MR0013, r"\q")]);
    assert_eq!(
        errors("$$`{{{{x}}}}`"),
        [(codes::MR0016, "{{{{"), (codes::MR0016, "}}"),]
    );
}

#[test]
fn only_the_outer_string_is_reported_when_a_hole_ends_at_eof() {
    for text in [r#"$"{$"{a}"#, r#"$`{$"{a}"#] {
        let lexed = lex(text);
        assert_lossless(text, &lexed);
        assert_eq!(
            lexed.errors,
            [SyntaxError::new(
                codes::MR0012,
                TextRange::up_to(TextSize::new(2)),
                "this interpolated string is not closed",
            )],
            "{text:?}"
        );
    }
}

#[test]
fn unknown_characters() {
    assert_eq!(
        errors("a \\ b \u{a0} c"),
        [(codes::MR0017, "\\"), (codes::MR0017, "\u{a0}")]
    );
    assert_eq!(tokens("\\")[0].0, K::Unknown);
    assert_eq!(tokens("`")[0].0, K::RawString);
}

/// Every `mora` example in the spec and the error pages, and every `.mr`
/// file under `tests/`, lexes losslessly; those that expect no error (no
/// `// error:` first line, no `//~ ERROR` annotation) lex without errors.
#[test]
fn repository_sources_lex_losslessly() {
    let root = mora_test_support::repo_root();
    let mut sources = Vec::new();
    let mut docs = vec![root.join("docs/design/mora.md")];
    if let Ok(pages) = std::fs::read_dir(root.join("docs/errors")) {
        docs.extend(pages.map(|p| p.unwrap().path()));
    }
    for doc in docs {
        let text = std::fs::read_to_string(&doc).unwrap();
        for item in markdown_items(&text) {
            if let MarkdownItem::Block(block) = item
                && block.language == "mora"
            {
                sources.push((
                    format!("{}:{}", doc.display(), block.first_line),
                    block.text,
                ));
            }
        }
    }
    sources.extend(
        crate::test_files::mr_files(vec![root.join("tests")])
            .into_iter()
            .map(|(path, text)| (path.display().to_string(), text)),
    );
    assert!(sources.len() >= 20, "found only {} sources", sources.len());
    for (origin, text) in &sources {
        let lexed = lex(text);
        assert_lossless(text, &lexed);
        let expects_errors = text.starts_with("// error:") || text.contains("//~ ERROR");
        if !expects_errors {
            let problems: Vec<_> = lexed
                .errors
                .iter()
                .map(|e| (&e.message, &text[e.range]))
                .collect();
            assert!(problems.is_empty(), "{origin}: {problems:?}\n{text}");
        }
    }
}

/// Random strings over the characters that switch lexer modes never make
/// the lexer panic or lose text. `fuzz/` runs the whole parser longer, nightly.
#[test]
fn random_inputs_are_lossless() {
    random_inputs(|text, lexed| {
        assert_lossless(text, lexed);
        for error in &lexed.errors {
            assert!(
                error.range.end() <= to_text_size(text.len()),
                "{text:?}: {error:?}"
            );
        }
    });
}

#[test]
fn default_ignorable_characters_other_than_the_joiners_are_refused_in_identifiers() {
    for c in [
        '\u{3164}',
        '\u{115f}',
        '\u{1160}',
        '\u{ffa0}',
        '\u{34f}',
        '\u{fe0f}',
        '\u{180b}',
        '\u{e0100}',
    ] {
        let name = if c == '\u{3164}' {
            c.to_string()
        } else {
            format!("a{c}b")
        };
        let text = format!("let {name} = 1;");
        let start = text.find(c).unwrap();
        assert_eq!(
            error_ranges(&text),
            [(codes::MR0017, start, start + c.len_utf8())],
            "{text:?}"
        );
        assert_eq!(tokens(&text)[1], (K::Ident, name.as_str()));
        let lexed = lex(&text);
        let error = &lexed.errors[0];
        assert_eq!(
            error.message,
            format!("U+{:04X} is not allowed in an identifier", u32::from(c))
        );
        assert_eq!(
            error.note.as_deref(),
            Some(
                "an identifier may hold U+200C and U+200D but no other default-ignorable \
                  character; delete this character from the name"
            )
        );
        assert!(errors(&format!("\"{c}\" // {c}")).is_empty());
    }
    for text in ["a\u{200c}b", "a\u{200d}b"] {
        assert_eq!(tokens(text), [(K::Ident, text)]);
        assert!(errors(text).is_empty());
    }
}

#[test]
fn the_hand_unicode_lists_follow_the_unicode_version_of_unicode_ident() {
    assert_eq!(
        unicode_ident::UNICODE_VERSION,
        (18, 0, 0),
        "recheck mora_span::is_format and mora_span::is_default_ignorable for this version"
    );
}

#[test]
fn every_refused_character_in_random_input_is_reported_once() {
    random_inputs(|text, lexed| {
        assert!(
            lexed
                .errors
                .iter()
                .all(|e| !e.message.contains("more character"))
        );
        let mut expected = Vec::new();
        for token in &lexed.tokens {
            let start = usize::from(token.range.start());
            for (offset, c) in text[token.range].char_indices() {
                let at = start + offset;
                if at == 0 && c == BYTE_ORDER_MARK {
                    continue;
                }
                if !mora_span::is_allowed_in_source(c)
                    || (c == '\r' && !text[at..].starts_with("\r\n"))
                    || token.kind == K::Unknown
                    || (token.kind == K::Ident && matches!(c, '\u{3164}' | '\u{fe0f}'))
                {
                    expected.push(TextRange::new(
                        to_text_size(at),
                        to_text_size(at + c.len_utf8()),
                    ));
                }
            }
        }
        let mut actual: Vec<_> = lexed
            .errors
            .iter()
            .filter(|e| e.code == codes::MR0017)
            .map(|e| e.range)
            .collect();
        actual.sort_by_key(|range| range.start());
        assert_eq!(actual, expected, "{text:?}");
    });
}

fn random_inputs(check: impl Fn(&str, &Lexed)) {
    const PIECES: &[&str] = &[
        "$", "@", "{", "}", "\"", "'", "\\", "/", "*", "\n", "\r", "#", "x", "u8", "0", "1e", ".",
        "_", ":", ",", " ", "é", "𝄞", "\u{301}", "\"\"\"", "\\u{", "0x", "`", "\u{202e}", "\u{1b}",
        "\u{c}", "\u{85}", "\u{200d}", "\u{feff}", "\u{3164}", "\u{fe0f}",
    ];
    let mut random = mora_test_support::Xorshift::new(0x9E37_79B9_7F4A_7C15);
    let mut next = move || random.next_u64();
    for _ in 0..20_000 {
        let len = next() % 24;
        let text: String = (0..len)
            .map(|_| PIECES[usize::try_from(next() % PIECES.len() as u64).unwrap()])
            .collect();
        check(&text, &lex(&text));
    }
}

// Behavior found untested by cargo mutants (§20.5).

#[test]
fn hole_format_stops_at_newline_only_in_plain_strings() {
    assert_eq!(
        tokens("$\"{x:F2\n"),
        [
            (K::InterpStart, "$\""),
            (K::HoleOpen, "{"),
            (K::Ident, "x"),
            (K::HoleFormat, ":F2"),
            (K::Newline, "\n"),
        ]
    );
    assert_eq!(
        tokens("$`{x:a\nb}`"),
        [
            (K::InterpStart, "$`"),
            (K::HoleOpen, "{"),
            (K::Ident, "x"),
            (K::HoleFormat, ":a\nb"),
            (K::HoleClose, "}"),
            (K::InterpEnd, "`"),
        ]
    );
}

#[test]
fn hole_format_stops_at_a_quote_except_in_raw_strings() {
    assert_eq!(
        tokens("$\"{x:F2\""),
        [
            (K::InterpStart, "$\""),
            (K::HoleOpen, "{"),
            (K::Ident, "x"),
            (K::HoleFormat, ":F2"),
            (K::String, "\""),
        ]
    );
    assert_eq!(
        tokens("$`{x:a\"b\nc}`"),
        [
            (K::InterpStart, "$`"),
            (K::HoleOpen, "{"),
            (K::Ident, "x"),
            (K::HoleFormat, ":a\"b\nc"),
            (K::HoleClose, "}"),
            (K::InterpEnd, "`"),
        ]
    );
}

#[test]
fn a_string_ends_before_a_crlf_but_not_at_a_lone_cr() {
    assert_eq!(
        tokens("\"ab\r\nc"),
        [(K::String, "\"ab"), (K::Newline, "\r\n"), (K::Ident, "c")]
    );
    assert_eq!(errors("\"ab\r\nc"), [(codes::MR0012, "\"ab")]);
    assert_eq!(tokens("\"a\rb\""), [(K::String, "\"a\rb\"")]);
    assert_eq!(error_ranges("\"a\rb\""), [(codes::MR0017, 2, 3)]);
}

#[test]
fn backslashes_are_text_in_raw_interpolated_strings() {
    assert!(errors("$`\\q`").is_empty());
    assert_eq!(errors("$\"\\q\""), [(codes::MR0013, "\\q")]);
}

#[test]
fn a_newline_ends_a_plain_interpolated_string() {
    assert_eq!(
        tokens("$\"a\nb"),
        [
            (K::InterpStart, "$\""),
            (K::InterpText, "a"),
            (K::Newline, "\n"),
            (K::Ident, "b"),
        ]
    );
    assert_eq!(errors("$\"a\nb"), [(codes::MR0012, "$\"")]);
}

#[test]
fn raw_interpolated_string_error_ranges() {
    assert_eq!(errors("x = $`ab{{x}`"), [(codes::MR0016, "{{")]);
    assert_eq!(errors("x = $`abc}}`"), [(codes::MR0016, "}}")]);
}

#[test]
fn raw_string_lines_after_a_hole_are_checked() {
    let text = "$`\n    {x}\n  bad\n    `";
    assert_eq!(errors(text), [(codes::MR0016, "  ")]);
}

#[test]
fn raw_string_opening_line_may_end_in_whitespace() {
    assert!(errors("x = `   \n  a\n  `").is_empty());
}

#[test]
fn raw_string_line_errors_after_a_whitespace_opening_line_point_at_the_line() {
    assert_eq!(errors("`   \n  a\n b\n  `"), [(codes::MR0016, " ")]);
    assert_eq!(errors("`   \n  a\nb\n  `"), [(codes::MR0016, "b")]);
}

#[test]
fn raw_string_checks_a_short_last_line() {
    assert_eq!(errors("`\n  a\nb\n  `"), [(codes::MR0016, "b")]);
}

#[test]
fn text_that_is_not_utf8_is_mr0001_at_the_start_of_the_file() {
    let file = FileId::new(4);
    let error = mora_span::SourceText::from_bytes(b"let \xFF;".to_vec()).unwrap_err();
    let diagnostic = text_diagnostic(file, error);
    assert_eq!(diagnostic.code, codes::MR0001);
    assert_eq!(
        diagnostic.primary.span,
        Span::new(file, TextRange::empty(0.into()))
    );
    assert_eq!(
        diagnostic.message,
        "this file is not UTF-8: the byte at offset 4 does not start a valid character"
    );
}

#[test]
fn text_of_four_gib_or_more_is_mr0003_at_the_start_of_the_file() {
    let file = FileId::new(4);
    let diagnostic = text_diagnostic(file, mora_span::TextError::TooLarge { len: 1 << 32 });
    assert_eq!(diagnostic.code, codes::MR0003);
    assert_eq!(
        diagnostic.primary.span,
        Span::new(file, TextRange::empty(0.into()))
    );
    assert_eq!(
        diagnostic.message,
        "this file is 4294967296 bytes long; a source file must be smaller than 4 GiB"
    );
}
