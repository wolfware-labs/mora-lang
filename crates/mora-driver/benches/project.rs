//! Project discovery, build folders and a fresh driver session for one small app.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::hint::black_box;
use std::path::Path;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mora_driver::{
    Artifact, BuildError, BuildFolders, Database, DiskBuild, ProfileName, Session, Sidecars,
    TargetChoice, discover, find_project, on_compiler_stack,
};
use mora_link::Toolchain;
use mora_pkg::Manifest;
use mora_span::{FileId, SourceText};
use mora_target::{ObjectFormat, RuntimeBuild, Target};
use mora_test_support::Scratch;

const MANIFEST: &str = "[project]\nname = 'sample'\n";
const HELLO: &str = "Console.WriteLine(\"Hello, world!\");\n";

fn sources(c: &mut Criterion) {
    let mut group = c.benchmark_group("discover");
    for count in [10, 100] {
        let root = Scratch::in_temp(&format!("mora-bench-discover-{count}"));
        fs::create_dir(root.join("src")).unwrap();
        for index in 0..count {
            fs::write(root.join(format!("src/F{index:03}.mr")), "Helper() {}\n").unwrap();
        }
        let setup = || {
            let mut db = Database::new();
            let manifest = db
                .file("mora.toml", "mora.toml", SourceText::default())
                .id(&db);
            (db, manifest)
        };
        let run = |(mut db, manifest)| discover(&mut db, black_box(root.path()), manifest).unwrap();
        let parsed = run(setup());
        assert_eq!(parsed.files.len(), count);
        assert!(parsed.diagnostics.is_empty());
        group.bench_function(format!("{count}-files"), |b| {
            b.iter_batched(
                setup,
                |inputs| black_box(run(inputs)),
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

/// `BuildFolders::publish` or `BuildFolders::publish_for_run`.
type Publish = fn(
    &BuildFolders,
    mora_driver::WorkFolder,
    &str,
    ObjectFormat,
    Sidecars,
) -> Result<mora_driver::BuiltProject, mora_driver::BuildError>;

fn output(c: &mut Criterion) {
    let root = Scratch::in_temp("mora-bench-build-folders");
    let prepare = || BuildFolders::prepare(black_box(root.path()), ProfileName::Dev, None).unwrap();
    let folders = prepare();
    let setup = |emitted: &[Artifact]| {
        let work = folders.work_folder().unwrap();
        let executable = Artifact::Executable(ObjectFormat::Elf);
        fs::write(
            work.path().join(executable.file_name("sample")),
            b"completed output",
        )
        .unwrap();
        for artifact in emitted {
            let path = work.path().join(artifact.file_name("sample"));
            if *artifact == Artifact::Debug {
                fs::create_dir(&path).unwrap();
                fs::write(path.join("Info"), b"completed output").unwrap();
            } else {
                fs::write(path, b"completed output").unwrap();
            }
        }
        work
    };
    let publish = |publish: Publish, work, emitted: &[Artifact]| {
        publish(
            &folders,
            work,
            black_box("sample"),
            ObjectFormat::Elf,
            Sidecars::new(emitted.iter().copied()),
        )
        .unwrap()
    };

    c.bench_function("build_folders/prepare", |b| b.iter(|| black_box(prepare())));
    // The build's own prune: each iteration finds eight work folders left by
    // killed builds, as a run interrupted several times would leave.
    c.bench_function("build_folders/prepare-abandoned-work", |b| {
        b.iter_batched(
            || {
                for index in 0..8 {
                    let work = root.join(format!("target/mora/tmp/999999-{index}"));
                    fs::create_dir_all(work.join(".run")).unwrap();
                    fs::write(work.join(".lock"), b"").unwrap();
                    fs::write(work.join("sample.o"), b"completed output").unwrap();
                    fs::write(work.join(".run/sample"), b"completed output").unwrap();
                }
            },
            |()| black_box(prepare()),
            BatchSize::PerIteration,
        );
    });
    assert_eq!(prepare().kept_backups(), Some(&[][..]));
    // The same prune when eight folders hold a backup, which it keeps and
    // names on every build until the user removes them (§17.3).
    let kept_root = Scratch::in_temp("mora-bench-build-folders-kept");
    for index in 0..8 {
        let work = kept_root.join(format!("target/mora/tmp/999999-{index}"));
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join(".lock"), b"").unwrap();
        fs::write(work.join(".previous"), b"replaced output").unwrap();
    }
    let prepare_kept =
        || BuildFolders::prepare(black_box(kept_root.path()), ProfileName::Dev, None).unwrap();
    assert_eq!(prepare_kept().kept_backups().map(<[_]>::len), Some(8));
    c.bench_function("build_folders/prepare-kept-backups", |b| {
        b.iter(|| black_box(prepare_kept()));
    });
    for (name, emitted, how) in [
        (
            "build_folders/publish",
            &[][..],
            BuildFolders::publish as Publish,
        ),
        (
            "build_folders/publish-obj",
            &[Artifact::Object],
            BuildFolders::publish,
        ),
        (
            "build_folders/publish-mir",
            &[Artifact::Mir],
            BuildFolders::publish,
        ),
        (
            "build_folders/publish-for-run",
            &[],
            BuildFolders::publish_for_run,
        ),
        // Two sidecars, one a folder, each replacing the last build's.
        (
            "build_folders/publish-two-sidecars",
            &[Artifact::Object, Artifact::Debug],
            BuildFolders::publish,
        ),
        // The debug folder is copied beside the run's copy of the executable.
        (
            "build_folders/publish-for-run-debug",
            &[Artifact::Debug],
            BuildFolders::publish_for_run,
        ),
    ] {
        let published = publish(how, setup(emitted), emitted);
        assert_eq!(published.output(), root.join("target/dev/sample"));
        assert_eq!(
            fs::read(published.executable()).unwrap(),
            b"completed output"
        );
        for artifact in emitted {
            let sidecar = root.join("target/dev").join(artifact.file_name("sample"));
            let sidecar = if *artifact == Artifact::Debug {
                sidecar.join("Info")
            } else {
                sidecar
            };
            assert_eq!(fs::read(sidecar).unwrap(), b"completed output");
        }
        c.bench_function(name, |b| {
            b.iter_batched(
                || setup(emitted),
                |work| black_box(publish(how, work, emitted)),
                BatchSize::PerIteration,
            );
        });
    }
}

fn session(c: &mut Criterion) {
    let root = Scratch::in_temp("mora-bench-session");
    let third = root.join("src/child/deeper");
    fs::create_dir_all(&third).unwrap();
    // The search climbs through a group-writable folder only for the user's
    // private group (folder table row 1, §17.11); an umask of 002 must not decide what it finds.
    #[cfg(unix)]
    for folder in [root.path(), &root.join("src"), &root.join("src/child")] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(root.join("mora.toml"), MANIFEST).unwrap();
    fs::write(root.join("src/Program.mr"), HELLO).unwrap();
    for (name, current) in [
        ("find-project/here", root.path()),
        ("find-project/three-up", third.as_path()),
    ] {
        assert_eq!(find_project(current).unwrap(), root.path());
        c.bench_function(name, |b| {
            b.iter(|| black_box(find_project(black_box(current)).unwrap()));
        });
    }

    // A search through an ancestor its group can write asks whether the group
    // is the user's private group (the group and user databases) and, on
    // Linux, whether the folder has an access ACL (folder table row 1, §17.11). Either answer is
    // fine here: the work of asking is what is measured.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let shared = Scratch::in_temp("mora-bench-group-check");
        let child = shared.join("child");
        fs::create_dir(&child).unwrap();
        fs::write(shared.join("mora.toml"), MANIFEST).unwrap();
        fs::set_permissions(shared.path(), fs::Permissions::from_mode(0o775)).unwrap();
        c.bench_function("find-project/group-check", |b| {
            b.iter(|| black_box(find_project(black_box(&child)).is_ok()));
        });
    }

    fn check(path: &Path) -> usize {
        on_compiler_stack(|| Session::open(path).unwrap().check().len()).unwrap()
    }
    assert_eq!(check(root.path()), 0);
    c.bench_function("session/hello", |b| {
        b.iter(|| black_box(check(black_box(root.path()))))
    });

    // A build that stops on a program error before it prepares the folders,
    // with eight work folders that hold a backup: it still finds and names
    // them, with a scan that changes nothing (§17.3).
    let failing = Scratch::in_temp("mora-bench-session-kept");
    fs::create_dir(failing.join("src")).unwrap();
    fs::write(failing.join("mora.toml"), MANIFEST).unwrap();
    fs::write(failing.join("src/Program.mr"), "let x = y;\n").unwrap();
    for index in 0..8 {
        let work = failing.join(format!("target/mora/tmp/999999-{index}"));
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join(".previous"), b"replaced output").unwrap();
    }
    let host = Target::host().unwrap();
    let toolchain = Toolchain::at(failing.join("no-toolchain"));
    let build_failing = || {
        on_compiler_stack(|| {
            let report = Session::open(black_box(failing.path()))
                .unwrap()
                .build(DiskBuild {
                    target: TargetChoice::Host(&host),
                    profile: ProfileName::Dev,
                    emit: None,
                    toolchain: &toolchain,
                    keep_for_run: false,
                });
            assert!(matches!(report.result, Err(BuildError::Program(_))));
            report.kept_backups.len()
        })
        .unwrap()
    };
    assert_eq!(build_failing(), 8);
    c.bench_function("session/program-error-kept-backups", |b| {
        b.iter(|| black_box(build_failing()))
    });

    let settings = format!(
        "{MANIFEST}\n[profile.dev]\noverflow-checks = false\nruntime = 'release'\ndebug-info = 'none'\n"
    );
    let manifest = Manifest::parse(&SourceText::new(settings).unwrap(), FileId::new(0)).unwrap();
    let apply = || {
        ProfileName::Dev
            .defaults()
            .with_manifest(black_box(&manifest))
    };
    let profile = apply();
    assert_eq!(profile.runtime, RuntimeBuild::Release);
    assert!(!profile.settings.overflow_checks);
    assert!(!profile.settings.line_tables);
    c.bench_function("profile/runtime-and-overflow", |b| {
        b.iter(|| black_box(apply()))
    });
}

fn mir_artifact(c: &mut Criterion) {
    bench_mir_body(
        c,
        "session/emit-mir-body",
        "Main(): int { return 7; }\n",
        &["Sample.Main"],
    );
    bench_mir_body(
        c,
        "session/emit-mir-body-literals",
        r#"Main(): int {
    let text = "plain é \u{202e} text";
    let mark = '\u{200b}';
    return 7;
}
"#,
        &[r"plain é \u{202e} text", r"\u{200b}"],
    );
}

fn bench_mir_body(c: &mut Criterion, name: &str, source: &str, expected: &[&str]) {
    let mut db = Database::new();
    let project = mora_driver::load(
        &mut db,
        mora_driver::ProjectInput {
            name: "sample".to_owned(),
            namespace: None,
            kind: mora_span::ProjectKind::App,
            entry: "src/Program.mr".to_owned(),
            files: vec![mora_driver::ProjectFile {
                path: "src/Program.mr".to_owned(),
                shown: "src/Program.mr".to_owned(),
                bytes: source.as_bytes().to_vec(),
            }],
            name_span: None,
            namespace_span: None,
        },
    )
    .unwrap()
    .project();
    let program = mora_codegen::Program::collect(&db, project, &mora_codegen::MirSource).unwrap();
    assert_eq!(program.functions().len(), 1);
    let main = program.function(program.entry());
    let dump = || {
        let mut text = String::new();
        mora_mir::write_body_in(&mut text, &db, main.key.file, black_box(main.body));
        text
    };
    let text = dump();
    for part in expected {
        assert!(text.contains(part), "{name}: {text}");
    }
    c.bench_function(name, |b| b.iter(|| black_box(dump())));
}

fn select_fixes(c: &mut Criterion) {
    use mora_diag::{Diagnostic, Files, Fix, Label, TextEdit, codes};
    use mora_driver::test_support::select_fixes_for_bench;
    use mora_span::{Span, TextRange, TextSize};

    let mut files = Files::new();
    let declaration = "public public class A {}\n";
    let file = files.add("src/Main.mr", declaration.repeat(1_000));
    let line = TextSize::of(declaration);
    let diagnostics: Vec<_> = (0u32..1_000)
        .map(|i| {
            let start = TextSize::new(i * u32::from(line));
            let span = Span::new(file, TextRange::at(start, TextSize::of("public ")));
            let diagnostic =
                Diagnostic::error(codes::MR0111, "repeated modifier", Label::unlabeled(span));
            if i % 2 == 0 {
                diagnostic.with_fix(Fix::safe("remove it", vec![TextEdit::replace(span, "")]))
            } else {
                diagnostic
            }
        })
        .collect();
    assert_eq!(select_fixes_for_bench(&diagnostics, &files), (500, 0));
    c.bench_function("fix/select", |b| {
        b.iter(|| select_fixes_for_bench(black_box(&diagnostics), &files));
    });

    let touching: Vec<_> = (0u32..1_000)
        .flat_map(|i| {
            let start = TextSize::new(i * u32::from(line));
            let span = Span::new(file, TextRange::at(start, TextSize::of("public ")));
            let diagnostic = |message, edit: TextEdit| {
                let label = Label::unlabeled(edit.span);
                Diagnostic::error(codes::MR0111, "repeated modifier", label)
                    .with_fix(Fix::safe(message, vec![edit]))
            };
            [
                diagnostic("remove it", TextEdit::replace(span, "")),
                diagnostic("insert", TextEdit::insert(file, span.range.end(), "x")),
            ]
        })
        .collect();
    assert_eq!(select_fixes_for_bench(&touching, &files), (1_000, 1_000));
    c.bench_function("fix/select-waits", |b| {
        b.iter(|| select_fixes_for_bench(black_box(&touching), &files));
    });
}

fn replace_unchanged(c: &mut Criterion) {
    use mora_driver::test_support::replace_unchanged_for_bench;

    let root = Scratch::in_temp("mora-bench-replace");
    let name = std::ffi::OsStr::new("main.mr");
    let path = root.join(name);
    let expected = HELLO.repeat(1_000);
    let new = expected.replace("Hello", "Hi");
    c.bench_function("fix/replace-unchanged", |b| {
        b.iter_batched(
            || fs::write(&path, &expected).unwrap(),
            |()| {
                replace_unchanged_for_bench(&root, name, expected.as_bytes(), new.as_bytes())
                    .unwrap()
            },
            BatchSize::PerIteration,
        );
    });
}

fn replace_missing(c: &mut Criterion) {
    use mora_driver::test_support::CheckedSourceForBench;

    let root = Scratch::in_temp("mora-bench-replace-missing");
    let name = std::ffi::OsStr::new("main.mr");
    let path = root.join(name);
    let expected = HELLO.repeat(1_000);
    let new = expected.replace("Hello", "Hi");
    fs::write(&path, &expected).unwrap();
    let checked = CheckedSourceForBench::of(&root, name, expected.as_bytes()).unwrap();
    fs::remove_file(&path).unwrap();

    let changed = checked.replace(&root, name, new.as_bytes()).unwrap_err();
    assert_eq!(changed.to_string(), "Changed");
    assert!(!path.exists());
    c.bench_function("fix/replace-missing", |b| {
        b.iter(|| {
            checked
                .replace(&root, black_box(name), black_box(new.as_bytes()))
                .unwrap_err()
        });
    });
}

fn fix_project(c: &mut Criterion) {
    use mora_driver::{FixRequest, fix};

    let root = Scratch::in_temp("mora-bench-fix");
    fs::write(root.join("mora.toml"), MANIFEST).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let path = root.join("src/Program.mr");
    let source: String = (0..50)
        .map(|i| format!("public public class C{i} {{}}\n"))
        .collect();
    let restore = || fs::write(&path, &source).unwrap();
    let apply = || {
        on_compiler_stack(|| {
            let report = fix(&root, FixRequest::default());
            let applied = report
                .outcomes
                .iter()
                .filter(|outcome| outcome.result.is_ok())
                .count();
            (applied, report.last_check.is_ok())
        })
        .unwrap()
    };
    restore();
    assert_eq!(apply(), (50, true));
    c.bench_function("fix/project", |b| {
        b.iter_batched(restore, |()| apply(), BatchSize::PerIteration);
    });
}

fn fix_project_rounds(c: &mut Criterion) {
    use mora_diag::codes;
    use mora_driver::{FixRequest, fix};

    let root = Scratch::in_temp("mora-bench-fix-rounds");
    fs::write(root.join("mora.toml"), MANIFEST).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let path = root.join("src/Program.mr");
    let source = format!("struct Q {{ {}X: int; }}\n", "public ".repeat(17));
    let restore = || fs::write(&path, &source).unwrap();
    let apply = || {
        on_compiler_stack(|| {
            let report = fix(&root, FixRequest::default());
            let applied = report
                .outcomes
                .iter()
                .filter(|outcome| outcome.result.is_ok())
                .count();
            let remaining = report
                .last_check
                .unwrap()
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.code == codes::MR0111)
                .count();
            (applied, remaining)
        })
        .unwrap()
    };
    restore();
    assert_eq!(apply(), (15, 1));
    c.bench_function("fix/project-rounds", |b| {
        b.iter_batched(restore, |()| apply(), BatchSize::PerIteration);
    });
}

criterion_group!(
    benches,
    sources,
    output,
    session,
    mir_artifact,
    select_fixes,
    replace_unchanged,
    replace_missing,
    fix_project,
    fix_project_rounds
);
criterion_main!(benches);
