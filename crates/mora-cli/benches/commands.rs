//! Checking, building and running a one-file project, converting a child status
//! and demangling a symbol.

#![allow(clippy::unwrap_used)]

use std::ffi::OsString;
use std::fs;
use std::hint::black_box;
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mora_cli::{MessageFormat, OutputOptions, ProjectCommand, demangle, exit_code_of, run_project};
use mora_test_support::Scratch;

#[path = "../tests/support/mod.rs"]
mod support;

fn commands(c: &mut Criterion) {
    let root = Scratch::in_temp("mora-bench-cli-check");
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

    let symbol = OsString::from("_M8UsersApi9UserStore18Add(UsersApi.User)E");
    let text = OsString::from("not a mangled symbol");
    assert_eq!(demangle(&symbol), b"UsersApi.UserStore.Add(UsersApi.User)");
    assert_eq!(demangle(&text), b"not a mangled symbol");
    c.bench_function("commands/demangle", |b| {
        b.iter(|| black_box(demangle(black_box(&symbol))))
    });
    c.bench_function("commands/demangle-unchanged", |b| {
        b.iter(|| black_box(demangle(black_box(&text))))
    });
}

fn build_and_run(c: &mut Criterion) {
    let override_lib = std::env::var_os("MORA_LIB").filter(|path| !path.is_empty());
    let lib = support::development_lib(override_lib.as_deref().map(Path::new)).unwrap();
    let root = Scratch::in_temp("mora-bench-cli-build");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("mora.toml"), "[project]\nname = 'sample'\n").unwrap();
    fs::write(
        root.join("src/Program.mr"),
        "Console.WriteLine(\"Hello, world!\");\n",
    )
    .unwrap();

    // Builds keep their cache key in a folder of their own, not the user's.
    let cache_home = Scratch::in_temp("mora-bench-cli-cache-home");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(cache_home.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let command = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mora"));
        command
            .current_dir(root.path())
            .env("MORA_LIB", &lib)
            .env("HOME", cache_home.path())
            .env("XDG_CACHE_HOME", cache_home.path())
            .args(args);
        command
    };
    let repl = ["repl"];
    let output = command(&repl).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        output.stderr,
        b"error: `mora repl` is not implemented yet\n"
    );
    c.bench_function("commands/unimplemented", |b| {
        b.iter(|| {
            let status = command(black_box(&repl))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            black_box(status)
        })
    });

    let built = root.join("target/dev");
    for (case, args, artifact) in [
        ("commands/build-hello", &["build"][..], None),
        (
            "commands/build-hello-obj",
            &["build", "--emit", "obj"][..],
            Some("sample.o"),
        ),
        (
            "commands/build-hello-mir",
            &["build", "--emit", "mir"][..],
            Some("sample.mir"),
        ),
        (
            "commands/build-hello-clif",
            &["build", "--emit", "clif"][..],
            Some("sample.clif"),
        ),
        ("commands/run-hello", &["run"][..], None),
    ] {
        let output = command(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            built
                .join(format!("sample{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        );
        if let Some(artifact) = artifact {
            assert!(built.join(artifact).is_file());
        }
        if args == ["run"] {
            assert_eq!(
                String::from_utf8(output.stdout).unwrap().trim_end(),
                "Hello, world!"
            );
        }
        c.bench_function(case, |b| {
            b.iter(|| {
                let status = command(black_box(args))
                    .stdout(Stdio::null())
                    .status()
                    .unwrap();
                assert!(status.success(), "{status}");
                black_box(status)
            })
        });
    }
}

fn fix_project(name: &str) -> Scratch {
    let root = Scratch::in_temp(name);
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("mora.toml"),
        "[project]\nname = 'sample'\nkind = 'lib'\n",
    )
    .unwrap();
    root
}

fn apply_fix(root: &Path, format: MessageFormat, output: &mut (dyn io::Write + Send)) -> i32 {
    run_project(
        root,
        ProjectCommand::Fix(Default::default()),
        OutputOptions {
            format,
            color: false,
            verbose: false,
        },
        output,
    )
}

fn fix_safe(c: &mut Criterion) {
    let root = fix_project("mora-bench-cli-fix");
    let path = root.join("src/Program.mr");
    let restore = || fs::write(&path, "struct Q { public public X: int; }\n").unwrap();
    let apply = || apply_fix(root.path(), MessageFormat::Human, &mut io::sink());
    restore();
    assert_eq!(apply(), 0);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "struct Q { public X: int; }\n"
    );
    c.bench_function("commands/fix-safe", |b| {
        b.iter_batched(
            restore,
            |()| assert_eq!(apply(), 0),
            BatchSize::PerIteration,
        );
    });
}

fn fix_safe_waits(c: &mut Criterion) {
    let root = fix_project("mora-bench-cli-fix-waits");
    let path = root.join("src/Program.mr");
    let restore = || fs::write(&path, "struct Q { public public public X: int; }\n").unwrap();
    let apply = || apply_fix(root.path(), MessageFormat::Human, &mut io::sink());
    restore();
    let mut output = Vec::new();
    assert_eq!(apply_fix(root.path(), MessageFormat::Json, &mut output), 0);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "struct Q { public X: int; }\n"
    );
    let waits = serde_json::Deserializer::from_slice(&output)
        .into_iter::<serde_json::Value>()
        .map(Result::unwrap)
        .filter(|outcome| {
            outcome["applied"] == false
                && outcome["reason"] == "waits for a fix selected earlier in this round"
        })
        .count();
    assert_eq!(waits, 1);
    c.bench_function("commands/fix-safe-waits", |b| {
        b.iter_batched(
            restore,
            |()| assert_eq!(apply(), 0),
            BatchSize::PerIteration,
        );
    });
}

criterion_group!(benches, commands, build_and_run, fix_safe, fix_safe_waits);
criterion_main!(benches);
