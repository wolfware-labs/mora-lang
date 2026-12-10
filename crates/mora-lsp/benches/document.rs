//! Benchmarks of checking a document's text (§3.1, §17.8).
//!
//! - `document/valid` times `document_text` on a document of about 1,000
//!   lines, as the server does on each change the editor sends.
//! - `document/invalid-utf8` times it on a file whose one bad byte is near
//!   its end, which ends in the `MR0001` diagnostic.
//! - `document/too-large-check` times it on the same document with the text
//!   limit lowered below its size (`mora_span::with_text_limit`), which ends
//!   in the `MR0003` diagnostic without a 4 GiB input.
//!
//! The bytes each run consumes are cloned outside the timing.
//!
//! `cargo bench -p mora-lsp --bench document`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write;
use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mora_diag::codes;
use mora_lsp::document_text;
use mora_span::{FileId, with_text_limit};

const FILE: FileId = FileId::new(0);

/// About 1,000 lines of declarations.
fn text() -> Vec<u8> {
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
    text.into_bytes()
}

/// [`text`] with the byte `E9` inserted 40 bytes before its end, where it
/// is followed by ASCII and so starts no character.
fn invalid_utf8() -> Vec<u8> {
    let mut bytes = text();
    let at = bytes.len() - 40;
    bytes.splice(at..at, [0xE9]);
    bytes
}

/// A text limit below the size of [`text`].
const SMALL_LIMIT: u64 = 1_000;

fn document(c: &mut Criterion) {
    let mut group = c.benchmark_group("document");
    let valid = text();
    group.bench_function("valid", |b| {
        b.iter_batched(
            || valid.clone(),
            |bytes| black_box(document_text(FILE, black_box(bytes)).unwrap().len()),
            BatchSize::SmallInput,
        );
    });
    let invalid = invalid_utf8();
    group.bench_function("invalid-utf8", |b| {
        b.iter_batched(
            || invalid.clone(),
            |bytes| black_box(document_text(FILE, black_box(bytes)).unwrap_err()),
            BatchSize::SmallInput,
        );
    });
    with_text_limit(SMALL_LIMIT, || {
        group.bench_function("too-large-check", |b| {
            b.iter_batched(
                || valid.clone(),
                |bytes| black_box(document_text(FILE, black_box(bytes)).unwrap_err()),
                BatchSize::SmallInput,
            );
        });
    });
    group.finish();
}

/// Each input ends where its benchmark says.
fn check_generated(_: &mut Criterion) {
    assert!(document_text(FILE, text()).is_ok());
    let invalid = document_text(FILE, invalid_utf8()).unwrap_err();
    assert_eq!(invalid.code, codes::MR0001);
    let too_large = with_text_limit(SMALL_LIMIT, || document_text(FILE, text()).unwrap_err());
    assert_eq!(too_large.code, codes::MR0003);
}

criterion_group!(benches, check_generated, document);
criterion_main!(benches);
