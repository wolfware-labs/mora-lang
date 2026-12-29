//! Disk build behavior with an isolated fixture cache.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;
use std::sync::{Arc, Mutex};

use mora_hir::{body_owners, infer};
use mora_mir::{mir, waiting};
use mora_span::Project;
use mora_test_support::Scratch;
use salsa::Database as _;

use super::*;
use crate::cache::{CacheContext, CacheReport};

/// The cached build the tests of this module drive, with the build's result
/// and what the cache did, as the production entry points return them apart.
trait BuildWithCache {
    fn build_with_cache(
        &self,
        request: DiskBuild<'_>,
        context: Option<&CacheContext>,
    ) -> (
        Result<(BuiltProject, Vec<Diagnostic>), BuildError>,
        CacheReport,
    );
}

impl BuildWithCache for Session {
    fn build_with_cache(
        &self,
        request: DiskBuild<'_>,
        context: Option<&CacheContext>,
    ) -> (
        Result<(BuiltProject, Vec<Diagnostic>), BuildError>,
        CacheReport,
    ) {
        let (report, cache) = self.build_as(request, context);
        (report.result, cache)
    }
}

const MANIFEST: &str = "[project]\nname = 'fixture'\n";
const APP: &str = r#"
    Run(input: int): int {
        Plus(value: int): int => value + 1;
        return Plus(input);
    }
    Console.WriteLine("fixture output");
    return Run(6);
"#;
/// The body queries a disk build can bypass when it uses checked MIR, by the
/// name salsa gives each one.
const PHASES: [&str; 3] = ["infer", "waiting", "mir"];

struct Fixture {
    scratch: Scratch,
    root: PathBuf,
    keys: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::in_temp(name);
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

/// The queries salsa ran, in order, with each function and its input id.
type EventLog = Arc<Mutex<Vec<salsa::DatabaseKeyIndex>>>;

fn observed_database() -> (Database, EventLog) {
    let events = EventLog::default();
    let log = Arc::clone(&events);
    let storage = salsa::Storage::new(Some(Box::new(move |event: salsa::Event| {
        if let salsa::EventKind::WillExecute { database_key } = event.kind {
            log.lock().unwrap().push(database_key);
        }
    })));
    (Database::with_storage(storage), events)
}

/// The graph is keyed by project. A scan has an interned (project, key)
/// pair instead. Neither consumer declares constants or defaults, so any
/// scan at all in these builds would be a scan of the standard library.
fn constant_queries(db: &Database, events: &EventLog, std: Project) -> [bool; 2] {
    use salsa::plumbing::AsId;

    let events = events.lock().unwrap();
    let graph = events.iter().any(|key| {
        db.ingredient_debug_name(key.ingredient_index()) == "const_graph"
            && key.key_index() == std.as_id()
    });
    let scan = events
        .iter()
        .any(|key| db.ingredient_debug_name(key.ingredient_index()) == "const_scan");
    [graph, scan]
}

fn observed_session(root: &Path) -> (Session, EventLog) {
    let (db, events) = observed_database();
    (Session::open_with_database(root, db).unwrap(), events)
}

/// What `ask` returns, or `None` when it panics.
fn quietly<T>(ask: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(ask)).ok()
}

/// Which of [`PHASES`] a build ran for at least one body of each of
/// `projects`, from salsa's own record of the queries it ran.
///
/// A query that ran is memoized, so the check asks for every body of a
/// project after the build and counts the queries that run now: a body whose
/// query the build ran adds none, so the build ran the phase for it when
/// fewer queries ran than the project has bodies for that phase. List a
/// project after the ones it depends on, which the asking then runs too.
fn executed(db: &Database, events: &EventLog, projects: &[Project]) -> Vec<[bool; 3]> {
    projects
        .iter()
        .map(|&project| {
            events.lock().unwrap().clear();
            let mut bodies = [0; 3];
            for file in project.files(db).iter().copied() {
                for owner in body_owners(db, file) {
                    infer(db, project, file, owner);
                    bodies[0] += 1;
                    // A program the front end rejects makes these panic.
                    let waits = quietly(|| waiting(db, project, file, owner).is_some());
                    bodies[1] += 1;
                    // The build lowers only a body that waits for nothing.
                    if waits != Some(true) {
                        quietly(|| mir(db, project, file, owner));
                        bodies[2] += 1;
                    }
                }
            }
            let asked = std::mem::take(&mut *events.lock().unwrap());
            let ran_now = PHASES.map(|phase| {
                asked
                    .iter()
                    .filter(|key| db.ingredient_debug_name(key.ingredient_index()) == phase)
                    .count()
            });
            [0, 1, 2].map(|phase| {
                assert!(
                    ran_now[phase] <= bodies[phase],
                    "{PHASES:?} {ran_now:?} {bodies:?}"
                );
                ran_now[phase] < bodies[phase]
            })
        })
        .collect()
}

fn request<'a>(target: &'a Target, toolchain: &'a Toolchain) -> DiskBuild<'a> {
    DiskBuild {
        target: TargetChoice::Host(target),
        profile: ProfileName::Dev,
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
    let output = mora_test_support::output_of_written_program(|| Command::new(built.executable()));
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
    assert_eq!(
        constant_queries(&warm.db, &warm_events, warm.db.unlisted()[0].project),
        [false; 2]
    );

    for (session, events, expected_std) in [
        (&source, &source_events, [true; 3]),
        (&cold, &cold_events, [true; 3]),
        (&warm, &warm_events, [false; 3]),
    ] {
        let std = session.db.unlisted()[0].project;
        let app = session.loaded.as_ref().unwrap().loaded.project();
        let ran = executed(&session.db, events, &[std, app]);
        assert_eq!(ran, [expected_std, [true; 3]]);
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
        let source = Session::open(&fixture.root)
            .unwrap()
            .build(DiskBuild {
                target: TargetChoice::Host(&target),
                profile: ProfileName::Dev,
                emit: None,
                toolchain: &toolchain,
                keep_for_run: false,
            })
            .result;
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
        target: TargetChoice::Explicit(&target),
        profile: ProfileName::Release,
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
        mora_test_support::output_of_written_program(|| Command::new(built.executable()))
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
fn a_different_producer_rejects_the_entry_and_replaces_it() {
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
    let stored = || fs::read(stored_entry(&fixture.root)).unwrap();

    assert_eq!(build(&first), [0, 1, 0]);
    let by_first = stored();
    // The producer is inside the authenticated entry: another executable
    // rejects it and writes over it, so `target/` holds one entry.
    assert_eq!(build(&second), [0, 0, 1]);
    let by_second = stored();
    assert_ne!(by_second, by_first);
    assert_eq!(build(&second), [1, 0, 0]);
    // And the first one rejects the second one's in turn.
    assert_eq!(build(&first), [0, 0, 1]);
    assert_eq!(stored(), by_first);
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
fn an_entry_that_is_a_folder_or_unreadable_is_reported_and_left_alone() {
    let fixture = Fixture::new("mora-cache-unreadable-entry");
    let target = Target::host().unwrap();
    let toolchain = toolchain(&target);
    let context = fixture.context();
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

    // A folder, which no rename of a file can replace.
    fs::remove_file(&entry).unwrap();
    fs::create_dir(&entry).unwrap();
    fs::write(entry.join("kept"), b"the user's file").unwrap();
    let report = build();
    assert_eq!(counts(&report), [0, 0, 1]);
    assert!(
        report
            .unavailable
            .as_deref()
            .is_some_and(|reason| reason.starts_with("cannot publish cache entry")),
        "{report:?}"
    );
    assert_eq!(fs::read(entry.join("kept")).unwrap(), b"the user's file");
    fs::remove_dir_all(&entry).unwrap();

    // A file its owner cannot read; a superuser reads it anyway.
    if !nix::unistd::geteuid().is_root() {
        fs::write(&entry, &good).unwrap();
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o000)).unwrap();
        let report = build();
        assert_eq!(counts(&report), [0, 0, 0]);
        assert!(
            report
                .unavailable
                .as_deref()
                .is_some_and(|reason| reason.starts_with("cache entry unavailable")),
            "{report:?}"
        );
        assert_eq!(
            fs::metadata(&entry).unwrap().permissions().mode() & 0o777,
            0
        );
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&entry).unwrap(), good);
    }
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
    let app = session.loaded.as_ref().unwrap().loaded.project();
    let std = session.db.unlisted()[0].project;
    let ran = executed(&session.db, &events, &[std, app]);
    assert_eq!(ran, [[false; 3], [true, false, false]]);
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
    mora_test_support::write_script(
        &bin.join("ld.lld"),
        "echo 'fixture linker failure' >&2\nexit 23\n",
    );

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
    let app = session.loaded.as_ref().unwrap().loaded.project();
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
        let output =
            mora_test_support::output_of_written_program(|| Command::new(built.executable()));
        assert_eq!(output.status.code(), Some(7));
        assert_eq!(output.stdout, b"fixture output\n");
        let std = session.db.unlisted()[0].project;
        let ran = executed(&session.db, &events, &[std, foreign]);
        assert_eq!(ran, [[expected[1] == 1; 3], [true; 3]]);
    }
}

fn fixture_std(db: &mut Database, source: &str) -> Project {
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
    fixture_std(db, source)
}

#[test]
fn cached_std_constants_feed_lowering_and_codegen_without_evaluation() {
    use mora_mir::StdBodies;

    let source = r#"
        public const Pair: (int, int) = (1, 2);
        public Read(input: (int, int)): (int, int) => Pair;
    "#;
    let (mut producer, producer_events) = observed_database();
    let std = fixture_std(&mut producer, source);
    let bytes = StdBodies::encode(&producer, std, 1024 * 1024).unwrap();
    assert_eq!(
        constant_queries(&producer, &producer_events, std),
        [true; 2]
    );

    let (mut consumer, events) = observed_database();
    consumer.file(
        "src/Before.mr",
        "before.mr",
        mora_span::SourceText::default(),
    );
    let std = fixture_std(&mut consumer, source);
    let file = consumer.file(
        "src/Program.mr",
        "app/Program.mr",
        mora_span::SourceText::new("Std.Read(Std.Pair);".to_owned()).unwrap(),
    );
    let app = Project::new(
        &consumer,
        "app".to_owned(),
        vec![file],
        "App".to_owned(),
        ProjectKind::App,
        "src/Program.mr".to_owned(),
        vec![mora_span::Dependency {
            name: "Std".to_owned(),
            project: std,
        }],
        false,
    );
    let bodies = StdBodies::decode(&consumer, std, &bytes, 1024 * 1024).unwrap();
    bodies.provide_values(&consumer);
    let cache = CacheBuild::from_bodies(std, bodies);
    let program = Program::collect(&consumer, app, cache.source()).unwrap();
    assert!(program.functions().iter().any(|f| f.key.project == std));
    let object = Cranelift
        .object(
            &program,
            &Target::host().unwrap(),
            &crate::Profile::dev().settings,
        )
        .unwrap();
    assert!(!object.is_empty());
    assert_eq!(constant_queries(&consumer, &events, std), [false; 2]);
    assert_eq!(
        executed(&consumer, &events, &[std, app]),
        [[false; 3], [true; 3]]
    );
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
    let before_asking = (
        producer_events.lock().unwrap().len(),
        consumer_events.lock().unwrap().len(),
    );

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
    assert_ne!(before_asking.0, 0);
    assert_eq!(executed(&producer, &producer_events, &[first]), [[true; 3]]);
    assert_eq!(
        executed(&consumer, &consumer_events, &[second]),
        [[false; 3]]
    );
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
        .build(DiskBuild {
            target: TargetChoice::Host(&target),
            profile: ProfileName::Dev,
            emit: Some(Emit::Mir),
            toolchain: &toolchain,
            keep_for_run: true,
        })
        .result
        .unwrap();
    assert!(diagnostics.is_empty());
    run_and_read_mir(&built);
    assert_eq!(fs::read_dir(&fixture.keys).unwrap().count(), 0);
    assert!(!fixture.root.join("target/mora/std-cache").exists());
}
