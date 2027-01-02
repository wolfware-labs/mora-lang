//! Benchmarks of the compile pipeline on a generated project (§14.1, §20.6).
//!
//! - `cold/check` runs [`mora_driver::check`] on a fresh database: every
//!   pass up to the sizes of the types, constant evaluation included.
//! - `cold/check-tuple-places` checks assignments to tuples of locals
//!   and fields in local functions on a fresh database.
//! - `cold/check-reassignments` checks the fixes for a captured local and
//!   a local declared inside a closure on a fresh database.
//! - `cold/check-unparsed-reassignment` checks a reassignment in a body
//!   with an unexpanded macro on a fresh database.
//! - `cold/check-parse-error-reassignment` checks a reassignment in a body
//!   with a missing type in `sizeof` on a fresh database.
//! - `cold/check-bodyless-default` checks a reassignment in the default of
//!   a function without a body.
//! - `cold/check-local-default-reassignment` checks a reassigned local
//!   captured by a lambda in a local function's default on a fresh database.
//! - `cold/jit-debug` runs [`mora_driver::jit`] on a fresh database: the
//!   same passes, then code generation for this process in the debug
//!   profile.
//! - `cold/jit-error` runs [`mora_driver::jit`] on a fresh database on the
//!   same project plus a function, called from the top-level statements,
//!   whose frame is too large: the same passes, then code generation, whose
//!   failure on that function becomes the program's error.
//! - `cold/jit-under-std` checks the generated project under `Std.Tools`
//!   and refuses to generate code because loading reported `MR0503`.
//! - `cold/object-debug` and `cold/object-release` run
//!   [`mora_driver::object`] on a fresh database for the host's target: the
//!   passes of `cold/check`, then code generation of the object file that
//!   `mora_driver::build` links. The link runs an external program and is not
//!   measured.
//! - `cold/jit-later` runs [`mora_driver::jit`] on a fresh database on the
//!   same project plus a function, called from the top-level statements,
//!   that creates an array, which a later milestone lowers: the same passes,
//!   then the walk from the entry point, which meets that function and
//!   reports it (`MR0508`) instead of generating code.
//! - `cold/check-siblings` runs [`mora_driver::check`] on a fresh database
//!   on the generated project, made to depend on `SIBLINGS` libraries
//!   that each hold one generated file and a constant that runs the same
//!   failing field initializer of one more library, `util`: the passes of
//!   `cold/check` for the app and for each library, and the merge that
//!   reports the initializer's `MR0460` once (§14.6).
//! - `cold/hello` runs [`mora_driver::jit`] on a fresh database on the
//!   program of §2.1, one line that calls `Console.WriteLine`: the passes
//!   of `cold/check` and code generation, nearly all of them spent on the
//!   part of the standard library the program uses, which every program
//!   compiles from source until the cache of §14.15 (§20.6).
//! - `cold/jit-no-entry-point` runs [`mora_driver::jit`] on an app with
//!   no entry point and checks that the driver reports the missing entry.
//! - `cold/object-readers` emits an object for 1,000 reads of a struct
//!   constant and a tuple containing both inline and long strings.
//! - `const-budget/*` checks how constant evaluation handles the size
//!   and depth limits, repeated reads, omitted defaults and equality.
//!   `type-chain` checks nested parameter types without computing a value.
//!   `string-equal` compares two 16 MiB values. `object-strings` writes
//!   1,024 references to one long string. `mir_dump` writes values and
//!   reads. `dependency-dump` includes a library name. The codec cases encode
//!   and decode a standard library fixture with both kinds of read.
//! - `project-name/<case>` runs [`mora_pkg::is_project_name`], the check
//!   `mora_driver::build` makes before it names any file after the project:
//!   on a short valid name, on a valid name of 64 bytes, the longest a
//!   project name may be, and on a refused one that reaches out of the
//!   output folder, `../x`.
//! - `database/new` runs `mora_driver::Database::new`: a storage of its own
//!   with the inputs of the standard library's files, none of them parsed
//!   yet, as each build makes once.
//! - `database/shared` runs `mora_driver::Database::shared`: a handle of the
//!   storage the test kit's cases share, where the standard library is
//!   already loaded and checked, and the paths its diagnostics show.
//! - `sources/db-lookup` looks up a file's path, text and line index
//!   through the database's `mora_diag::Sources`, as rendering a diagnostic
//!   does for each label: a file of the standard library and one of the
//!   project, both indexed before the timing.
//! - `load/project` runs [`mora_driver::load()`] on the generated project's
//!   files as bytes, into a database with a storage of its own (made before
//!   the timing): each file's text checked and made an input, the default
//!   namespace derived and checked, and the project bound to `Std`.
//! - `load/namespace-nfc` loads a dotted namespace with a decomposed letter
//!   and stores it in NFC.
//! - `load/namespace-std` loads with a reserved root namespace and retains
//!   `MR0503`.
//! - `load/invalid-namespace` refuses an explicit namespace with an empty
//!   segment. `load/invalid-default-namespace` refuses an invalid derived
//!   namespace and quotes the project name up to the diagnostic limit.
//!   Both report `MR0504`.
//! - `load/not-utf8` runs [`mora_driver::load()`] on the program of §2.1 with
//!   a byte that is not UTF-8 in it: the check that refuses it and the
//!   `MR0001` diagnostic (`mora_syntax::text_diagnostic`).
//!
//! Each file of the project declares two constants, one read from the
//! other, that the struct methods and the helpers read; structs with
//! methods; free functions that use integer loops, `if` and struct
//! creation; and as many functions whose lambda captures a local. The
//! top-level statements call every helper, so code generation reaches them;
//! the functions with a lambda are checked but not called, since closures
//! come with a later milestone.
//!
//! Every project depends on the standard library embedded in the toolchain,
//! as every compilation does, so each `cold/*` time includes the part of
//! it the project reaches.
//!
//! `cargo bench -p mora-driver --bench compile`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write;
use std::hint::black_box;
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mora_diag::{Applicability, Sources};
use mora_driver::{BuildError, Database, Loaded, Profile, ProjectFile, ProjectInput};
use mora_hir::test_support::{
    TestDb, app, codes, doubling, doubling_constants, doubling_from, doubling_initializers,
    struct_chain, struct_chain_with_initializers,
};
use mora_span::{Dependency, FileId, Project, ProjectKind, SourceText};
use mora_target::Target;

/// The program of §2.1.
const HELLO: &str = "Console.WriteLine(\"Hello, world!\");\n";

/// Each call from the entry point reaches one body that waits for
/// deconstruction. A waiting body would hide calls nested inside it.
const TUPLE_PLACES: &str = "var pair = new Pair { X = 1, Y = 2 };
pair.Flip();
let r = Locals() + Nested() + pair.X;

Locals(): int {
    var x = 1;
    var y = 2;
    var z = 3;
    Rotate() { (x, y, z) = (y, z, x); }
    Rotate();
    return x;
}

Nested(): int {
    var x = 1;
    var y = 2;
    var z = 3;
    var p = new Pair { X = 1, Y = 2 };
    Set() { ((x, _), p.X) = ((z, y), x); }
    Set();
    return x + p.X;
}

struct Pair {
    public mut X: int;
    public mut Y: int;

    public mut Flip() {
        SwapFields() { (X, this.Y) = (Y, X); }
        SwapFields();
    }
}
";

/// The input for an app whose only file is `src/Program.mr` holding `text`.
fn single_file_input(text: &str) -> ProjectInput {
    input(vec![(
        "src/Program.mr".to_owned(),
        text.as_bytes().to_vec(),
    )])
}

/// The app of `text`, loaded into a fresh database through [`mora_driver::load()`].
fn loaded_file(text: &str) -> (Database, Loaded) {
    let mut db = Database::new();
    let loaded = mora_driver::load(&mut db, single_file_input(text)).unwrap();
    (db, loaded)
}

fn single_file(text: &str) -> (TestDb, Project) {
    let db = TestDb::isolated();
    let project = app(&db, &[("src/Program.mr", text)]);
    (db, project)
}

/// Files of structs, constants and functions in the generated project.
const FILES: usize = 10;

/// The free functions of each file that the top-level statements call.
const FUNCTIONS: usize = 6;

/// One file of the generated project.
fn file_text(file: usize) -> String {
    let mut text = String::new();
    writeln!(
        text,
        "const Limit{file}: int = {file} * 10 + 100;\n\
         const Half{file}: int = Limit{file} / 2;\n"
    )
    .unwrap();
    for s in 0..4 {
        let n = format!("{file}_{s}");
        writeln!(
            text,
            "public struct Point{n} {{\n\
             \x20   public X: int;\n\
             \x20   public Y: int;\n\
             \n\
             \x20   public Length(): int {{\n\
             \x20       var total = X * X + Y * Y;\n\
             \x20       if (total > Limit{file}) {{\n\
             \x20           total = total - 1;\n\
             \x20       }} else {{\n\
             \x20           total = total + 1;\n\
             \x20       }}\n\
             \x20       while (total > 1000) {{\n\
             \x20           total = total / 2;\n\
             \x20       }}\n\
             \x20       return total;\n\
             \x20   }}\n\
             \n\
             \x20   public Scaled(factor: int): Point{n} => new Point{n} {{ X = X * factor, Y = Y * factor }};\n\
             }}\n"
        )
        .unwrap();
    }
    for f in 0..FUNCTIONS {
        let n = format!("{file}_{f}");
        writeln!(
            text,
            "public Helper{n}(a: int, flag: bool): int {{\n\
             \x20   var sum = 0;\n\
             \x20   var i = 0;\n\
             \x20   while (i < a && i < Half{file}) {{\n\
             \x20       if (flag && i % 2 == 0) {{\n\
             \x20           sum = sum + i;\n\
             \x20       }} else {{\n\
             \x20           sum = sum - 1;\n\
             \x20       }}\n\
             \x20       i = i + 1;\n\
             \x20   }}\n\
             \x20   let p = new Point{file}_0 {{ X = sum, Y = a }};\n\
             \x20   return p.Scaled(2).Length();\n\
             }}\n\
             \n\
             public Shifted{n}(a: int): int {{\n\
             \x20   let offset = a + {f};\n\
             \x20   let shift = (x: int) => x + offset;\n\
             \x20   return shift(a);\n\
             }}\n"
        )
        .unwrap();
    }
    text
}

/// What the generated project holds beside its files.
#[derive(Clone, Copy)]
enum Extra {
    /// Nothing: the project builds.
    Nothing,
    /// The file of [`too_large_text`].
    TooLarge,
    /// The file of [`LATER`].
    Later,
}

/// A function that creates an array, which a later milestone lowers.
const LATER: &str = "public Later(): int {\n    let xs = new int[3];\n    return 0;\n}\n";

/// The top-level statements: a call of every helper of every file, so that
/// code generation reaches all of them, and of the function of `extra`.
fn entry_text(extra: Extra) -> String {
    let mut text = "var total = 0;\n".to_owned();
    for file in 0..FILES {
        for f in 0..FUNCTIONS {
            writeln!(text, "total = total + Helper{file}_{f}({f}, true);").unwrap();
        }
    }
    match extra {
        Extra::Nothing => {}
        Extra::TooLarge => text.push_str("total = total + TooLarge();\n"),
        Extra::Later => text.push_str("total = total + Later();\n"),
    }
    text.push_str("return total % 100;\n");
    text
}

/// The last of the structs in [`too_large_text`]: `S28` takes 2^31 bytes,
/// the most a type may take, and more than the stack slots of one function
/// may (about 2^30 bytes).
const TOO_LARGE: usize = 28;

/// The structs of `doubling` up to `S{TOO_LARGE}`, and a function
/// `TooLarge` whose local of the last one makes its frame too large for code
/// generation.
fn too_large_text() -> String {
    let mut text = doubling(TOO_LARGE);
    writeln!(
        text,
        "public TooLarge(): int {{\n\
         \x20   var t: S{TOO_LARGE};\n\
         \x20   return 0;\n\
         }}"
    )
    .unwrap();
    text
}

/// The paths and texts of the generated project: an entry point and
/// `FILES` files, plus the file of `extra`.
fn texts(extra: Extra) -> Vec<(String, String)> {
    let mut texts = vec![("src/Program.mr".to_owned(), entry_text(extra))];
    for file in 0..FILES {
        texts.push((format!("src/File{file}.mr"), file_text(file)));
    }
    match extra {
        Extra::Nothing => {}
        Extra::TooLarge => texts.push(("src/TooLarge.mr".to_owned(), too_large_text())),
        Extra::Later => texts.push(("src/Later.mr".to_owned(), LATER.to_owned())),
    }
    texts
}

/// The libraries of [`siblings`] beside `util`.
const SIBLINGS: usize = 8;

/// The generated project in a fresh database, depending on `util`, whose
/// field initializer `P.X` calls a function, and on [`SIBLINGS`] libraries
/// that each hold one generated file and a constant that runs that
/// initializer: each library reports the same `MR0460`.
fn siblings() -> (TestDb, Project) {
    let db = TestDb::isolated();
    let on = |name: String, project| Dependency { name, project };
    let util = db.project(
        "util",
        ProjectKind::Lib,
        &[(
            "src/Lib.mr",
            "public Zero(): int => 0;\npublic struct P {\n    public X: int = Zero();\n}\n",
        )],
        Vec::new(),
    );
    let mut dependencies = vec![on(mora_hir::STD.to_owned(), db.embedded_std())];
    for sibling in 0..SIBLINGS {
        let text = format!(
            "{}public const D: Util.P = new Util.P {{}};\n",
            file_text(sibling)
        );
        let library = db.project(
            &format!("sibling{sibling}"),
            ProjectKind::Lib,
            &[("src/Sibling.mr", &text)],
            vec![on("Util".to_owned(), util)],
        );
        dependencies.push(on(format!("Sibling{sibling}"), library));
    }
    let texts = texts(Extra::Nothing);
    let files: Vec<(&str, &str)> = texts
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    let project = db.project("users-api", ProjectKind::App, &files, dependencies);
    (db, project)
}

/// Loads the project of [`texts`] in a fresh database with `namespace`
/// as its root namespace when supplied.
fn generate(extra: Extra, namespace: Option<&str>) -> (Database, Loaded) {
    let mut db = Database::new();
    let mut input = generated_input(extra);
    input.namespace = namespace.map(str::to_owned);
    let loaded = mora_driver::load(&mut db, input).unwrap();
    (db, loaded)
}

fn cold(c: &mut Criterion) {
    let mut group = c.benchmark_group("cold");
    group.bench_function("check", |b| {
        b.iter_batched(
            || generate(Extra::Nothing, None),
            |(db, loaded)| {
                black_box(mora_driver::check(&db, black_box(loaded.project())).len());
                (db, loaded)
            },
            BatchSize::LargeInput,
        );
    });
    for (case, text, expected) in [
        (
            "check-reassignments",
            "F() { let w = 1; let k = () => w; w = 3; let h = () => { let q = 1; q = 2; }; }\n",
            &[Applicability::Review, Applicability::Safe][..],
        ),
        (
            "check-unparsed-reassignment",
            "F() { let w = 1; w = 2; #M(); }\n",
            &[Applicability::Review],
        ),
        (
            "check-parse-error-reassignment",
            "F() { let w = 1; w = 2; let n = sizeof(); }\n",
            &[Applicability::Review],
        ),
        (
            "check-bodyless-default",
            "interface I { F(x: int = () => { let w = 1; let k = () => w; w = 2; }): int; }\n",
            &[Applicability::Review],
        ),
        (
            "check-local-default-reassignment",
            "F() { let w = 1; G(x: int = () => w) {} w = 2; }\n",
            &[Applicability::Review],
        ),
    ] {
        let reassignments = || {
            let db = TestDb::isolated();
            let project = app(&db, &[("src/Program.mr", text)]);
            (db, project)
        };
        let (db, project) = reassignments();
        let found = mora_check::diagnostics(&db, project);
        assert_eq!(codes(found), vec!["MR0182"; expected.len()], "{case}");
        for (diagnostic, &level) in found.iter().zip(expected) {
            assert_eq!(diagnostic.fixes[0].applicability, level, "{case}");
        }
        group.bench_function(case, |b| {
            b.iter_batched(
                reassignments,
                |(db, project)| {
                    black_box(mora_check::diagnostics(&db, black_box(project)).len());
                    (db, project)
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.bench_function("check-tuple-places", |b| {
        b.iter_batched(
            || single_file(TUPLE_PLACES),
            |(db, project)| {
                black_box(mora_driver::check(&db, black_box(project)).len());
                (db, project)
            },
            BatchSize::SmallInput,
        );
    });
    group.bench_function("jit-debug", |b| {
        b.iter_batched(
            || generate(Extra::Nothing, None),
            |(db, loaded)| {
                black_box(mora_driver::jit(&db, black_box(&loaded), &Profile::dev()).is_ok());
                (db, loaded)
            },
            BatchSize::LargeInput,
        );
    });
    let target = Target::host().unwrap();
    for (profile, name) in [
        (Profile::dev(), "object-debug"),
        (Profile::release(), "object-release"),
    ] {
        group.bench_function(name, |b| {
            b.iter_batched(
                || generate(Extra::Nothing, None),
                |(db, loaded)| {
                    let object = mora_driver::object(&db, black_box(&loaded), &target, &profile);
                    black_box(object.map(|bytes| bytes.len()).is_ok());
                    (db, loaded)
                },
                BatchSize::LargeInput,
            );
        });
    }
    let mut text = readers("F(p: P14): int => 1;", "F(C14);");
    text.push_str(
        "const Text: (string, string) = (\"short\", \"longer than fifteen bytes\");\n\
         Same(move pair: (string, string) = Text): bool => pair == Text;\nSame();\n",
    );
    group.bench_function("object-readers", |b| {
        b.iter_batched(
            || loaded_file(&text),
            |input| emit_object(&target, input),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("check-siblings", |b| {
        b.iter_batched(
            siblings,
            |(db, project)| {
                black_box(mora_driver::check(&db, black_box(project)).len());
                (db, project)
            },
            BatchSize::LargeInput,
        );
    });
    for (name, text) in [("hello", HELLO), ("jit-no-entry-point", "struct P {}\n")] {
        group.bench_function(name, |b| {
            b.iter_batched(
                || loaded_file(text),
                |(db, loaded)| {
                    black_box(mora_driver::jit(&db, black_box(&loaded), &Profile::dev()).is_ok());
                    (db, loaded)
                },
                BatchSize::SmallInput,
            );
        });
    }
    for (name, extra, namespace) in [
        ("jit-later", Extra::Later, None),
        ("jit-error", Extra::TooLarge, None),
        ("jit-under-std", Extra::Nothing, Some("Std.Tools")),
    ] {
        group.bench_function(name, |b| {
            b.iter_batched(
                || generate(extra, namespace),
                |(db, loaded)| {
                    black_box(mora_driver::jit(&db, black_box(&loaded), &Profile::dev()).is_err());
                    (db, loaded)
                },
                BatchSize::LargeInput,
            );
        });
    }
    group.finish();
}

fn emit_object(target: &Target, (db, loaded): (Database, Loaded)) -> (Database, Loaded) {
    let bytes = mora_driver::object(&db, black_box(&loaded), target, &Profile::dev())
        .expect("the constant readers build");
    black_box(bytes.len());
    (db, loaded)
}

fn dump_reads((db, project): (TestDb, Project)) -> (TestDb, Project) {
    let dump = mora_mir::mir_dump(&db, project, project.files(&db)[0]);
    black_box(dump.len());
    (db, project)
}

fn library_reader() -> (TestDb, Project) {
    let db = TestDb::isolated();
    let util = db.project(
        "util",
        ProjectKind::Lib,
        &[("src/Lib.mr", "public const C: (int, int) = (1, 2);\n")],
        Vec::new(),
    );
    let project = db.project(
        "users-api",
        ProjectKind::App,
        &[("src/Program.mr", "F(): (int, int) => Util.C;\nF();\n")],
        vec![Dependency {
            name: "Util".into(),
            project: util,
        }],
    );
    (db, project)
}

fn readers(function: &str, call: &str) -> String {
    let mut text = doubling_constants(14);
    let _ = writeln!(text, "{function}");
    for _ in 0..1_000 {
        let _ = writeln!(text, "{call}");
    }
    text
}

fn deep_chain(count: usize) -> String {
    let mut text = struct_chain_with_initializers(count);
    let _ = writeln!(text, "const C: P{0} = new P{0} {{}};", count - 1);
    text
}

/// Each S10 holds 1,024 copies of a 16 KiB string, exactly 16 MiB.
/// Use separate allocations for the two sides of the comparison.
fn string_constants(names: &[&str]) -> String {
    let mut text = doubling_from("    public A: string;\n", 10);
    let literal = "a".repeat(1 << 14);
    for name in names {
        let _ = writeln!(text, "const {name}0: S0 = new S0 {{ A = \"{literal}\" }};");
        for i in 1..=10 {
            let prev = i - 1;
            let _ = writeln!(
                text,
                "const {name}{i}: S{i} = new S{i} {{ A = {name}{prev}, B = {name}{prev} }};"
            );
        }
    }
    text
}

fn const_budgets(c: &mut Criterion) {
    let mut group = c.benchmark_group("const-budget");
    let mut initializers = doubling_initializers(30);
    initializers.push_str("const C: P30 = new P30 {};\n");
    let mut string_equal = string_constants(&["L", "R"]);
    string_equal.push_str("const Same: bool = L10 == R10;\n");
    let mut equal = doubling_constants(14);
    for i in 0..100 {
        let _ = writeln!(equal, "const E{i}: bool = C14 == C14;");
    }
    // The entry point reaches the signatures of all its local functions.
    let mut types = struct_chain(999);
    types.push_str("Main(): int {\n");
    for i in 0..1_000 {
        let _ = writeln!(types, "    F{i}(p: S{i}): int => 1;");
    }
    types.push_str("    return 0;\n}\n");

    let reads = readers("F(p: P14): int => 1;", "F(C14);");
    for (name, text, errors) in [
        ("doubling-refused", doubling_constants(30), 1),
        ("initializers-refused", initializers, 2),
        ("deep-chain-refused", deep_chain(1_000), 1),
        ("deep-chain-kept", deep_chain(256), 0),
        ("readers", reads.clone(), 0),
        (
            "default-readers",
            readers("F(in p: P14 = C14): int => 1;", "F();"),
            0,
        ),
        ("equal", equal, 0),
        ("string-equal", string_equal, 0),
        ("type-chain", types, 0),
    ] {
        let (db, project) = single_file(&text);
        let found = mora_driver::check(&db, project);
        assert_eq!(codes(&found), vec!["MR0461"; errors], "{name}: {found:#?}");
        group.bench_function(name, |b| {
            b.iter_batched(
                || single_file(&text),
                |(db, project)| {
                    black_box(mora_driver::check(&db, black_box(project)).len());
                    (db, project)
                },
                BatchSize::LargeInput,
            );
        });
    }
    let mut strings = string_constants(&["K"]);
    strings.push_str("Get(): S10 => K10;\nGet();\n");
    let target = Target::host().unwrap();
    group.bench_function("object-strings", |b| {
        b.iter_batched(
            || loaded_file(&strings),
            |input| emit_object(&target, input),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("dependency-dump", |b| {
        b.iter_batched(library_reader, dump_reads, BatchSize::LargeInput);
    });
    group.bench_function("mir_dump", |b| {
        b.iter_batched(|| single_file(&reads), dump_reads, BatchSize::LargeInput);
    });

    // The embedded library has no aggregate constants or defaults yet.
    let db = TestDb::isolated();
    let project = db.std_project(&[(
        "src/Pair.mr",
        "public const Pair: (int, int) = (1, 2);\n\
         public Pick(p: (int, int) = Pair): (int, int) => p;\n\
         public Get(): (int, int) => Pair;\n\
         public Omit(): (int, int) => Pick();\n",
    )]);
    let found = mora_driver::check(&db, project);
    assert!(found.is_empty(), "{found:#?}");
    let encode = || mora_mir::StdBodies::encode(&db, project, 1024 * 1024).unwrap();
    let payload = encode();
    group.bench_function("encode-reads", |b| b.iter(encode));
    group.bench_function("decode-reads", |b| {
        b.iter(|| {
            mora_mir::StdBodies::decode(&db, project, black_box(&payload), 1024 * 1024).unwrap()
        });
    });
    group.finish();
}

fn project_name(c: &mut Criterion) {
    let long = "a-".repeat(31) + "aa";
    let cases = [
        ("short", "users-api", true),
        ("long", long.as_str(), true),
        ("refused", "../x", false),
    ];
    let mut group = c.benchmark_group("project-name");
    for (case, name, valid) in cases {
        assert_eq!(mora_pkg::is_project_name(name), valid, "{case}");
        group.bench_function(case, |b| {
            b.iter(|| black_box(mora_pkg::is_project_name(black_box(name))));
        });
    }
    group.finish();
}

fn database(c: &mut Criterion) {
    let mut group = c.benchmark_group("database");
    group.bench_function("new", |b| b.iter(|| black_box(Database::new())));
    group.bench_function("shared", |b| b.iter(|| black_box(Database::shared())));
    group.finish();
}

/// A shared database holding the first file of the generated project, and
/// the ids of a file of the standard library and of that file.
fn sources_db() -> (Database, [FileId; 2]) {
    let mut db = Database::shared();
    let text = SourceText::new(file_text(0)).unwrap();
    let file = db.file("src/File0.mr", "src/File0.mr", text);
    let ids = [FileId::new(0), file.id(&db)];
    for id in ids {
        db.line_index(id);
    }
    (db, ids)
}

fn sources(c: &mut Criterion) {
    let (db, ids) = sources_db();
    c.bench_function("sources/db-lookup", |b| {
        b.iter(|| {
            for &id in &ids {
                let id = black_box(id);
                black_box((
                    db.path(id).len(),
                    db.text(id).len(),
                    db.line_index(id).len(),
                ));
            }
        });
    });
}

/// The app `app` whose files are `files`, as path and bytes, read with no
/// manifest.
fn input(files: Vec<(String, Vec<u8>)>) -> ProjectInput {
    ProjectInput {
        name: "app".to_owned(),
        namespace: None,
        kind: ProjectKind::App,
        entry: "src/Program.mr".to_owned(),
        files: files
            .into_iter()
            .map(|(path, bytes)| ProjectFile {
                shown: path.clone(),
                path,
                bytes,
            })
            .collect(),
        name_span: None,
        namespace_span: None,
    }
}

/// The generated project as [`mora_driver::load()`] reads it.
fn generated_input(extra: Extra) -> ProjectInput {
    let files = texts(extra)
        .into_iter()
        .map(|(path, text)| (path, text.into_bytes()))
        .collect();
    input(files)
}

/// The program of §2.1 with the byte `0xFF`, which no UTF-8 text holds,
/// in its string.
fn not_utf8_input() -> ProjectInput {
    let mut bytes = HELLO.as_bytes().to_vec();
    bytes.insert(HELLO.find('!').unwrap(), 0xFF);
    input(vec![("src/Program.mr".to_owned(), bytes)])
}

fn load(c: &mut Criterion) {
    let program = single_file_input(HELLO);
    let written = |namespace: &str| ProjectInput {
        namespace: Some(namespace.to_owned()),
        ..program.clone()
    };
    let derived = ProjectInput {
        name: format!("2{}", "\u{e9}".repeat(40)),
        ..program.clone()
    };
    let mut group = c.benchmark_group("load");
    // A database of its own per run: the inputs a load makes stay in its
    // storage, so on the shared one they would pile up run after run.
    for (case, input, expected_namespace, expected_codes) in [
        (
            "project",
            generated_input(Extra::Nothing),
            Some("App"),
            &[][..],
        ),
        ("not-utf8", not_utf8_input(), None, &["MR0001"]),
        (
            "namespace-nfc",
            written("Acme.Cafe\u{301}"),
            Some("Acme.Caf\u{e9}"),
            &[],
        ),
        (
            "namespace-std",
            written("Std.Collections"),
            Some("Std.Collections"),
            &["MR0503"],
        ),
        (
            "invalid-namespace",
            written("Acme..Users"),
            None,
            &["MR0504"],
        ),
        ("invalid-default-namespace", derived, None, &["MR0504"]),
    ] {
        let mut db = Database::new();
        let result = mora_driver::load(&mut db, input.clone());
        let (namespace, diagnostics) = match &result {
            Ok(loaded) => {
                let project = loaded.project();
                assert_eq!(project.files(&db).len(), input.files.len(), "{case}");
                (
                    Some(project.root_namespace(&db).as_str()),
                    loaded.diagnostics(),
                )
            }
            Err(diagnostics) => (None, diagnostics.as_slice()),
        };
        assert_eq!(namespace, expected_namespace, "{case}");
        assert_eq!(codes(diagnostics), expected_codes, "{case}");
        group.bench_function(case, |b| {
            b.iter_batched(
                || (Database::new(), input.clone()),
                |(mut db, input)| {
                    black_box(mora_driver::load(&mut db, black_box(input)).is_ok());
                    db
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

/// The generated project must be valid and build, or the benchmarks
/// measure error recovery instead of the common path.
fn check_generated(_: &mut Criterion) {
    let (db, loaded) = generate(Extra::Nothing, None);
    let found = mora_driver::check(&db, loaded.project());
    assert!(found.is_empty(), "{found:#?}");
    if let Err(error) = mora_driver::jit(&db, &loaded, &Profile::dev()) {
        panic!("the generated project does not build: {error:?}");
    }
    let target = Target::host().unwrap();
    for profile in [Profile::dev(), Profile::release()] {
        if let Err(error) = mora_driver::object(&db, &loaded, &target, &profile) {
            panic!("the generated project has no {profile:?} object file: {error:?}");
        }
    }
    // Every library reports the initializer's error, and the check of the
    // graph reports it once.
    let (db, project) = siblings();
    assert_eq!(project.dependencies(&db).len(), SIBLINGS + 1);
    for dependency in &project.dependencies(&db)[1..] {
        let found = mora_driver::check(&db, dependency.project);
        assert_eq!(codes(&found), ["MR0460"], "{}", dependency.name);
    }
    let found = mora_driver::check(&db, project);
    assert_eq!(codes(&found), ["MR0460"], "{found:#?}");
    let (db, project) = single_file(TUPLE_PLACES);
    let found = mora_driver::check(&db, project);
    assert_eq!(codes(&found), ["MR0508", "MR0508", "MR0508"], "{found:#?}");
    let (db, loaded) = loaded_file(HELLO);
    let found = mora_driver::check(&db, loaded.project());
    assert!(found.is_empty(), "{found:#?}");
    if let Err(error) = mora_driver::jit(&db, &loaded, &Profile::dev()) {
        panic!("hello does not build: {error:?}");
    }
    let (db, loaded) = loaded_file("struct P {}\n");
    let error = mora_driver::jit(&db, &loaded, &Profile::dev()).err();
    assert!(matches!(error, Some(BuildError::NoEntryPoint)), "{error:?}");
    // The lookups find both files, not the placeholder of an unknown one.
    let (db, ids) = sources_db();
    assert_eq!(db.path(ids[0]), mora_std::FILES[0].0);
    assert_eq!(db.path(ids[1]), "src/File0.mr");
    assert!(!db.text(ids[1]).is_empty());
    let (db, loaded) = generate(Extra::Nothing, Some("Std.Tools"));
    let error = mora_driver::jit(&db, &loaded, &Profile::dev()).err();
    assert!(
        matches!(&error, Some(BuildError::Program(d)) if codes(d) == ["MR0503"]),
        "the project under Std must stop before code generation: {error:?}"
    );
    let (db, loaded) = generate(Extra::TooLarge, None);
    let error = mora_driver::jit(&db, &loaded, &Profile::dev()).err();
    assert!(
        matches!(&error, Some(BuildError::Program(d)) if codes(d) == ["MR0156"]),
        "the project with a frame too large must fail in code generation: {error:?}"
    );
    let (db, loaded) = generate(Extra::Later, None);
    let error = mora_driver::jit(&db, &loaded, &Profile::dev()).err();
    assert!(
        matches!(&error, Some(BuildError::Program(d)) if codes(d) == ["MR0508"]),
        "the project with a waiting function must stop at it: {error:?}"
    );
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .sample_size(20)
        .measurement_time(Duration::from_secs(10));
    targets = check_generated, cold, const_budgets, project_name, database, sources, load
}
criterion_main!(benches);
