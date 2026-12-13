//! Benchmarks of symbol demangling (§13.7), the work of `mora demangle` and
//! of the backtrace printer on each frame.
//!
//! - `demangle/*` time `mora_rt_core::symbol::demangle` and the write of the
//!   name into a stack buffer, on a short symbol (`UsersApi.Main`), on a long
//!   one of eight segments with a hash, and on an invalid one that the check
//!   refuses at its last byte, which is the longest the refusal can take.
//! - `backtrace-text/*` time the backtrace printer's text, through the hidden
//!   `mora_rt::backtrace_text`, at a stack of 8 and of 64 frames below one
//!   frame whose symbol is a mangled Mora name. The printer symbolizes each
//!   frame, so this is the cost of a panic's backtrace.
//!
//! `cargo bench -p mora-rt --bench symbols`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// The frame below the stack takes a mangled name as its symbol, which needs
// `export_name`, in a benchmark of `mora-rt`, a crate allowed `unsafe` code
// (CONTRIBUTING.md).
#![allow(unsafe_code)]

use std::fmt::Write;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use mora_rt_core::line::Line;
use mora_rt_core::symbol::demangle;

/// A symbol of the entry point of a project.
const SHORT: &[u8] = b"_M8UsersApi4MainE";

/// A symbol of eight segments, with a hash.
const LONG: &[u8] = b"_M8UsersApi9UserStore5Store18Add(UsersApi.User)9top-level6Helper18file(src/Tools.mr)11Helper(int)H0123456789abcdefE";

/// `LONG` with its last byte changed, so the check reads all of it first.
const INVALID: &[u8] = b"_M8UsersApi9UserStore5Store18Add(UsersApi.User)9top-level6Helper18file(src/Tools.mr)11Helper(int)H0123456789abcdefF";

fn demangle_symbols(c: &mut Criterion) {
    let mut group = c.benchmark_group("demangle");
    for (name, symbol, valid) in [
        ("short", SHORT, true),
        ("long", LONG, true),
        ("invalid", INVALID, false),
    ] {
        assert_eq!(demangle(symbol).is_some(), valid, "{name}");
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut line = Line::new();
                match demangle(black_box(symbol)) {
                    Some(name) => write!(line, "{name}").unwrap(),
                    None => line.write_str("unchanged").unwrap(),
                }
                black_box(line.finish().len())
            });
        });
    }
    group.finish();
}

/// A function whose symbol is the mangled name of `UsersApi.Program.Main`,
/// which calls `then`.
#[inline(never)]
#[unsafe(export_name = "_M8UsersApi7Program4MainE")]
fn mora_main(then: fn() -> String) -> String {
    black_box(then())
}

/// The text of a backtrace with `depth` frames of this function above the
/// call, below the Mora frame.
#[inline(never)]
fn nest(depth: usize) -> String {
    if depth == 0 {
        mora_main(mora_rt::backtrace_text)
    } else {
        black_box(nest(black_box(depth - 1)))
    }
}

fn backtrace_text(c: &mut Criterion) {
    let mut group = c.benchmark_group("backtrace-text");
    // Each run symbolizes the stack, which takes milliseconds.
    group.sample_size(10);
    for (name, depth) in [("8", 8), ("64", 64)] {
        let text = nest(depth);
        assert!(text.contains(": UsersApi.Program.Main\n"), "{text}");
        assert!(text.lines().count() > depth, "{name}");
        group.bench_function(name, |b| b.iter(|| black_box(nest(black_box(depth)))));
    }
    group.finish();
}

criterion_group!(benches, demangle_symbols, backtrace_text);
criterion_main!(benches);
