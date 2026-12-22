//! Work budgets for parser lookahead.

use super::super::types::{self, PREDEFINED_TYPES, scan_splice};
use super::super::{K, Parser, exprs, patterns};
use super::{Input, Pass, counted, lex, sample_texts};

fn reads_scale_linearly(name: &str, input: impl Fn(usize) -> String) {
    let reads = |n| counted(&input(n), |input, _| input.reads.get()).1;
    let small = reads(2_000);
    let large = reads(8_000);
    assert!(
        small > 0 && large <= 5 * small,
        "{name}: {small} then {large} reads"
    );
}

#[test]
fn calls_and_open_groups() {
    for line in [
        "a(;",
        "a();",
        "(a<",
        "x is (a,",
        "{ x = (c }\n",
        "{ x = match (c }\n",
    ] {
        reads_scale_linearly(line, |n| line.repeat(n));
    }
    reads_scale_linearly("do while", |n| {
        format!("F() {{\n{}}}\n", "    { do while (c }\n".repeat(n))
    });
}

#[test]
fn question_marks() {
    for line in ["a? ", "a?("] {
        reads_scale_linearly(line, |n| line.repeat(n));
    }
    reads_scale_linearly("question marks in a pattern", |n| {
        format!("x is ({}", "a? ".repeat(n))
    });
}

#[test]
fn unclosed_is_patterns() {
    reads_scale_linearly("x is(;", |n| "x is(;".repeat(n));
}

#[test]
fn type_arguments() {
    reads_scale_linearly("a<", |n| "a<".repeat(n));
}

#[test]
fn type_arguments_in_a_member() {
    reads_scale_linearly("type arguments in a member", |n| {
        format!("class C {{ {}", "a<".repeat(n))
    });
}

fn each_input(mut check: impl FnMut(&Input<'_>, usize)) {
    let mut texts = sample_texts();
    texts.extend(
        [
            "a(;",
            "a();",
            "(a<",
            "x is (a,",
            "x is(;",
            "a<",
            "{ x = (c }\n",
            "{ x = match (c }\n",
            "a? ",
            "a?(",
        ]
        .map(|line| line.repeat(50)),
    );
    texts.push(format!(
        "F() {{\n{}}}\n",
        "    { do while (c }\n".repeat(50)
    ));
    texts.push(format!("x is ({}", "a? ".repeat(50)));
    texts.push("F<a,a,a,a,a,a,a,a,".repeat(50 / 8));
    texts.push(format!("class C {{ {}", "a<".repeat(50)));
    texts.push("F<$a, $..args, $(a + b), $(>,), $(), $, $(, $..>".to_owned());
    for text in texts {
        let lexed = lex(&text);
        for pass in [Pass::Clean, Pass::Full] {
            let input = Input::new(&text, &lexed, pass);
            for at in 0..input.len() {
                check(&input, at);
            }
        }
    }
}

fn scanned_conditional(input: &Input<'_>, at: usize) -> bool {
    // `r? : d` in an arm: a conditional cannot have an empty first arm.
    if matches!(
        input.kind(at + 1),
        K::Colon | K::RParen | K::Semicolon | K::Comma
    ) {
        return false;
    }
    let mut depth = 0usize;
    let mut i = at + 1;
    while i < input.len() {
        match input.kind(i) {
            K::LParen | K::LBracket | K::LBrace | K::HoleOpen => depth += 1,
            K::RParen | K::RBracket | K::RBrace | K::HoleClose => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            K::Semicolon | K::Comma if depth == 0 => return false,
            K::Colon if depth == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

#[test]
fn conditional_answers_match_the_scan() {
    each_input(|input, at| {
        assert_eq!(
            exprs::conditional_follows(input, at),
            scanned_conditional(input, at),
            "token {at} in {:?}",
            input.text
        );
    });
}

fn scanned_pattern(p: &Parser<'_>) -> bool {
    let input = p.input();
    let mut depth = 0usize;
    let mut i = p.pos();
    loop {
        match input.kind(i) {
            K::LParen | K::LBracket | K::LBrace => depth += 1,
            K::RParen | K::RBracket | K::RBrace => {
                depth -= 1;
                if depth == 0 {
                    // `()` is an empty positional pattern.
                    return i > p.pos() + 1;
                }
            }
            K::Comma if depth == 1 => return false,
            _ if i >= input.len() => return false,
            _ => {}
        }
        i += 1;
    }
}

#[test]
fn pattern_answers_match_the_scan() {
    each_input(|input, at| {
        if matches!(input.kind(at), K::LParen | K::LBracket | K::LBrace) {
            let mut p = Parser::new(input);
            p.pos = at;
            assert_eq!(
                patterns::single_pattern_in_parens(input, at),
                scanned_pattern(&p),
                "token {at} in {:?}",
                input.text
            );
        }
    });
}

fn scanned_type(input: &Input<'_>, at: usize) -> Option<usize> {
    let mut open = 0usize;
    let mut i = at;
    loop {
        match input.kind(i) {
            K::Lt | K::LParen | K::LBracket => open += 1,
            K::Gt | K::RParen | K::RBracket | K::Comma if open == 0 => break,
            K::Gt | K::RParen | K::RBracket => open -= 1,
            // A splice can hold an expression: take it whole.
            K::Dollar => {
                i = scan_splice(input, i)?;
                continue;
            }
            K::Ident | K::Dot | K::Question | K::Comma | K::Colon | K::WeakKw => {}
            // `(int) => bool uses none`.
            K::FatArrow | K::ThinArrow | K::NoneKw => {}
            kind if PREDEFINED_TYPES.contains(&kind) => {}
            _ => return None,
        }
        i += 1;
    }
    (i > at).then_some(i)
}

#[test]
fn type_stops_match_the_scan() {
    each_input(|input, at| {
        assert_eq!(
            types::skip_type(input, at),
            scanned_type(input, at),
            "token {at} in {:?}",
            input.text
        );
    });
}

#[test]
fn a_shallow_parse_leaves_type_stops_unbuilt() {
    let (_, built) = counted("let a = b;", |input, _| {
        usize::from(input.type_stops.get().is_some())
    });
    assert_eq!(built, 0);
}
