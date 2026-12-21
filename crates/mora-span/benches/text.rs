//! Benchmarks of checking and indexing a source text (§3.1).
//!
//! - `source-text/valid` times `SourceText::from_bytes` on the bytes of a
//!   valid file: the size check and the UTF-8 scan, with no copy.
//! - `source-text/invalid-utf8` times the same on a file whose one bad byte
//!   is near its end, so the scan reads almost all of it before `MR0001`.
//! - `source-chars/large` times the character check on the large file.
//! - `line-index/*` time `LineIndex::new` on a text, which checks its size
//!   and records the line starts and non-ASCII characters.
//!
//! `small` is a file of a few dozen lines, as an editor sends on most
//! keystrokes; `large` is a file of about 10,000 lines. The bytes each
//! `source-text` run consumes are cloned outside the timing.
//!
//! `cargo bench -p mora-span --bench text`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write;
use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mora_span::{LineIndex, SourceText, TextError, is_allowed_in_source};

/// `blocks` blocks of 20 lines each, with CRLF and non-ASCII characters
/// on some lines, as the line index records them.
fn text(blocks: usize) -> String {
    let mut text = String::new();
    for n in 0..blocks {
        writeln!(
            text,
            "/// A café on the corner, n° {n}.\r\n\
             public struct Point{n} {{\n\
             \x20   public X: int;\n\
             \x20   public Y: int;\n\
             \x20   public Name: string = \"naïve 𝄞\";\n\
             \n\
             \x20   public Length(): int {{\n\
             \x20       let dx = X * X;\n\
             \x20       var total = dx + Y * Y;\n\
             \x20       if (total > 100) {{\n\
             \x20           total = total - 1;\n\
             \x20       }}\n\
             \x20       return total;\n\
             \x20   }}\n\
             }}\n\
             \n\
             public F{n}(p: Point{n}): string {{\n\
             \x20   return $\"{{p.Name}} at {{p.X}}, {{p.Y}}\";\n\
             }}"
        )
        .unwrap();
    }
    text
}

fn inputs() -> [(&'static str, String); 2] {
    [("small", text(2)), ("large", text(500))]
}

/// The large text with the byte `E9` inserted 40 bytes before its end,
/// where it is followed by ASCII and so starts no character.
fn invalid_utf8() -> Vec<u8> {
    let mut bytes = text(500).into_bytes();
    let at = bytes.len() - 40;
    bytes.splice(at..at, [0xE9]);
    bytes
}

fn source_text(c: &mut Criterion) {
    let mut group = c.benchmark_group("source-text");
    let valid = text(500).into_bytes();
    group.bench_function("valid", |b| {
        b.iter_batched(
            || valid.clone(),
            |bytes| black_box(SourceText::from_bytes(black_box(bytes)).unwrap().len()),
            BatchSize::LargeInput,
        );
    });
    let invalid = invalid_utf8();
    group.bench_function("invalid-utf8", |b| {
        b.iter_batched(
            || invalid.clone(),
            |bytes| black_box(SourceText::from_bytes(black_box(bytes)).unwrap_err()),
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn source_chars(c: &mut Criterion) {
    let input = text(500);
    c.bench_function("source-chars/large", |b| {
        b.iter(|| {
            black_box(&input)
                .chars()
                .filter(|&c| !is_allowed_in_source(c))
                .count()
        });
    });
}

fn line_index(c: &mut Criterion) {
    let mut group = c.benchmark_group("line-index");
    for (name, text) in inputs() {
        group.bench_function(name, |b| {
            b.iter(|| black_box(LineIndex::new(black_box(&text)).unwrap().line_count()));
        });
    }
    group.finish();
}

/// Each input is what its benchmark claims: the valid texts pass and the
/// invalid one fails at the byte it was given.
fn check_generated(_: &mut Criterion) {
    for (name, text) in inputs() {
        assert!(SourceText::new(text.clone()).is_ok(), "{name}");
        assert!(LineIndex::new(&text).unwrap().line_count() > 20, "{name}");
    }
    let invalid = invalid_utf8();
    let at = invalid.len() - 41;
    assert_eq!(
        SourceText::from_bytes(invalid),
        Err(TextError::NotUtf8 { valid_up_to: at })
    );
}

criterion_group!(
    benches,
    check_generated,
    source_text,
    source_chars,
    line_index
);
criterion_main!(benches);
