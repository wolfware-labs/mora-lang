//! Benchmarks of the linker driver (§14.14).
//!
//! - `command/<flavor>` times [`mora_link::command`] for one target of each
//!   linker flavor (`ld.lld` for `x86_64-linux`, `lld-link` for
//!   `x86_64-windows`, `ld64` for `aarch64-macos`), on two objects and the
//!   libraries each runtime build records: it reads the toolchain's
//!   `libmora_rt.libs` and builds the line, as every `mora build` does once.
//!   `command/ld.lld-static` covers the fixed-address `riscv64gc-linux` line.
//!   The linker run itself is an external process and is not measured.
//!   `command/ld64-with-dsymutil` adds the `dsymutil` line a macOS link with
//!   line tables runs after it.
//! - `libs/parse` times reading the six libraries the `gnullvm` runtime
//!   records, the longest of the three lists, from the text of the file.
//!
//! `cargo bench -p mora-link --bench link`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};

use criterion::{Criterion, criterion_group, criterion_main};
use mora_link::{Host, LinkJob, MacosSdk, Toolchain, command, dsymutil, recorded_libs};
use mora_target::{Executable, LIBS_FILE, LinkerFlavor, RuntimeBuild, Target};

/// What the `gnullvm` runtime build records, the fixture of the tests.
const GNULLVM_LIBS: &str = include_str!("../tests/link/libs/gnullvm.libs");

/// The recorded libraries of each flavor's runtime build.
fn recorded(flavor: LinkerFlavor) -> &'static str {
    match flavor {
        LinkerFlavor::LdLld => include_str!("../tests/link/libs/musl.libs"),
        LinkerFlavor::LldLink => GNULLVM_LIBS,
        LinkerFlavor::Ld64 => include_str!("../tests/link/libs/darwin.libs"),
        LinkerFlavor::WasmLd => "",
    }
}

/// The host facts a native link of `target` reads.
fn host(target: &Target) -> Host {
    match target.linker.flavor {
        LinkerFlavor::Ld64 => Host {
            sdk: Some(MacosSdk {
                path: PathBuf::from("/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk"),
                version: "15.2".to_owned(),
            }),
            windows: false,
        },
        LinkerFlavor::LldLink => Host {
            sdk: None,
            windows: true,
        },
        LinkerFlavor::LdLld | LinkerFlavor::WasmLd => Host::default(),
    }
}

fn commands(c: &mut Criterion) {
    let lib = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mora-link-bench/lib");
    let project = lib.with_file_name("project");
    let objects = [project.join("main.o"), project.join("util.o")];
    let output = project.join("main");
    let mut group = c.benchmark_group("command");
    for name in [
        "x86_64-linux",
        "riscv64gc-linux",
        "x86_64-windows",
        "aarch64-macos",
    ] {
        let target = Target::builtin(name).unwrap();
        let rt = lib.join("rt").join(name);
        fs::create_dir_all(&rt).unwrap();
        fs::write(rt.join(LIBS_FILE), recorded(target.linker.flavor)).unwrap();
        let toolchain = Toolchain::at(&lib);
        let host = host(&target);
        let job = LinkJob {
            target: &target,
            objects: &objects,
            output: &output,
            build: RuntimeBuild::Release,
            dsym: None,
        };
        assert!(command(&toolchain, &job, &host).unwrap().args.len() > 10);
        let flavor = match target.linker.flavor {
            LinkerFlavor::LdLld if target.linker.executable == Some(Executable::Static) => {
                "ld.lld-static"
            }
            LinkerFlavor::LdLld => "ld.lld",
            LinkerFlavor::LldLink => "lld-link",
            LinkerFlavor::Ld64 => "ld64",
            LinkerFlavor::WasmLd => "wasm-ld",
        };
        group.bench_function(flavor, |b| {
            b.iter(|| {
                black_box(
                    command(black_box(&toolchain), black_box(&job), black_box(&host)).unwrap(),
                )
            });
        });
        if target.linker.flavor == LinkerFlavor::Ld64 {
            // The line that follows the link on macOS, with the debug bundle.
            let dsym = project.join("main.dSYM");
            let job = LinkJob {
                dsym: Some(&dsym),
                ..job
            };
            assert!(dsymutil(&toolchain, &job).unwrap().is_some());
            group.bench_function("ld64-with-dsymutil", |b| {
                b.iter(|| {
                    let job = black_box(&job);
                    let link = command(black_box(&toolchain), job, black_box(&host)).unwrap();
                    black_box((link, dsymutil(black_box(&toolchain), job).unwrap()))
                });
            });
        }
    }
    group.finish();
}

fn libs(c: &mut Criterion) {
    let path = Path::new("rt/x86_64-windows").join(LIBS_FILE);
    assert_eq!(recorded_libs(&path, GNULLVM_LIBS).unwrap().len(), 6);
    let mut group = c.benchmark_group("libs");
    group.bench_function("parse", |b| {
        b.iter(|| black_box(recorded_libs(black_box(&path), black_box(GNULLVM_LIBS)).unwrap()));
    });
    group.finish();
}

fn beside(c: &mut Criterion) {
    let root = std::env::temp_dir();
    let executable = root.join("bin").join("mora");
    let toolchain = Toolchain::beside(&executable).unwrap();
    assert_eq!(toolchain.lib, root.join("lib"));
    c.bench_function("toolchain/beside", |b| {
        b.iter(|| black_box(Toolchain::beside(black_box(&executable)).unwrap()));
    });
}

criterion_group!(benches, commands, libs, beside);
criterion_main!(benches);
