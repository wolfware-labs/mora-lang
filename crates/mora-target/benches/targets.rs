//! Benchmarks of reading a target description (§19.4).
//!
//! - `builtin/<name>` times `Target::builtin`, which parses the built-in
//!   description `name` and checks its rules, as every build does once for
//!   its target and `Target::host` does for each description it tries.
//! - `custom/refused-args` times `Target::parse` of a `--target` description
//!   whose `linker.args` holds two allowed `lld-link` arguments, then one it
//!   refuses, the path of a description that names an output.
//!
//! `cargo bench -p mora-target --bench targets`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use mora_target::{Target, builtin_names};
use mora_test_support::repo_root;

fn builtin(c: &mut Criterion) {
    let mut group = c.benchmark_group("builtin");
    for name in builtin_names() {
        group.bench_function(name, |b| {
            b.iter(|| black_box(Target::builtin(black_box(name)).unwrap().pointer_width));
        });
    }
    group.finish();
}

fn custom(c: &mut Criterion) {
    let text = std::fs::read_to_string(repo_root().join("targets/x86_64-windows.toml"))
        .unwrap()
        .replacen(
            "args = [\"-subsystem:console\", \"-stack:8388608\"]",
            "args = [\"-subsystem:console\", \"-stack:8388608\", \"/OUT:program.exe\"]",
            1,
        );
    assert!(
        Target::parse(&text)
            .unwrap_err()
            .contains("\"/OUT:program.exe\"")
    );
    let mut group = c.benchmark_group("custom");
    group.bench_function("refused-args", |b| {
        b.iter(|| black_box(Target::parse(black_box(&text)).unwrap_err().len()));
    });
    group.finish();
}

criterion_group!(benches, builtin, custom);
criterion_main!(benches);
