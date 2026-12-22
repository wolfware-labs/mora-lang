//! Work budgets for parser lookahead.

use super::super::types::{self, PREDEFINED_TYPES, at_any, scan_splice};
use super::super::{K, MAX_DEPTH, Parser, exprs, items, patterns, stmts};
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
fn modifier_runs_extern() {
    reads_scale_linearly("extern", |n| format!("F() {{\n{}", "extern ".repeat(n)));
}

#[test]
fn modifier_runs_static_and_async() {
    for modifier in ["static ", "async "] {
        reads_scale_linearly(modifier, |n| format!("F() {{\n{}", modifier.repeat(n)));
    }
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
fn type_arguments_in_wide_lists() {
    reads_scale_linearly("wide type arguments", |n| {
        "F<a,a,a,a,a,a,a,a,".repeat(n / 2)
    });
}

#[test]
fn type_arguments_closed_deep() {
    reads_scale_linearly("closed type arguments", |n| {
        format!("{}a b{}", "F<".repeat(n / 2), ">".repeat(n / 2))
    });
}

#[test]
fn only_scans_and_forward_queries_count_as_lookahead() {
    let text = "() => T";
    let lexed = lex(text);
    let input = Input::new(text, &lexed, Pass::Clean);
    let p = Parser::new(&input);
    let tables = input.lookahead_reads.get();
    assert!(tables > 0);
    let total = input.reads.get();
    assert!(p.at(K::LParen));
    assert_eq!(p.current(), K::LParen);
    assert_eq!(input.reads.get(), total + 2);
    assert_eq!(input.lookahead_reads.get(), tables);
    assert_eq!(p.nth(1), K::RParen);
    assert_eq!(input.lookahead_reads.get(), tables + 1);
    assert_eq!(types::scan_type(&input, 0), Some(4));
    assert!(input.lookahead_reads.get() > tables + 1);
}

/// Total reads include repeated checks of the current token for binary
/// operators and recovery. The growth tests count those too. This bound
/// measures only lookahead, including the cost of building the tables.
#[test]
fn reads_per_token_stay_small() {
    let wide = "F<a,a,a,a,a,a,a,a,".repeat(1_000);
    for (i, text) in std::iter::once(wide).chain(sample_texts()).enumerate() {
        let (tokens, reads) = counted(&text, |input, _| input.lookahead_reads.get());
        if i == 0 {
            eprintln!("wide type arguments: {reads} lookahead reads for {tokens} tokens");
        }
        assert!(
            reads <= 64 * tokens.max(1),
            "{reads} reads for {tokens} tokens in {:.80}",
            text
        );
    }
}

#[test]
fn member_dots() {
    reads_scale_linearly("dotted members", |n| {
        format!("class C {{ {}", "a.".repeat(n))
    });
}

#[test]
fn type_arguments_in_a_member() {
    reads_scale_linearly("type arguments in a member", |n| {
        format!("class C {{ {}", "a<".repeat(n))
    });
}

fn type_inputs(texts: &mut Vec<String>) {
    for depth in [0, 300] {
        let nested = |inner: &str| format!("{}{inner}{}", "List<".repeat(depth), ">".repeat(depth));
        for inner in [
            "(int) => bool uses (a",
            "(int) -> bool uses none",
            "() => int uses",
            "() -> T uses io.read",
            "(int,)",
            "List<int,>",
            "List<>",
            "()",
            "()?",
            "()[]",
            "(x: int, y: string,)",
            "any I",
            "any",
            "weak weak T",
            "$t",
            "$..ts",
            "$(f(1, 2))",
            "$(",
            "T?[]?",
            "T[",
            "A.",
            "(x) => x",
            "a b",
            "(int) => bool uses (a, b.c)",
            "weak T[]?",
            "A.B<>.C",
        ] {
            texts.push(format!("let x = f<{}>(1);", nested(inner)));
        }
        for inner in ["() => int", "() -> int"] {
            let ty = nested(inner);
            texts.push(format!("f<{ty}>(1)"));
            texts.push(format!("x is {ty} y"));
            texts.push(format!("({ty})x"));
        }
    }
    for n in [25, 300] {
        texts.extend([
            "F<a,a,a,a,a,a,a,a,".repeat(n),
            format!("{}a b{}", "F<".repeat(n), ">".repeat(n)),
            format!("{}a b{}", "any I<".repeat(n), ">".repeat(n)),
            format!("{}T", "weak ".repeat(n)),
            format!("{}T", "any ".repeat(n)),
            format!("{}T", "() => ".repeat(n)),
            format!("{}T{}", "(x: ".repeat(n), ",)".repeat(n)),
            format!("T{}", "? ".repeat(n)),
            format!("T{}", "[]".repeat(n)),
            format!("{}x{}", "$(".repeat(n), ")".repeat(n)),
            format!("{}$t{}", "F<$..ts, $(a), ".repeat(n), ">".repeat(n)),
        ]);
    }
    let inner = "Std.Map<(x: int, string), weak T?[]>, (int) => bool uses none, $t, $(f(1, 2))";
    let ty = format!("{}{inner}{}", "List<".repeat(300), ">".repeat(300));
    texts.push(format!("let x = f<{ty}>(1);"));
    texts.push(format!("let x = y is {ty};"));
    for inner in ["int, , int", "int + 1"] {
        texts.push(format!(
            "let x = f<{}{inner}{}>(1);",
            "List<".repeat(256),
            ">".repeat(256)
        ));
    }
    texts.push("let ok = s is any IShape u;".to_owned());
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
    texts.push(format!("class C {{ {}", "a.".repeat(50)));
    texts.push("IShape.Area IList<int>.this A<T>.B<>.C<U> a. $f A<.B".to_owned());
    texts.push("static extern async F() {} async static G() {} extern extern".to_owned());
    type_inputs(&mut texts);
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

fn scanned_modifiers(input: &Input<'_>, mut at: usize) -> (usize, bool) {
    let mut is_extern = false;
    while matches!(input.kind(at), K::StaticKw | K::AsyncKw | K::ExternKw) {
        is_extern |= input.kind(at) == K::ExternKw;
        at += 1;
    }
    (at, is_extern)
}

#[test]
fn modifier_runs_match_the_scan() {
    each_input(|input, at| {
        assert_eq!(
            stmts::modifiers(input, at),
            scanned_modifiers(input, at),
            "token {at} in {:?}",
            input.text
        );
    });
}

fn scanned_name_segments(p: &Parser<'_>, at: usize) -> (usize, usize, usize) {
    let input = p.input();
    let mut i = at;
    let mut segments = 0;
    while input.kind(i) == K::Ident {
        segments += 1;
        let mut j = i + 1;
        if let Some(end) = types::scan_generic_args(input, j) {
            j = end;
        }
        if input.kind(j) == K::Dot && input.kind(j + 1) == K::Ident {
            i = j + 1;
        } else {
            return (segments, i, j);
        }
    }
    (segments, i, i)
}

#[test]
fn member_names_match_the_scan() {
    each_input(|input, at| {
        let p = Parser::new(input);
        assert_eq!(
            items::name_segments(&p, at),
            scanned_name_segments(&p, at),
            "token {at} in {:?}",
            input.text
        );
    });
}

fn generic_args_at(
    input: &Input<'_>,
    at: usize,
    depth: usize,
    limit: usize,
    reached: &mut bool,
) -> Option<usize> {
    if input.kind(at) != K::Lt {
        return None;
    }
    let mut i = at + 1;
    loop {
        if input.kind(i) == K::Gt {
            return Some(i + 1);
        }
        i = scan(input, i, true, depth, limit, reached)?;
        match input.kind(i) {
            K::Comma => i += 1,
            K::Gt => return Some(i + 1),
            _ => return None,
        }
    }
}

fn scan_uses(input: &Input<'_>, at: usize) -> usize {
    if input.text(at) != "uses" {
        return at;
    }
    let mut i = at + 1;
    if input.kind(i) == K::NoneKw {
        return i + 1;
    }
    let list = input.kind(i) == K::LParen;
    i += usize::from(list);
    while matches!(input.kind(i), K::Ident | K::Dot) || (list && input.kind(i) == K::Comma) {
        i += 1;
    }
    if list && input.kind(i) == K::RParen {
        i += 1;
    }
    i
}

/// The type at `at`, inside `depth` levels of types. At the old limit
/// the rest of the type is skipped without recursion, so that the parser
/// takes it as a type and reports `MR0018` there.
fn scan(
    input: &Input<'_>,
    at: usize,
    functions: bool,
    depth: usize,
    limit: usize,
    reached: &mut bool,
) -> Option<usize> {
    if depth == limit {
        *reached = true;
        return skip_type(input, at);
    }
    let depth = depth + 1;
    let mut i = match input.kind(at) {
        kind if PREDEFINED_TYPES.contains(&kind) => at + 1,
        K::WeakKw => return scan(input, at + 1, functions, depth, limit, reached),
        K::Ident if at_any(input, at) => {
            return scan(input, at + 1, functions, depth, limit, reached);
        }
        // `$t`, `$..ts`, `$(expr)` (§9.3).
        K::Dollar => scan_splice(input, at)?,
        K::LParen => {
            // `()`, the unit type, or a tuple.
            let end = if input.kind(at + 1) == K::RParen {
                at + 2
            } else {
                let mut i = at + 1;
                loop {
                    // `x: int` or `int`.
                    if input.kind(i) == K::Ident && input.kind(i + 1) == K::Colon {
                        i += 2;
                    }
                    i = scan(input, i, true, depth, limit, reached)?;
                    match input.kind(i) {
                        // A trailing comma, as `tuple_type` takes: `(int, string,)`.
                        K::Comma if input.kind(i + 1) == K::RParen => break i + 2,
                        K::Comma => i += 1,
                        K::RParen => break i + 1,
                        _ => return None,
                    }
                }
            };
            // `(int) => bool`: the result type, and a `uses` bound after it,
            // end the function type.
            if functions && matches!(input.kind(end), K::FatArrow | K::ThinArrow) {
                return scan(input, end + 1, true, depth, limit, reached)
                    .map(|i| scan_uses(input, i));
            }
            end
        }
        K::Ident => {
            let mut i = at;
            loop {
                if input.kind(i) != K::Ident {
                    return None;
                }
                i += 1;
                if input.kind(i) == K::Lt {
                    i = generic_args_at(input, i, depth, limit, reached)?;
                }
                if input.kind(i) == K::Dot && input.kind(i + 1) == K::Ident {
                    i += 1;
                } else {
                    break i;
                }
            }
        }
        _ => return None,
    };
    loop {
        match input.kind(i) {
            K::Question => i += 1,
            K::LBracket if input.kind(i + 1) == K::RBracket => i += 2,
            _ => return Some(i),
        }
    }
}

/// The index after the tokens at `at` that a type can be made of, up to a
/// `,` or a closing bracket that is not theirs.
fn skip_type(input: &Input<'_>, at: usize) -> Option<usize> {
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

fn compare_scan(
    input: &Input<'_>,
    at: usize,
    actual: Option<usize>,
    previous: impl Fn(usize, &mut bool) -> Option<usize>,
) {
    for limit in [MAX_DEPTH, usize::MAX] {
        let mut reached = false;
        let expected = previous(limit, &mut reached);
        if limit == usize::MAX || !reached {
            assert_eq!(
                actual, expected,
                "token {at} with limit {limit} in {:?}",
                input.text
            );
        }
    }
}

#[test]
fn type_answers_match_the_scan() {
    // Only the oracle recurses past the nesting limit.
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(|| {
            each_input(|input, at| {
                compare_scan(input, at, types::scan_type(input, at), |limit, reached| {
                    scan(input, at, true, 0, limit, reached)
                });
                compare_scan(
                    input,
                    at,
                    types::scan_type_no_fn(input, at),
                    |limit, reached| scan(input, at, false, 0, limit, reached),
                );
                compare_scan(
                    input,
                    at,
                    types::scan_generic_args(input, at),
                    |limit, reached| generic_args_at(input, at, 0, limit, reached),
                );
            });
        })
        .unwrap()
        .join()
        .unwrap();
}
