//! Applying 100 edits to the source used by the rendering benchmarks.

#![allow(clippy::unwrap_used)]

mod common;

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use mora_diag::{TextEdit, apply_edits};
use mora_span::{FileId, Span, TextRange, TextSize};

fn apply(c: &mut Criterion) {
    let text = common::text();
    let edits: Vec<_> = text
        .match_indices("Store")
        .map(|(at, name)| {
            let range = TextRange::at(TextSize::try_from(at).unwrap(), TextSize::of(name));
            TextEdit::replace(Span::new(FileId::new(0), range), "Shop")
        })
        .collect();
    assert_eq!(edits.len(), 100);
    let edits: Vec<_> = edits.iter().collect();
    assert_eq!(
        apply_edits(&text, &edits).unwrap(),
        text.replace("Store", "Shop")
    );
    c.bench_function("fix/apply", |b| {
        b.iter(|| apply_edits(black_box(&text), black_box(&edits)).unwrap());
    });
}

criterion_group!(benches, apply);
criterion_main!(benches);
