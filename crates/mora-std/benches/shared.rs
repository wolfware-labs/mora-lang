//! Benchmarks of the storage where the standard library is loaded once
//! (`mora_std::SharedStd`).
//!
//! - `shared/new` times `SharedStd::new`: a fresh storage and the inputs of
//!   the standard library's files and project, none of them parsed, as a
//!   process that shares the storage makes once.
//! - `shared/db` times `SharedStd::db`: a database on that storage, which
//!   each case of a test kit makes.
//!
//! `cargo bench -p mora-std --bench shared`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use mora_span::{FileId, SourceFile, SourceText};
use mora_std::{FILES, SharedStd};

/// A database of the benchmarks: a storage and nothing else.
#[salsa::db]
#[derive(Clone)]
struct Db {
    storage: salsa::Storage<Self>,
}

#[salsa::db]
impl salsa::Database for Db {}

#[salsa::db]
impl mora_span::Db for Db {}

/// A storage with the standard library loaded, its files numbered from 0.
fn shared() -> SharedStd<Db> {
    let mut next = 0;
    SharedStd::new(
        |storage| Db { storage },
        move |db, path, text| {
            let id = FileId::new(next);
            next += 1;
            let text = SourceText::new(text.to_owned()).unwrap();
            SourceFile::new(db, id, path.to_owned(), text)
        },
    )
}

fn storage(c: &mut Criterion) {
    let mut group = c.benchmark_group("shared");
    group.bench_function("new", |b| b.iter(|| black_box(shared())));
    let shared = shared();
    group.bench_function("db", |b| b.iter(|| black_box(shared.db())));
    group.finish();
}

/// The storage holds every embedded file, so `shared/new` makes them all.
fn check_generated(_: &mut Criterion) {
    let shared = shared();
    let db = shared.db();
    assert_eq!(shared.std().files(&db).len(), FILES.len());
    assert_eq!(shared.files() as usize, FILES.len());
}

criterion_group!(benches, check_generated, storage);
criterion_main!(benches);
