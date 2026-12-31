//! Benchmarks of object emission on a generated project (§14.13, §20.6).
//!
//! - `cold/*` time `Cranelift.object` for the host target on a project whose
//!   front end and MIR queries have already run, so each time is code
//!   generation alone. The top-level statements call every free function,
//!   which call the methods, so that every body is in the program. The
//!   project depends on the standard library embedded in the toolchain, so
//!   the program holds the functions of `Console` it calls, and imports of
//!   the runtime. `object-debug` and `object-release` differ in the
//!   optimization level and have the line tables and unwind tables the
//!   profiles ask for; `object-no-debug-info` is `object-debug` with line
//!   tables off. `object-debug-macos` is `object-debug` for `aarch64-macos`,
//!   the Mach-O unwind and DWARF sections.
//! - `size/struct-chain` checks the layouts of 1,000 nested structs.
//! - `size/stored-parts` checks a chain of 1,000 tuple fields and
//!   1,000 separate structs that hold those links in options.
//! - `program/collect` times `Program::collect` on the same project, once its
//!   queries have run: the walk over the bodies and the check that no two
//!   functions share a symbol.
//! - `program/collect-main` times the same walk with the statements in a
//!   `Main` function, whose symbol uses its bare name (§13.7).
//! - `std-features/*` are the same on the project whose files use what the
//!   standard library brings: each helper starts with a branch that ends in
//!   `Todo()`, which never returns, each label is an interpolated string
//!   with holes of `string`, `int`, `long`, `double`, `char` and `bool`,
//!   which formats through the standard library's `Formatter`, and each
//!   file has an extension block whose method the top-level statements
//!   call.
//!
//! `cargo bench -p mora-codegen --bench codegen`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write;
use std::hint::black_box;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use mora_codegen::{Backend, Cranelift, Layouts, Optimize, Program, Settings};
use mora_hir::Ty;
use mora_hir::test_support::{TestDb, app, file_named, item_named, struct_chain};
use mora_span::Project;
use mora_target::Target;
use object::Object as _;

/// Files of free functions and structs in the generated project.
const FILES: usize = 10;

/// One file of the generated project: structs with methods and free
/// functions that use integer loops, `if`, struct creation and string
/// concatenation. With `features`, the helpers start with a branch that
/// ends in a call of `Todo()`, the labels interpolate a value of each
/// primitive type that `Formatter` writes, and the file has an extension
/// block with a method and a function that calls it.
fn file_text(file: usize, features: bool) -> String {
    let mut text = String::new();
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
             \x20       if (total > 100) {{\n\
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
             {todo}\x20   var sum = 0;\n\
             \x20   var i = 0;\n\
             \x20   while (i < a) {{\n\
             \x20       if (flag && i % 2 == 0) {{\n\
             \x20           sum = sum + i;\n\
             \x20       }} else {{\n\
             \x20           sum = sum - 1;\n\
             \x20       }}\n\
             \x20       i = i + 1;\n\
             \x20   }}\n\
             \x20   let p = new Point{file}_0 {{ X = sum, Y = a }};\n\
             \x20   return p.Scaled(2).Length();\n\
             }}\n",
            todo = if features {
                "    if (a < 0) {\n        Todo();\n    }\n"
            } else {
                ""
            }
        )
        .unwrap();
        if !features {
            writeln!(
                text,
                "public Label{n}(a: string, b: string): string => a + b;\n"
            )
            .unwrap();
            continue;
        }
        writeln!(
            text,
            "public Label{n}(a: string, b: string): string {{\n\
             \x20   let i = {f};\n\
             \x20   let l = {f}L;\n\
             \x20   let d = {f}.5;\n\
             \x20   let c = 'x';\n\
             \x20   let flag = i > 2;\n\
             \x20   return $\"{{a}}: {{i}} {{l}} {{d}} {{c}} {{flag}} {{b}}\";\n\
             }}\n"
        )
        .unwrap();
    }
    if !features {
        return text;
    }
    writeln!(
        text,
        "public extension (p: Point{file}_0) {{\n\
         \x20   public Plus(k: int): int => p.X + p.Y + k;\n\
         }}\n\
         \n\
         public Extended{file}(a: int): int => new Point{file}_0 {{ X = a, Y = a }}.Plus(a);\n"
    )
    .unwrap();
    text
}

/// The free functions of each file.
const FUNCTIONS: usize = 6;

/// The top-level statements: a call of every free function of every file,
/// so that code generation reaches all of them.
fn entry_text(features: bool) -> String {
    let mut text = String::new();
    for file in 0..FILES {
        if features {
            writeln!(text, "Console.WriteLine(Extended{file}({file}));").unwrap();
        }
        for f in 0..FUNCTIONS {
            writeln!(
                text,
                "Console.WriteLine(Helper{file}_{f}({f}, true));\n\
                 Console.WriteLine(Label{file}_{f}(\"a\", \"b\"));"
            )
            .unwrap();
        }
    }
    text
}

/// The generated project: an entry point and `FILES` files.
fn texts(features: bool) -> Vec<(String, String)> {
    let mut files = vec![("src/Program.mr".to_owned(), entry_text(features))];
    for file in 0..FILES {
        files.push((format!("src/File{file}.mr"), file_text(file, features)));
    }
    files
}

/// The project in `db`, which must have no error, or the benchmark measures
/// error recovery instead of the common path.
fn project(db: &TestDb, texts: &[(String, String)]) -> Project {
    let files: Vec<(&str, &str)> = texts
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let project = app(db, &files);
    let errors: Vec<String> = mora_hir::diagnostics(db, project)
        .iter()
        .chain(mora_mir::diagnostics(db, project))
        .filter(|d| d.is_error())
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    project
}

/// The program of the generated `project`, whose functions are `own` of the
/// project and `std` of the standard library, which are named under `Std`
/// (§13.7).
fn program<'db>(db: &'db TestDb, project: Project, own: usize, std: usize) -> Program<'db> {
    // Collecting runs every query the build needs.
    let program = Program::collect(db, project, &mora_codegen::MirSource).unwrap();
    let (found, mine): (Vec<_>, Vec<_>) = program
        .functions()
        .iter()
        .partition(|function| function.symbol.starts_with("_M3Std"));
    assert_eq!((mine.len(), found.len()), (own, std));
    program
}

/// Time collection after the first walk has run the queries for `project`.
fn collect<'db>(c: &mut Criterion, name: &str, db: &'db TestDb, project: Project) -> Program<'db> {
    let program = program(db, project, 1 + FILES * (FUNCTIONS * 2 + 2), 6);
    let mut group = c.benchmark_group("program");
    group.bench_function(name, |b| {
        b.iter(|| black_box(Program::collect(db, project, &mora_codegen::MirSource).unwrap()));
    });
    group.finish();
    program
}

/// The object variants of `program` in the group `name`.
fn objects(c: &mut Criterion, name: &str, program: &Program<'_>) {
    let host = Target::host().unwrap();
    let mut group = c.benchmark_group(name);
    for (id, profile) in [
        (
            "object-debug",
            Settings {
                optimize: Optimize::None,
                overflow_checks: true,
                line_tables: true,
            },
        ),
        (
            "object-release",
            Settings {
                optimize: Optimize::Speed,
                overflow_checks: false,
                line_tables: true,
            },
        ),
        (
            "object-no-debug-info",
            Settings {
                optimize: Optimize::None,
                overflow_checks: true,
                line_tables: false,
            },
        ),
        (
            "object-unoptimized-wrapping",
            Settings {
                optimize: Optimize::None,
                overflow_checks: false,
                line_tables: false,
            },
        ),
        (
            "object-optimized-checked",
            Settings {
                optimize: Optimize::Speed,
                overflow_checks: true,
                line_tables: false,
            },
        ),
    ] {
        group.bench_function(id, |b| {
            b.iter(|| black_box(Cranelift.object(program, &host, &profile).unwrap().len()));
        });
    }
    group.finish();
}

/// `object-debug-macos`: the debug object for `aarch64-macos`, which has
/// the unwind and DWARF sections in the Mach-O layout and the extra object
/// write that reads the code section's address.
fn macos_object(c: &mut Criterion, name: &str, program: &Program<'_>) {
    let target = Target::builtin("aarch64-macos").unwrap();
    let profile = Settings {
        optimize: Optimize::None,
        overflow_checks: true,
        line_tables: true,
    };
    let bytes = Cranelift.object(program, &target, &profile).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    for section in ["__eh_frame", "__debug_line"] {
        assert!(
            file.section_by_name(section).is_some(),
            "the Mach-O object has no {section}"
        );
    }
    let mut group = c.benchmark_group(name);
    group.bench_function("object-debug-macos", |b| {
        b.iter(|| black_box(Cranelift.object(program, &target, &profile).unwrap().len()));
    });
    group.finish();
}

fn sizes(c: &mut Criterion) {
    const LINKS: usize = 1000;

    let db = TestDb::isolated();
    let text = struct_chain(999);
    let project = app(&db, &[("src/Program.mr", &text)]);
    let target = Target::host().unwrap();
    mora_codegen::check_sizes(&db, project, &target).unwrap();
    c.bench_function("size/struct-chain", |b| {
        b.iter(|| mora_codegen::check_sizes(&db, black_box(project), &target).unwrap());
    });

    let mut text = String::new();
    for n in 0..LINKS {
        writeln!(text, "struct S{n} {{ public X: (S{}, int); }}", n + 1).unwrap();
    }
    writeln!(text, "struct S{LINKS} {{ public X: int; }}").unwrap();
    for n in 0..LINKS {
        writeln!(text, "struct O{n} {{ public Z: S{n}?; }}").unwrap();
    }
    let project = app(&db, &[("src/Program.mr", &text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let first = Ty::Struct(item_named(&db, project, file, "S0"));
    // `of` panics if any link has no layout, so the timed check must lay out the whole chain.
    Layouts::new(&db, &target).of(&first);
    mora_codegen::check_sizes(&db, project, &target).unwrap();
    c.bench_function("size/stored-parts", |b| {
        b.iter(|| mora_codegen::check_sizes(&db, black_box(project), &target).unwrap());
    });
}

fn cold(c: &mut Criterion) {
    // The entry, the free functions of each file, and the two methods of
    // the one struct of each file that its helpers create.
    // A storage of its own, so the queries of the standard library run as
    // in a compilation.
    let db = TestDb::isolated();
    // `Console.WriteLine` of `int` and of `string`, and the members of
    // `Formatter` they call: `Begin`, `Write` of `string` and `int`, and
    // `Print`.
    let project = project(&db, &texts(false));
    let program = collect(c, "collect", &db, project);
    objects(c, "cold", &program);
    macos_object(c, "cold", &program);
}

fn collect_main(c: &mut Criterion) {
    let db = TestDb::isolated();
    let mut files = texts(false);
    let entry = &mut files[0].1;
    *entry = format!("Main(): int {{\n{entry}return 0;\n}}\n");
    let project = project(&db, &files);
    collect(c, "collect-main", &db, project);
}

fn std_features(c: &mut Criterion) {
    // Also the function that calls each file's extension method, with that
    // method.
    let db = TestDb::isolated();
    // `Console.WriteLine` of `int` and of `string`, and the members of
    // `Formatter` they and the interpolated strings call: `Begin`, `Write`
    // of `string`, `int`, `long`, `double`, `char` and `bool`, `Finish` and
    // `Print`.
    let project = project(&db, &texts(true));
    let program = program(&db, project, 1 + FILES * (FUNCTIONS * 2 + 4), 11);
    objects(c, "std-features", &program);
}

criterion_group! {
    name = benches;
    config = Criterion::default().measurement_time(Duration::from_secs(10));
    targets = cold, collect_main, std_features, sizes
}
criterion_main!(benches);
