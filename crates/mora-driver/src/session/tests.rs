//! Disk build behavior with an isolated fixture cache.

use std::collections::HashSet;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;
use std::sync::{Arc, Mutex};

use mora_hir::body_owners;
use mora_hir::test_support::{QueryExecution, QueryPhase};
use mora_test_support::Scratch;

use super::*;
use crate::cache::{CacheContext, CacheReport};

const MANIFEST: &str = "[project]\nname = 'fixture'\n";
const APP: &str = r#"
    Run(input: int): int {
        Plus(value: int): int => value + 1;
        return Plus(input);
    }
    Console.WriteLine("fixture output");
    return Run(6);
"#;
const PHASES: [QueryPhase; 4] = [
    QueryPhase::Infer,
    QueryPhase::Waiting,
    QueryPhase::LoweredLater,
    QueryPhase::Mir,
];

struct Fixture {
    scratch: Scratch,
    root: PathBuf,
    keys: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let temp = std::env::temp_dir().canonicalize().unwrap();
        let scratch = Scratch::new(temp, name);
        fs::set_permissions(scratch.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let root = scratch.join("app");
        let keys = scratch.join("keys");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir(&keys).unwrap();
        fs::set_permissions(&keys, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("mora.toml"), MANIFEST).unwrap();
        fs::write(root.join("src/Program.mr"), APP).unwrap();
        Self {
            scratch,
            root,
            keys,
        }
    }

    fn context(&self) -> CacheContext {
        CacheContext::fixture([37; 32], self.keys.clone())
    }
}

type EventLog = Arc<Mutex<HashSet<salsa::Id>>>;

fn observed_database() -> (Database, EventLog) {
    let events = EventLog::default();
    let log = Arc::clone(&events);
    let storage = salsa::Storage::new(Some(Box::new(move |event: salsa::Event| {
        if let salsa::EventKind::DidInternValue { key, .. } = event.kind {
            log.lock().unwrap().insert(key.key_index());
        }
    })));
    (Database::with_storage(storage), events)
}

fn observed_session(root: &Path) -> (Session, EventLog) {
    let (db, events) = observed_database();
    (Session::open_with_database(root, db).unwrap(), events)
}

fn executed(session: &Session, frozen: &HashSet<salsa::Id>, project: Project) -> [bool; 4] {
    executed_in(&session.db, frozen, project)
}

fn executed_in(db: &Database, frozen: &HashSet<salsa::Id>, project: Project) -> [bool; 4] {
    PHASES.map(|phase| {
        project.files(db).iter().copied().any(|file| {
            body_owners(db, file).into_iter().any(|owner| {
                frozen.contains(&QueryExecution::new(db, phase, project, file, owner).identity())
            })
        })
    })
}

fn request<'a>(target: &'a Target, toolchain: &'a Toolchain) -> DiskBuild<'a> {
    DiskBuild {
        target,
        profile: ProfileName::Dev,
        target_in_path: false,
        emit: Some(Emit::Mir),
        toolchain,
        keep_for_run: true,
    }
}

fn toolchain(target: &Target) -> Toolchain {
    let host = mora_link::Host {
        sdk: None,
        windows: false,
    };
    let lib = mora_test_support::dev_toolchain(&target.name, &target.triple, |lib| {
        mora_link::toolchain_files(lib, target, &host).map_err(|error| error.to_string())
    })
    .unwrap();
    Toolchain::at(lib)
}

fn counts(report: &CacheReport) -> [u8; 3] {
    [report.hits, report.misses, report.rejected]
}

fn run_and_read_mir(built: &BuiltProject) -> Vec<u8> {
    let output = Command::new(built.executable()).output().unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(output.stdout, b"fixture output\n");
    let mir = fs::read(built.output().with_extension("mir")).unwrap();
    assert!(std::str::from_utf8(&mir).unwrap().contains("Plus"));
    mir
}

#[test]
fn source_cold_and_warm_disk_builds_observe_real_query_execution() {
    let fixture = Fixture::new("mora-cache-build");
    let target = Target::host().unwrap();
    let toolchain = toolchain(&target);
    let context = fixture.context();

    let (source, source_events) = observed_session(&fixture.root);
    let (cold, cold_events) = observed_session(&fixture.root);
    let (result, report) = source.build_with_cache(request(&target, &toolchain), None);
    let (built, source_notes) = result.unwrap();
    let source_mir = run_and_read_mir(&built);
    assert_eq!(counts(&report), [0, 0, 0]);
    assert_eq!(fs::read_dir(&fixture.keys).unwrap().count(), 0);
    assert!(!fixture.root.join("target/mora/std-cache").exists());

    let (result, report) = cold.build_with_cache(request(&target, &toolchain), Some(&context));
    let (built, cold_notes) = result.unwrap();
    assert_eq!(counts(&report), [0, 1, 0]);
    let cold_mir = run_and_read_mir(&built);
    assert_eq!(source_mir, cold_mir);
    assert_eq!(source_notes, cold_notes);

    let (warm, warm_events) = observed_session(&fixture.root);
    let (result, report) = warm.build_with_cache(request(&target, &toolchain), Some(&context));
    let (built, warm_notes) = result.unwrap();
    assert_eq!(counts(&report), [1, 0, 0]);
    assert_eq!(cold_mir, run_and_read_mir(&built));
    assert_eq!(cold_notes, warm_notes);

    for (session, events, expected_std) in [
        (&source, &source_events, [true; 4]),
        (&cold, &cold_events, [true; 4]),
        (&warm, &warm_events, [false; 4]),
    ] {
        let frozen = std::mem::take(&mut *events.lock().unwrap());
        let std = session.db.unlisted()[0].project;
        let app = session.loaded.as_ref().unwrap().project;
        assert_eq!(executed(session, &frozen, std), expected_std);
        assert_eq!(executed(session, &frozen, app), [true; 4]);
    }
}

#[test]
fn invalid_input_returns_its_diagnostics_without_accessing_cache_storage() {
    for refuse_sources in [false, true] {
        let fixture = Fixture::new(if refuse_sources {
            "mora-cache-refused"
        } else {
            "mora-cache-manifest"
        });
        if refuse_sources {
            let elsewhere = fixture.scratch.join("elsewhere.mr");
            fs::write(&elsewhere, APP).unwrap();
            symlink(&elsewhere, fixture.root.join("src/Linked.mr")).unwrap();
        } else {
            fs::write(fixture.root.join("mora.toml"), "[project").unwrap();
        }
        let target = Target::host().unwrap();
        let toolchain = Toolchain::at(fixture.scratch.join("missing-toolchain"));
        let context = fixture.context();
        let source = Session::open(&fixture.root).unwrap().build(
            &target,
            ProfileName::Dev,
            false,
            None,
            &toolchain,
            false,
        );
        let (cached, report) = Session::open(&fixture.root)
            .unwrap()
            .build_with_cache(request(&target, &toolchain), Some(&context));
        let (Err(BuildError::Program(source)), Err(BuildError::Program(cached))) = (source, cached)
        else {
            panic!("loading must report the project diagnostics")
        };
        assert!(!source.is_empty());
        assert_eq!(source, cached);
        assert_eq!(counts(&report), [0, 0, 0]);
        assert_eq!(fs::read_dir(&fixture.keys).unwrap().count(), 0);
        assert!(!fixture.root.join("target").exists());
    }
}

fn stored_entry(root: &Path) -> PathBuf {
    let [namespace]: [PathBuf; 1] = fs::read_dir(root.join("target/mora/std-cache"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    namespace.join("entry")
}

#[test]
fn a_second_consumer_uses_and_repairs_its_own_entry() {
    let sender = Fixture::new("mora-cache-sender");
    let receiver = Fixture::new("mora-cache-receiver");
    let target = Target::host().unwrap();
    let toolchain = toolchain(&target);
    let context = sender.context();
    let (result, report) = Session::open(&sender.root)
        .unwrap()
        .build_with_cache(request(&target, &toolchain), Some(&context));
    result.unwrap();
    assert_eq!(counts(&report), [0, 1, 0]);
    assert!(report.unavailable.is_none(), "{report:?}");

    let entry = stored_entry(&sender.root);
    let relative = entry.strip_prefix(&sender.root).unwrap();
    let copied = receiver.root.join(relative);
    let bytes = fs::read(&entry).unwrap();
    fs::create_dir_all(copied.parent().unwrap()).unwrap();
    fs::set_permissions(copied.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&copied, &bytes).unwrap();

    let request = || DiskBuild {
        profile: ProfileName::Release,
        target_in_path: true,
        emit: Some(Emit::Object),
        ..request(&target, &toolchain)
    };
    let build = || {
        Session::open(&receiver.root)
            .unwrap()
            .build_with_cache(request(), Some(&context))
    };
    let (result, report) = build();
    assert_eq!(counts(&report), [1, 0, 0]);
    let (built, _) = result.unwrap();
    assert!(
        built.output().starts_with(
            receiver
                .root
                .join("target")
                .join(&target.name)
                .join("release")
        )
    );
    assert!(
        object::File::parse(
            fs::read(built.output().with_extension("o"))
                .unwrap()
                .as_slice()
        )
        .is_ok()
    );
    assert_eq!(
        Command::new(built.executable())
            .output()
            .unwrap()
            .status
            .code(),
        Some(7)
    );
    fs::write(&copied, b"damaged entry").unwrap();
    let (result, report) = build();
    result.unwrap();
    assert_eq!(counts(&report), [0, 0, 1]);
    assert!(report.unavailable.is_none(), "{report:?}");
    assert_eq!(fs::read(&copied).unwrap(), bytes);
    assert_eq!(fs::read(&entry).unwrap(), bytes);

    let (result, report) = build();
    result.unwrap();
    assert_eq!(counts(&report), [1, 0, 0]);

    let key = sender.keys.join("mora/cache-key");
    fs::write(&key, b"short key").unwrap();
    let (result, report) = build();
    result.unwrap();
    assert_eq!(counts(&report), [0, 0, 0]);
    assert!(
        report
            .unavailable
            .unwrap()
            .contains("cache key unavailable")
    );
    assert_eq!(fs::read(&copied).unwrap(), bytes);
    assert_eq!(fs::read(&key).unwrap(), b"short key");

    fs::remove_file(&key).unwrap();
    let (result, report) = build();
    result.unwrap();
    assert_eq!(counts(&report), [0, 0, 1]);
    assert!(report.unavailable.is_none(), "{report:?}");
    assert_ne!(fs::read(&copied).unwrap(), bytes);
    assert_eq!(fs::read(&entry).unwrap(), bytes);
    assert_eq!(fs::metadata(key).unwrap().len(), 32);

    let (result, report) = build();
    result.unwrap();
    assert_eq!(counts(&report), [1, 0, 0]);
}

#[test]
fn a_different_producer_never_uses_or_replaces_the_entry_of_another() {
    use crate::cache::test_namespace;

    let fixture = Fixture::new("mora-cache-producers");
    let target = Target::host().unwrap();
    let toolchain = toolchain(&target);
    let first = CacheContext::fixture([37; 32], fixture.keys.clone());
    let second = CacheContext::fixture([38; 32], fixture.keys.clone());
    let build = |context: &CacheContext| {
        let (result, report) = Session::open(&fixture.root)
            .unwrap()
            .build_with_cache(request(&target, &toolchain), Some(context));
        result.unwrap();
        assert_eq!(report.unavailable, None);
        counts(&report)
    };
    let entries = || {
        let root = fixture.root.join("target/mora/std-cache");
        let mut entries: Vec<_> = fs::read_dir(root)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap().path();
                (entry.clone(), fs::read(entry.join("entry")).unwrap())
            })
            .collect();
        entries.sort();
        entries
    };

    assert_eq!(build(&first), [0, 1, 0]);
    let [(directory, entry)] = entries().try_into().unwrap();
    assert_eq!(directory, stored_entry(&fixture.root).parent().unwrap());
    // Another producer has a table of its own and leaves the first alone.
    assert_eq!(build(&second), [0, 1, 0]);
    let both = entries();
    assert_eq!(both.len(), 2);
    assert!(both.contains(&(directory.clone(), entry.clone())));
    assert_eq!(build(&first), [1, 0, 0]);
    assert_eq!(build(&second), [1, 0, 0]);

    // The producer is also inside the authenticated entry: the first
    // producer's bytes under the second one's name are refused, and replaced.
    let name = test_namespace([38; 32]);
    let planted = fixture.root.join("target/mora/std-cache").join(name);
    fs::write(planted.join("entry"), &entry).unwrap();
    assert_eq!(build(&second), [0, 0, 1]);
    assert_ne!(fs::read(planted.join("entry")).unwrap(), entry);
    assert_eq!(build(&second), [1, 0, 0]);
    assert_eq!(build(&first), [1, 0, 0]);
}

#[test]
fn every_damaged_entry_is_rejected_and_replaced_without_touching_anything_else() {
    use std::fs::File;

    use crate::cache::MAX_ENTRY;

    type Damage = fn(&Path, &Path, &[u8]);
    let cases: [(&str, Damage); 8] = [
        ("empty", |entry, _, _| {
            fs::write(entry, b"").unwrap();
        }),
        ("one byte", |entry, _, good| {
            fs::write(entry, &good[..1]).unwrap();
        }),
        ("short of a header and tag", |entry, _, _| {
            fs::write(entry, [0; 79]).unwrap();
        }),
        ("a byte short", |entry, _, good| {
            fs::write(entry, &good[..good.len() - 1]).unwrap();
        }),
        ("one bit flipped", |entry, _, good| {
            let mut bytes = good.to_vec();
            bytes[good.len() / 2] ^= 1;
            fs::write(entry, bytes).unwrap();
        }),
        ("a pipe", |entry, _, _| {
            fs::remove_file(entry).unwrap();
            let status = Command::new("mkfifo").arg(entry).status().unwrap();
            assert!(status.success());
        }),
        ("a link to another file", |entry, sentinel, _| {
            fs::remove_file(entry).unwrap();
            symlink(sentinel, entry).unwrap();
        }),
        ("a sparse file past the limit", |entry, _, _| {
            fs::remove_file(entry).unwrap();
            File::create(entry)
                .unwrap()
                .set_len(MAX_ENTRY as u64 + 1)
                .unwrap();
        }),
    ];

    let fixture = Fixture::new("mora-cache-damaged");
    let target = Target::host().unwrap();
    let toolchain = toolchain(&target);
    let context = fixture.context();
    let sentinel = fixture.scratch.join("sentinel");
    fs::write(&sentinel, b"never changed").unwrap();
    let build = || {
        let (result, report) = Session::open(&fixture.root)
            .unwrap()
            .build_with_cache(request(&target, &toolchain), Some(&context));
        let (built, _) = result.unwrap();
        run_and_read_mir(&built);
        report
    };

    assert_eq!(counts(&build()), [0, 1, 0]);
    let entry = stored_entry(&fixture.root);
    let good = fs::read(&entry).unwrap();
    for (name, damage) in cases {
        damage(&entry, &sentinel, &good);
        let report = build();
        assert_eq!(counts(&report), [0, 0, 1], "{name}");
        assert_eq!(report.unavailable, None, "{name}");
        assert!(
            fs::symlink_metadata(&entry).unwrap().file_type().is_file(),
            "{name}: the entry is not a regular file"
        );
        assert_eq!(fs::read(&entry).unwrap(), good, "{name}: not rewritten");
        assert_eq!(fs::read(&sentinel).unwrap(), b"never changed", "{name}");
    }
    assert_eq!(counts(&build()), [1, 0, 0]);
}

#[test]
fn an_unusable_cache_directory_preserves_the_ordinary_build() {
    let fixture = Fixture::new("mora-cache-unusable-directory");
    let elsewhere = fixture.scratch.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("sentinel"), b"unchanged").unwrap();
    let internal = fixture.root.join("target/mora");
    fs::create_dir_all(&internal).unwrap();
    symlink(&elsewhere, internal.join("std-cache")).unwrap();

    let target = Target::host().unwrap();
    let toolchain = toolchain(&target);
    let (result, report) = Session::open(&fixture.root)
        .unwrap()
        .build_with_cache(request(&target, &toolchain), Some(&fixture.context()));

    assert_eq!(counts(&report), [0, 0, 0]);
    assert!(report.unavailable.unwrap().starts_with("cache directory"));
    let (built, _) = result.unwrap();
    run_and_read_mir(&built);
    assert!(fs::read_dir(&fixture.keys).unwrap().next().is_none());
    assert_eq!(fs::read(elsewhere.join("sentinel")).unwrap(), b"unchanged");
    assert_eq!(fs::read_dir(elsewhere).unwrap().count(), 1);
}

#[test]
fn an_application_error_stops_before_lowering_or_publishing() {
    let fixture = Fixture::new("mora-cache-source-error");
    fs::write(fixture.root.join("src/Program.mr"), "MissingCall();\n").unwrap();
    let target = Target::host().unwrap();
    let toolchain = Toolchain::at(fixture.scratch.join("unused-toolchain"));
    let (session, events) = observed_session(&fixture.root);
    let (result, report) =
        session.build_with_cache(request(&target, &toolchain), Some(&fixture.context()));
    assert!(matches!(result, Err(BuildError::Program(_))));
    assert_eq!(counts(&report), [0, 1, 0]);
    assert!(!fixture.root.join("target").exists());
    let frozen = std::mem::take(&mut *events.lock().unwrap());
    let app = session.loaded.as_ref().unwrap().project;
    let std = session.db.unlisted()[0].project;
    assert_eq!(
        executed(&session, &frozen, app),
        [true, false, false, false]
    );
    assert_eq!(executed(&session, &frozen, std), [false; 4]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_real_linker_failure_leaves_a_cache_miss_unpublished() {
    let fixture = Fixture::new("mora-cache-link-error");
    let target = Target::host().unwrap();
    let real = toolchain(&target);
    let broken = fixture.scratch.join("toolchain");
    let bin = broken.join("ld/bin");
    fs::create_dir_all(&bin).unwrap();
    symlink(real.lib.join("sysroot"), broken.join("sysroot")).unwrap();
    symlink(real.lib.join("rt"), broken.join("rt")).unwrap();
    let linker = bin.join("ld.lld");
    fs::write(
        &linker,
        "#!/bin/sh\necho 'fixture linker failure' >&2\nexit 23\n",
    )
    .unwrap();
    fs::set_permissions(linker, fs::Permissions::from_mode(0o700)).unwrap();

    let (result, report) = Session::open(&fixture.root).unwrap().build_with_cache(
        request(&target, &Toolchain::at(broken)),
        Some(&fixture.context()),
    );
    let Err(BuildError::Link(mora_link::LinkError::LinkerFailed { status, stderr, .. })) = result
    else {
        panic!("expected the actual linker failure, got {result:?}")
    };
    assert_eq!(status.code(), Some(23));
    assert_eq!(stderr, "fixture linker failure\n");
    assert_eq!(counts(&report), [0, 1, 0]);
    assert!(!fixture.root.join("target/mora/std-cache").exists());
}

fn attach_foreign(session: &mut Session) -> Project {
    use salsa::Setter;

    let db = &mut session.db;
    let item = db.file(
        "src/Library.mr",
        "foreign/src/Library.mr",
        mora_span::SourceText::new("public Value(): int => 7;".to_owned()).unwrap(),
    );
    let library = Project::new(
        db,
        "foreign".to_owned(),
        vec![item],
        "Foreign".to_owned(),
        ProjectKind::Lib,
        "src/Program.mr".to_owned(),
        Vec::new(),
        false,
    );
    let app = session.loaded.as_ref().unwrap().project;
    let mut dependencies = app.dependencies(db).clone();
    dependencies.push(mora_span::Dependency {
        name: "Foreign".to_owned(),
        project: library,
    });
    app.set_dependencies(db).to(dependencies);
    library
}

#[test]
fn a_warm_std_cache_still_uses_source_for_foreign_dependencies() {
    let fixture = Fixture::new("mora-cache-foreign-dependency");
    fs::write(
        fixture.root.join("src/Program.mr"),
        "Console.WriteLine(\"fixture output\"); return Foreign.Value();",
    )
    .unwrap();
    let target = Target::host().unwrap();
    let toolchain = toolchain(&target);
    let context = fixture.context();
    for expected in [[0, 1, 0], [1, 0, 0]] {
        let (mut session, events) = observed_session(&fixture.root);
        let foreign = attach_foreign(&mut session);
        let (result, report) =
            session.build_with_cache(request(&target, &toolchain), Some(&context));
        let (built, _) = result.unwrap();
        assert_eq!(counts(&report), expected);
        let output = Command::new(built.executable()).output().unwrap();
        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout, b"fixture output\n");
        let frozen = std::mem::take(&mut *events.lock().unwrap());
        assert_eq!(executed(&session, &frozen, foreign), [true; 4]);
        let std = session.db.unlisted()[0].project;
        assert_eq!(executed(&session, &frozen, std), [expected[1] == 1; 4]);
    }
}

fn nested_std(db: &mut Database) -> Project {
    let source = r#"
        public Wrapper(value: int): int {
            Inner(x: int): int {
                Leaf(y: int): int => value + x + y;
                return Leaf(1);
            }
            return Inner(2);
        }
    "#;
    let file = db.file(
        "src/Nested.mr",
        "fixture-std/Nested.mr",
        mora_span::SourceText::new(source.to_owned()).unwrap(),
    );
    Project::new(
        db,
        "std".to_owned(),
        vec![file],
        "Std".to_owned(),
        ProjectKind::Lib,
        "src/Program.mr".to_owned(),
        Vec::new(),
        true,
    )
}

#[test]
fn nested_std_declarations_rebind_without_running_body_queries() {
    use mora_mir::{StdBodies, StdBody};

    let (mut producer, producer_events) = observed_database();
    let (mut consumer, consumer_events) = observed_database();
    consumer.file(
        "src/Before.mr",
        "before.mr",
        mora_span::SourceText::default(),
    );
    let first = nested_std(&mut producer);
    let second = nested_std(&mut consumer);
    let bytes = StdBodies::encode(&producer, first, 1024 * 1024).unwrap();
    let decoded = StdBodies::decode(&consumer, second, &bytes, 1024 * 1024).unwrap();
    let cold = std::mem::take(&mut *producer_events.lock().unwrap());
    let warm = std::mem::take(&mut *consumer_events.lock().unwrap());

    let file = second.files(&consumer)[0];
    let owner = body_owners(&consumer, file)[0];
    let Some(StdBody::Mir(mir)) = decoded.get(second, file, owner) else {
        panic!("the nested functions are part of the complete owner record");
    };
    assert_eq!(
        mir.bodies
            .iter()
            .map(|body| body.name.as_str())
            .collect::<Vec<_>>(),
        ["Std.Wrapper", "Std.Wrapper.Inner", "Std.Wrapper.Inner.Leaf"]
    );
    assert_ne!(first.files(&producer)[0].id(&producer), file.id(&consumer));
    assert!(
        mir.bodies
            .iter()
            .all(|body| body.span.file == file.id(&consumer))
    );
    assert_eq!(executed_in(&producer, &cold, first), [true; 4]);
    assert_eq!(executed_in(&consumer, &warm, second), [false; 4]);
}

#[test]
fn ordinary_session_checks_and_builds_keep_the_cache_unused() {
    let fixture = Fixture::new("mora-cache-disabled-public-session");
    let target = Target::host().unwrap();
    let toolchain = toolchain(&target);
    let session = Session::open(&fixture.root).unwrap();
    assert!(session.check().is_empty());
    assert!(!fixture.root.join("target").exists());
    let (built, diagnostics) = session
        .build(
            &target,
            ProfileName::Dev,
            false,
            Some(Emit::Mir),
            &toolchain,
            true,
        )
        .unwrap();
    assert!(diagnostics.is_empty());
    run_and_read_mir(&built);
    assert_eq!(fs::read_dir(&fixture.keys).unwrap().count(), 0);
    assert!(!fixture.root.join("target/mora/std-cache").exists());
}
