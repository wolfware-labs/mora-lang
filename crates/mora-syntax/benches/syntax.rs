//! Benchmarks of the lexer and the parser on generated source (§3, §14.4).
//!
//! - `lex/*` time [`mora_syntax::lex`] alone. The two `hidden` inputs
//!   cover allowed and refused characters in comments and strings, line
//!   endings, unknown tokens, regular string escapes and interpolated hole formats.
//! - `parse/*` time [`mora_syntax::parse`], which lexes, parses and builds
//!   the lossless tree.
//! - `lookahead/*` time parsing at two sizes, including recovery on
//!   incomplete calls, patterns, types, conditionals and member names.
//!   Function types exercise long capability lists. Raw strings exercise
//!   both many holes and nested interpolations.
//!
//! `small` is one file of a few dozen lines, as an editor sees on most
//! keystrokes; `large` is one file of about 10,000 lines. `parse/nested`
//! parses tuple designations and unions with member sections.
//!
//! `cargo bench -p mora-syntax --bench syntax`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write;
use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use mora_diag::codes;
use mora_syntax::{SyntaxKind, lex, parse};

/// One block of declarations: a doc-commented struct with methods, a class,
/// a union with a `match` over it, and a function whose body has loops, a
/// lambda, interpolated and raw strings and a float literal.
fn block(text: &mut String, n: usize, doc: &str, literal: &str) {
    writeln!(
        text,
        "/// A point in the plane{doc}.\n\
         public struct Point{n} {{\n\
         \x20   public X: int;\n\
         \x20   public Y: int;\n\
         \x20   public Name: string;\n\
         \n\
         \x20   public Length(): int {{\n\
         \x20       let dx = X * X;\n\
         \x20       var total = dx + Y * Y;\n\
         \x20       if (total > 100) {{\n\
         \x20           total = total - 1;\n\
         \x20       }} else {{\n\
         \x20           total = total + 1;\n\
         \x20       }}\n\
         \x20       while (total > 1000) {{\n\
         \x20           total = total / 2;\n\
         \x20       }}\n\
         \x20       return total;\n\
         \x20   }}\n\
         \n\
         \x20   public Scaled(factor: int): Point{n} => new Point{n} {{ X = X * factor, Y = Y * factor, Name = Name }};\n\
         }}\n\
         \n\
         public class Store{n} {{\n\
         \x20   private _count: int;\n\
         \x20   private _items: List<Point{n}>;\n\
         \n\
         \x20   public Add(p: Point{n}): int {{\n\
         \x20       _items.Add(p);\n\
         \x20       _count = _count + p.Length();\n\
         \x20       return _count;\n\
         \x20   }}\n\
         \n\
         \x20   public Describe(prefix: string): string => \
         $\"{literal}{{prefix}}: {{_count}} points (0x{n:X})\";\n\
         }}\n\
         \n\
         public union Shape{n} {{\n\
         \x20   Circle(Radius: int),\n\
         \x20   Rect(Width: int, Height: int),\n\
         }}\n\
         \n\
         public Area{n}(s: Shape{n}): int => match (s) {{\n\
         \x20   Circle(let r) => 3 * r * r,\n\
         \x20   Rect(let w, let h) => w * h,\n\
         }};\n\
         \n\
         public Helper{n}(a: int, b: string, flag: bool): int {{\n\
         \x20   var sum = 0;\n\
         \x20   for (var i = 0; i < a; i++) {{\n\
         \x20       if (flag && i % 2 == 0) {{\n\
         \x20           sum += i * 3;\n\
         \x20       }} else {{\n\
         \x20           sum -= 1;\n\
         \x20       }}\n\
         \x20   }}\n\
         \x20   let label = $\"{literal}{{b}} {{sum}}\";\n\
         \x20   let scale = 1_000.5e-3;\n\
         \x20   let path = `{literal}C:\\data\\points{n}.json`;\n\
         \x20   let twice = (x: int) => x * 2;\n\
         \x20   return sum + label.Length + path.Length + twice(a);\n\
         }}\n"
    )
    .unwrap();
}

/// A source file made of `blocks` blocks followed by top-level statements.
fn source(blocks: usize, doc: &str, literal: &str) -> String {
    let mut text = String::new();
    for n in 0..blocks {
        block(&mut text, n, doc, literal);
    }
    for n in 0..blocks {
        writeln!(
            text,
            "let p{n} = new Point{n} {{ X = {n}, Y = 4, Name = \"{literal}p\" }};\n\
             Console.WriteLine(Helper{n}(p{n}.Length(), \"{literal}x\", true));"
        )
        .unwrap();
    }
    text
}

/// The benchmark inputs: one block is 64 lines.
fn inputs() -> [(&'static str, String); 2] {
    [("small", source(1, "", "")), ("large", source(160, "", ""))]
}

const ALLOWED: &str = "é𝄞\u{200d}";

fn hidden_lex_source(doc: &str, literal: &str) -> String {
    const BLOCKS: usize = 160;
    let mut text = source(BLOCKS, doc, literal);
    for n in 0..BLOCKS {
        write!(text, r#"let escaped{n} = "\t\u{{41}}\\";"#).unwrap();
        text.push_str("\r\n");
        writeln!(text, r#"let formatted{n} = $"{{p{n}.X:D4}}";"#).unwrap();
    }
    text
}

fn refused_source() -> String {
    let mut text = String::from("\u{200d}\u{a0}\u{fe0f}€\u{2800}\u{301}\u{e000}\u{1d11e}\n");
    text.push_str(&hidden_lex_source(
        &format!("{ALLOWED}\r\u{202e}"),
        &format!("{ALLOWED}\x1b"),
    ));
    text
}

fn valid_lex_inputs() -> impl Iterator<Item = (&'static str, String)> {
    inputs()
        .into_iter()
        .chain([("hidden-allowed", hidden_lex_source(ALLOWED, ALLOWED))])
}

fn nested_source() -> String {
    let mut text =
        String::from("union Batch { Rows; union Row { Pairs; union Pair { Left, Right } } }\n");
    for n in 0..8 {
        writeln!(
            text,
            "foreach (let ((start, end), label) in rows) {{\n    var ((x, y), (w, h)) = bounds[{n}];\n}}"
        )
        .unwrap();
    }
    text
}

fn parse_inputs() -> impl Iterator<Item = (&'static str, String)> {
    inputs().into_iter().chain([("nested", nested_source())])
}

fn uses_list(n: usize) -> String {
    format!("f<(int) => bool uses ({}clock)>(1);", "fs.read, ".repeat(n))
}

fn lookahead_inputs(n: usize) -> [(&'static str, String); 13] {
    [
        ("unclosed-calls", "a(;".repeat(n)),
        ("patterns", "x is(;".repeat(n)),
        ("types", "a<".repeat(n)),
        ("wide-types", "F<a,a,a,a,a,a,a,a,".repeat(n / 2)),
        ("uses-list", uses_list(n)),
        (
            "closed-types",
            format!("{}a b{}", "F<".repeat(n / 2), ">".repeat(n / 2)),
        ),
        ("extern-run", format!("F() {{\n{}", "extern ".repeat(n))),
        ("questions", "a? ".repeat(n)),
        ("member-dots", format!("class C {{ {}", "a.".repeat(n))),
        ("raw-holes", format!("$`\n{}`", "{a}\n".repeat(n))),
        (
            "nested-raw-shared-line",
            format!(
                "{}a\n{}{}",
                "$`\n{".repeat(n),
                " ".repeat(n),
                "}`".repeat(n)
            ),
        ),
        (
            "nested-raw-lines",
            format!("{}a{}", "$`\n{".repeat(n), "}\n`".repeat(n)),
        ),
        (
            "nested-raw-inline",
            format!("{}a{}", "$`{".repeat(n), "}`".repeat(n)),
        ),
    ]
}

fn lexing(c: &mut Criterion) {
    let mut group = c.benchmark_group("lex");
    for (name, text) in valid_lex_inputs().chain([("hidden-refused", refused_source())]) {
        group.bench_function(name, |b| {
            b.iter(|| black_box(lex(black_box(&text)).tokens.len()));
        });
    }
    group.finish();
}

fn parsing(c: &mut Criterion) {
    let mut group = c.benchmark_group("parse");
    for (name, text) in parse_inputs() {
        group.bench_function(name, |b| {
            b.iter(|| black_box(parse(black_box(&text)).errors().len()));
        });
    }
    group.finish();
}

fn lookahead(c: &mut Criterion) {
    let mut group = c.benchmark_group("lookahead");
    for n in [2_000, 16_000] {
        for (name, text) in lookahead_inputs(n) {
            group.bench_function(BenchmarkId::new(name, n), |b| {
                b.iter(|| black_box(parse(black_box(&text)).errors().len()));
            });
        }
    }
    group.finish();
}

/// The plain inputs must parse cleanly or the benchmarks time error
/// recovery on the common path. Only `hidden-refused` measures character errors.
fn check_generated(_: &mut Criterion) {
    for (name, text) in valid_lex_inputs().chain([("nested", nested_source())]) {
        let parsed = parse(&text);
        let errors = parsed.errors();
        assert!(errors.is_empty(), "{name}: {errors:?}");
    }

    let parsed = parse(&uses_list(2));
    let errors = parsed.errors();
    assert!(errors.is_empty(), "uses-list: {errors:?}");
    let lists = parsed
        .syntax()
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::GenericArgList)
        .count();
    assert_eq!(lists, 1, "uses-list: expected one generic argument list");

    let errors = lex(&refused_source()).errors;
    assert_eq!(errors.len(), 101);
    assert!(errors.iter().all(|e| e.code == codes::MR0017));
    assert!(errors[100].message.starts_with("1028 more characters "));
}

criterion_group!(benches, check_generated, lexing, parsing, lookahead);
criterion_main!(benches);
