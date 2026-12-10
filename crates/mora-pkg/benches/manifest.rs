//! Manifest reading for minimal, full, and misspelled configurations.

#![allow(clippy::unwrap_used)]

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use mora_pkg::Manifest;
use mora_span::{FileId, SourceText};

fn manifest(c: &mut Criterion) {
    const FILE: FileId = FileId::new(0);
    const MINIMAL: &str = "[project]\nname = 'sample'\n";
    const FULL: &str = "[project]\nname = 'sample'\nversion = '1.2.3'\nkind = 'app'\n\
                       namespace = 'Demo.Sample'\nentry = 'src/Main.mr'\n\
                       [profile.dev]\noverflow-checks = false\nruntime = 'release'\ndebug-info = 'lines'\n\
                       [profile.release]\noverflow-checks = true\nruntime = 'debug'\ndebug-info = 'full'\n";
    const UNKNOWN: &str = "[project]\nname = 'sample'\nnamsepace = 'Demo'\nversoin = '1.2.3'\n\
                          [profile.dev]\nRuntime = 'debug'\n";
    let mut group = c.benchmark_group("manifest");
    for (name, input) in [("minimal", MINIMAL), ("full", FULL)] {
        let text = SourceText::new(input.to_owned()).unwrap();
        let parsed = Manifest::parse(&text, FILE).unwrap();
        assert_eq!(parsed.name, "sample");
        assert_eq!(parsed.version.is_some(), name == "full");
        group.bench_function(name, |b| {
            b.iter(|| black_box(Manifest::parse(black_box(&text), FILE)))
        });
    }
    let text = SourceText::new(UNKNOWN.to_owned()).unwrap();
    let diagnostics = Manifest::parse(&text, FILE).unwrap_err();
    assert_eq!(diagnostics.len(), 3);
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code.to_string() == "MR0500")
    );
    group.bench_function("unknown-keys", |b| {
        b.iter(|| black_box(Manifest::parse(black_box(&text), FILE)))
    });
    group.finish();
}

criterion_group!(benches, manifest);
criterion_main!(benches);
