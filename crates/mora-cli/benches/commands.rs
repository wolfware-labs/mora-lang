//! A real check of a one-file project and conversion of a child status.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::hint::black_box;
use std::io;
use std::process::ExitStatus;

use criterion::{Criterion, criterion_group, criterion_main};
use mora_cli::{MessageFormat, OutputOptions, ProjectCommand, exit_code_of, run_project};
use mora_test_support::Scratch;

fn commands(c: &mut Criterion) {
    let parent = std::env::temp_dir().canonicalize().unwrap();
    let root = Scratch::new(parent, "mora-bench-cli-check");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("mora.toml"), "[project]\nname = 'sample'\n").unwrap();
    fs::write(
        root.join("src/Program.mr"),
        "Console.WriteLine(\"Hello, world!\");\n",
    )
    .unwrap();
    let opts = OutputOptions {
        format: MessageFormat::Human,
        color: false,
        verbose: false,
    };
    let check = |options| {
        run_project(
            black_box(root.path()),
            ProjectCommand::Check,
            options,
            &mut io::sink(),
        )
    };
    let verbose = OutputOptions {
        verbose: true,
        ..opts
    };
    assert_eq!(check(opts), 0);
    assert_eq!(check(verbose), 0);
    assert!(!root.join("target").exists());
    c.bench_function("commands/check-hello", |b| {
        b.iter(|| black_box(check(opts)))
    });
    c.bench_function("commands/check-hello-verbose", |b| {
        b.iter(|| black_box(check(verbose)))
    });

    fs::write(root.join("src/Program.mr"), "return unknown;\n").unwrap();
    assert_eq!(check(verbose), 1);
    c.bench_function("commands/check-diagnostics", |b| {
        b.iter(|| black_box(check(verbose)))
    });

    #[cfg(unix)]
    let status = {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(17 << 8)
    };
    #[cfg(windows)]
    let status = {
        use std::os::windows::process::ExitStatusExt;
        ExitStatus::from_raw(17)
    };
    assert_eq!(exit_code_of(status), 17);
    c.bench_function("commands/exit-code", |b| {
        b.iter(|| black_box(exit_code_of(black_box(status))))
    });
}

criterion_group!(benches, commands);
criterion_main!(benches);
