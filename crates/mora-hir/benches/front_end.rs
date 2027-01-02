//! Benchmarks of the front end on a generated project (§14.3, §20.6).
//!
//! - `cold/*` time one query layer that has not run yet. Setup runs the
//!   layers below it, so each time is that layer's own: `item_tree` and
//!   `bodies` exclude parsing, `signatures` excludes the def map, and
//!   `body_resolution` excludes lowering the bodies, and `infer` excludes
//!   resolving them. `infer-recovery` is `infer` on the same project with
//!   one more function per file, whose body holds each mistake that keeps
//!   a recovered type (§14.5). `body_resolution-recovery` is
//!   `body_resolution` on the project with one more function per file,
//!   whose body refers to names of the prelude the standard library does not
//!   declare yet, which wait for their milestone, and names nothing
//!   declares, so both reach the lookup of the prelude. `cold/diagnostics`
//!   starts from a fresh database and is the whole front end.
//!   `def_map-sibling-clashes-4096` puts one file in each of 4,096 sibling folders
//!   that give the same namespace name.
//!   `bodies-empty-statements` adds one function per file to `bodies`,
//!   with empty statements in its block, both branches of an `if`, a
//!   loop body and a local function.
//! - `cold/captures-tuple-places` computes local function captures after
//!   inference, with assignments to tuples of locals and fields in each file.
//! - `cold/struct-graph` runs `diagnostics` on valid chains of structs that
//!   hold the next struct directly and in a tuple, and on pairs of fields
//!   that share a struct type.
//! - `cold/struct-options` runs `diagnostics` on chains whose links hold
//!   the next struct in an option and in an optional tuple.
//! - `cold/struct-cycles` runs `diagnostics` on three cycles of struct
//!   fields per file, each reported once.
//! - `cold/export-names` is `diagnostics` on the project with one more part
//!   per file whose functions carry `@Export` with valid names, which
//!   report `MR0508`, and with names that are refused, which report
//!   `MR0455`. The generated project holds no `@Export`, since every valid
//!   one is an error until M5.19.
//! - `cold/entry-mains` runs `diagnostics` with one more type per file
//!   whose static `Main` competes with the top-level statements (§4.6),
//!   including a type with two such methods.
//! - `cold/declared-again` checks duplicate declarations across files and
//!   collisions with types, macros and subfolder names.
//! - `cold/overloads` checks 2,000 overloads of one function and one method,
//!   2,000 fields and 200 files with one extension name on distinct types.
//! - `edit/*` change one file of a checked project and check it again.
//! - `std-features/*` run `infer` and the whole front end, as `cold/infer`
//!   and `cold/diagnostics` do, on the project with one more part per file
//!   that uses what the standard library brings: an extension block with a
//!   method and a getter and their calls, a branch that ends in `Todo()`,
//!   which never returns, and an interpolated string with a hole of each of
//!   `int`, `long`, `double`, `char`, `bool` and `string`.
//!
//! The project depends on the standard library embedded in the toolchain,
//! as every compilation does, so the calls of `Console`, the interpolated
//! strings and `Length` are checked against its declarations;
//! `cold/diagnostics` includes reading what of it the project uses.
//!
//! `cargo bench -p mora-hir --bench front_end`, or `cargo xtask bench-compare`
//! to compare a branch with `origin/main`.

// Benchmark code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::fmt::Write;
use std::hint::black_box;
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use mora_hir::{
    FolderProblem, ItemId, body, body_owners, body_resolution, body_source_map, def_map,
    diagnostics, infer, item_tree, local_functions, parse, signature,
};
use mora_span::{Dependency, FileId, Project, ProjectKind, SourceFile, SourceText};
use salsa::Setter;

/// Folders of the generated project, each a namespace.
const FOLDERS: usize = 10;
/// Files in each folder.
const FILES: usize = 10;
/// Overloads per function and method in `cold/overloads`.
const OVERLOADS: usize = 2_000;
/// Files that each extend a different receiver in `cold/overloads`.
const EXTENSION_FILES: usize = 200;

#[salsa::db]
#[derive(Clone, Default)]
struct Database {
    storage: salsa::Storage<Self>,
}

#[salsa::db]
impl salsa::Database for Database {}

#[salsa::db]
impl mora_span::Db for Database {}

/// One file of the generated project: structs, a class and free functions
/// whose bodies use locals, control flow, calls and interpolation. `edit`
/// changes one function body without changing any declaration.
fn file_text(folder: usize, file: usize, edit: u32) -> String {
    let mut text = String::new();
    let n = format!("{folder}_{file}");
    for s in 0..4 {
        writeln!(
            text,
            "public struct Point{n}_{s} {{\n\
             \x20   public X: int;\n\
             \x20   public Y: int;\n\
             \x20   public Name: string;\n\
             \n\
             \x20   public Length(): int {{\n\
             \x20       let dx = X * X;\n\
             \x20       var total = dx + Y * Y;\n\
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
             \x20   public Scaled(factor: int): Point{n}_{s} => new Point{n}_{s} {{ X = X * factor, Y = Y * factor, Name = Name }};\n\
             }}\n"
        )
        .unwrap();
    }
    writeln!(
        text,
        "public class Store{n} {{\n\
         \x20   private _count: int;\n\
         \x20   private _last: Point{n}_0;\n\
         \n\
         \x20   public Add(p: Point{n}_0): int {{\n\
         \x20       _last = p;\n\
         \x20       _count = _count + p.Length();\n\
         \x20       return _count;\n\
         \x20   }}\n\
         \n\
         \x20   public Describe(prefix: string): string => $\"{{prefix}}: {{_count}} points\";\n\
         }}\n"
    )
    .unwrap();
    for f in 0..6 {
        // Only the first helper's body depends on `edit`.
        let factor = if f == 0 { edit } else { 1 };
        writeln!(
            text,
            "public Helper{n}_{f}(a: int, b: string, flag: bool): int {{\n\
             \x20   var sum = 0;\n\
             \x20   for (var i = 0; i < a; i++) {{\n\
             \x20       if (flag && i % 2 == 0) {{\n\
             \x20           sum += i * {factor};\n\
             \x20       }} else {{\n\
             \x20           sum -= 1;\n\
             \x20       }}\n\
             \x20   }}\n\
             \x20   let label = $\"{{b}} {{sum}}\";\n\
             \x20   return sum + label.Length;\n\
             }}\n"
        )
        .unwrap();
    }
    text
}

/// The part per file, added to [`file_text`], that uses what the standard
/// library brings: an extension block of the file's first struct with a
/// method and a getter, a function that calls both after a branch that
/// ends in `Todo()`, and one that interpolates a value of each primitive
/// type it formats.
fn features_text(folder: usize, file: usize) -> String {
    let n = format!("{folder}_{file}");
    format!(
        "public extension (p: Point{n}_0) {{\n\
         \x20   public Sum(): int => p.X + p.Y;\n\
         \x20   public Area: int => p.X * p.Y;\n\
         }}\n\
         public Measure{n}(p: Point{n}_0, a: int): int {{\n\
         \x20   if (a < 0) {{\n\
         \x20       Todo();\n\
         \x20   }}\n\
         \x20   return p.Length() + p.Sum() + p.Area;\n\
         }}\n\
         public Show{n}(i: int, l: long, d: double, c: char, f: bool, s: string): string =>\n\
         \x20   $\"{{i}} {{l}} {{d}} {{c}} {{f}} {{s}}\";\n"
    )
}

/// Each file adds local functions that assign through tuples of places.
fn tuple_places_text(folder: usize, file: usize) -> String {
    let n = format!("{folder}_{file}");
    format!(
        "public struct Pair{n} {{\n\
         \x20   public mut X: int;\n\
         \x20   public mut Y: int;\n\
         \x20   public mut Flip() {{\n\
         \x20       SwapFields() {{ (X, this.Y) = (Y, X); }}\n\
         \x20       SwapFields();\n\
         \x20   }}\n\
         }}\n\
         public Move{n}() {{\n\
         \x20   var x = 1;\n\
         \x20   var y = 2;\n\
         \x20   var z = 3;\n\
         \x20   var p = new Pair{n} {{ X = 1, Y = 2 }};\n\
         \x20   Rotate() {{ (x, y, z) = (y, z, x); }}\n\
         \x20   Nested() {{ ((x, _), p.X) = ((z, y), x); }}\n\
         \x20   Rotate();\n\
         \x20   Nested();\n\
         }}\n"
    )
}

/// A function per file, added to [`file_text`], whose body holds each
/// mistake that keeps a recovered type (§14.5), with the declarations its
/// calls need. [`check_recovery`] lists the codes it reports.
fn mistakes_text(folder: usize, file: usize) -> String {
    let n = format!("{folder}_{file}");
    format!(
        "public struct Secret{n} {{\n\
         \x20   public V: int;\n\
         \n\
         \x20   private Hidden(): int => V;\n\
         }}\n\
         public Over{n}(x: int, y: int): int => x;\n\
         public Over{n}(x: string, y: int): int => y;\n\
         public Scale{n}(x: int, f: long): int => x;\n\
         public Scale{n}(x: long, f: int): int => f;\n\
         public Measure{n}(t: string): int => 0;\n\
         public Broken{n}(a: int, secret: Secret{n}): int {{\n\
         \x20   let c: int = cout;\n\
         \x20   let m: int = 0x;\n\
         \x20   let d: double = 1e400;\n\
         \x20   let q: int = 1 + ;\n\
         \x20   let o: int = \"a\" - a;\n\
         \x20   let k: int = a();\n\
         \x20   let w = Over{n}(a, true);\n\
         \x20   let t = Scale{n}(2, 3);\n\
         \x20   let g = Over{n}(y: 1, 2);\n\
         \x20   let l = Measure{n}(1);\n\
         \x20   let h = secret.Hidden();\n\
         \x20   let s: Secret{n} = new int();\n\
         \x20   return c + m + q + o + k + w + t + g + l + h + s.V;\n\
         }}\n"
    )
}

/// A chain with two paths to each link and a final field of type `last`.
/// With `options`, both paths to the next link go through options.
fn struct_links(n: &str, options: bool, last: &str) -> String {
    let suffix = if options { "?" } else { "" };
    let mut text = String::new();
    for k in 0..7 {
        let next = k + 1;
        writeln!(
            text,
            "struct Link{n}_{k} {{\n\
             \x20   public Next: Link{n}_{next}{suffix};\n\
             \x20   public Pair: (Link{n}_{next}, int){suffix};\n\
             }}"
        )
        .unwrap();
    }
    writeln!(text, "struct Link{n}_7 {{ public X: {last}; }}").unwrap();
    text
}

/// A chain with two paths to each link and a struct that doubles at each step.
fn struct_graph_text(folder: usize, file: usize) -> String {
    let n = format!("{folder}_{file}");
    let mut text = struct_links(&n, false, "int");
    writeln!(text, "struct Twice{n}_0 {{ public A: long; }}").unwrap();
    for k in 1..=6 {
        let before = k - 1;
        writeln!(
            text,
            "struct Twice{n}_{k} {{\n\
             \x20   public A: Twice{n}_{before};\n\
             \x20   public B: Twice{n}_{before};\n\
             }}"
        )
        .unwrap();
    }
    text
}

/// A direct cycle, one through a tuple and one through two structs.
fn struct_cycles_text(folder: usize, file: usize) -> String {
    let n = format!("{folder}_{file}");
    format!(
        "struct Direct{n} {{ public Next: Direct{n}; }}\n\
         struct Paired{n} {{ public Pair: (Paired{n}, int); }}\n\
         struct Left{n} {{ public Other: Right{n}; }}\n\
         struct Right{n} {{ public Other: Left{n}; }}\n"
    )
}

/// Functions per file, added to [`file_text`], that carry `@Export`: one with
/// a valid name, which reports `MR0508`, and five that report `MR0455`, one
/// for each way the check refuses a name. [`check_exports`] lists the codes.
fn exports_text(folder: usize, file: usize) -> String {
    let n = format!("{folder}_{file}");
    format!(
        "@Export(Name = \"Visible{n}\")\n\
         public Visible{n}(): int => 1;\n\
         @Export(Name = \"_hidden{n}\")\n\
         public Hidden{n}(): int => 1;\n\
         @Export(Name = \"main\")\n\
         public Reserved{n}(): int => 1;\n\
         @Export(Name = \"1{n}\")\n\
         public Digit{n}(): int => 1;\n\
         @Export(\"Positional{n}\")\n\
         public Positional{n}(): int => 1;\n\
         @Export\n\
         public Bare{n}(): int => 1;\n"
    )
}

/// A function per file, added to [`file_text`], whose body refers to names of
/// the prelude that the standard library does not declare yet (`Result`,
/// `Ok`), which wait for their milestone, and names nothing declares
/// (`cout`, `cerr`). [`check_waits`] lists what it reports.
fn waits_text(folder: usize, file: usize) -> String {
    let n = format!("{folder}_{file}");
    format!(
        "public Waits{n}(a: int): int {{\n\
         \x20   let r = Result.Ok(a);\n\
         \x20   let o = Ok(a);\n\
         \x20   let c: int = cout;\n\
         \x20   let e: int = cerr;\n\
         \x20   return a + c + e;\n\
         }}\n"
    )
}

/// A function per file with empty statements in several scopes.
fn empty_statements_text(folder: usize, file: usize) -> String {
    let n = format!("{folder}_{file}");
    format!(
        "public Semicolons{n}(c: bool): int {{\n\
         \x20   ;;\n\
         \x20   if (c) ; else ;\n\
         \x20   while (c) ;\n\
         \x20   Inner(): int {{ ; return 2; }}\n\
         \x20   return Inner();\n\
         }}\n"
    )
}

/// Repeat the preceding file's first struct, wrapping at the start of
/// each folder. Keep the repeated names out of the ordinary function bodies.
fn declared_again_text(folder: usize, file: usize) -> String {
    let previous = (file + FILES - 1) % FILES;
    let mut text = format!(
        "struct Shared{file} {{}}\n\
         struct Shared{previous} {{}}\n\
         struct Action{file} {{}}\n\
         Action{file}() {{}}\n\
         macro Limit{file}(x: Expr) {{}}\n\
         const Limit{file}: int = 1;\n\
         file struct Local {{}}\n\
         struct Billing {{}}\n"
    );
    text.push_str(&file_text(folder, file, 1));
    text
}

/// Distinct parameter types keep every function and method in its overload set.
fn overloads_text() -> String {
    let mut text = String::new();
    for i in 0..OVERLOADS {
        writeln!(text, "public struct S{i} {{}}\npublic Over(a: S{i}) {{}}").unwrap();
    }
    text.push_str("public struct Members {\n");
    for i in 0..OVERLOADS {
        writeln!(
            text,
            "    public Field{i}: int;\n    public M(a: S{i}) {{}}"
        )
        .unwrap();
    }
    text.push_str("}\n");
    text
}

/// A generated project and its source files.
struct Generated {
    db: Database,
    project: Project,
    files: Vec<SourceFile>,
}

/// The main benchmark project: 101 files, about 17,000 lines.
fn generate() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1))
}

/// The generated project with [`features_text`] added to each file.
fn generate_with_features() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1) + &features_text(folder, file))
}

/// The generated project with [`tuple_places_text`] added to each file.
fn generate_with_tuple_places() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1) + &tuple_places_text(folder, file))
}

/// The generated project with [`mistakes_text`] added to each file.
fn generate_with_mistakes() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1) + &mistakes_text(folder, file))
}

/// The generated project with [`struct_graph_text`] added to each file.
fn generate_with_struct_graph() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1) + &struct_graph_text(folder, file))
}

/// The generated project with a chain of option fields in each file.
fn generate_with_struct_options() -> Generated {
    generate_with(|folder, file| {
        file_text(folder, file, 1) + &struct_links(&format!("{folder}_{file}"), true, "int")
    })
}

/// The same option chain with its last link holding the first through an option.
fn generate_with_option_cycles() -> Generated {
    generate_with(|folder, file| {
        let n = format!("{folder}_{file}");
        file_text(folder, file, 1) + &struct_links(&n, true, &format!("Link{n}_0?"))
    })
}

/// The generated project with [`struct_cycles_text`] added to each file.
fn generate_with_struct_cycles() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1) + &struct_cycles_text(folder, file))
}

/// The generated project with [`exports_text`] added to each file.
fn generate_with_exports() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1) + &exports_text(folder, file))
}

/// The part after each struct name and the extra error it adds, if any.
const ENTRY_MAINS: &[(&str, Option<&str>)] = &[
    (" { static Main(args: string[]) {} }", None),
    (" { static Main() {} static Main() {} }", Some("MR0124")),
    (" { static Main<T>() {} }", Some("MR0119")),
    ("<T> { static Main() {} }", Some("MR0119")),
    ("<T> { struct Inner { static Main() {} } }", Some("MR0119")),
    ("<T> { static Main<U>(x: int) {} }", Some("MR0119")),
    (" { static Main(x: int) {} }", Some("MR0119")),
    (" { static Main(ref args: string[]) {} }", Some("MR0119")),
    (" { static Main(move args: string[]) {} }", Some("MR0119")),
    (" { static Main(params args: string[]) {} }", Some("MR0119")),
    (" { static Main(args: string[] = []) {} }", Some("MR0119")),
    (
        " { static Main(args: string[], n: int) {} }",
        Some("MR0119"),
    ),
    (" { static Main(args: Strin[]) {} }", Some("MR0127")),
    (" { static Main(args: (int, Missing)) {} }", Some("MR0127")),
    (" { static Main(): string => \"x\"; }", Some("MR0120")),
];

fn cold_entry_mains() -> Generated {
    generate_with(|folder, file| {
        let (shape, _) = ENTRY_MAINS[(folder * FILES + file) % ENTRY_MAINS.len()];
        let mut text = file_text(folder, file, 1);
        writeln!(text, "struct Entry{folder}_{file}{shape}").unwrap();
        text
    })
}

/// The generated project with [`waits_text`] added to each file.
fn generate_with_waits() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1) + &waits_text(folder, file))
}

/// The generated project with [`empty_statements_text`] added to each file.
fn generate_with_empty_statements() -> Generated {
    generate_with(|folder, file| file_text(folder, file, 1) + &empty_statements_text(folder, file))
}

fn generate_with(text: fn(usize, usize) -> String) -> Generated {
    generate_project(feature_files(text))
}

fn feature_files(text: fn(usize, usize) -> String) -> impl Iterator<Item = (String, String)> {
    (0..FOLDERS).flat_map(move |folder| {
        (0..FILES).map(move |file| {
            (
                format!("src/Feature{folder}/File{file}.mr"),
                text(folder, file),
            )
        })
    })
}

fn generate_with_declared_again() -> Generated {
    let subfolders =
        (0..FOLDERS).map(|folder| (format!("src/Feature{folder}/Billing/X.mr"), String::new()));
    generate_project(feature_files(declared_again_text).chain(subfolders))
}

/// All the extensions have the same method name on distinct receivers.
fn generate_with_overloads() -> Generated {
    let overloads = ("src/Overloads.mr".to_owned(), overloads_text());
    let extensions = (0..EXTENSION_FILES).map(|i| {
        (
            format!("src/Extensions/File{i}.mr"),
            format!(
                "public struct T{i} {{}}\n\
                 public extension (v: T{i}) {{\n\
                 \x20   public Describe(): int => {i};\n\
                 }}\n"
            ),
        )
    });
    generate_project(std::iter::once(overloads).chain(extensions))
}

/// The folders per [`generate_with_sibling_clashes`]: `2^12` names, each of
/// twelve separators (`-` or `_`) and a final `x`, which all give the
/// namespace `X`. At this size a scan of the earlier siblings for each folder
/// shows as seconds; the linear pass takes milliseconds.
const CLASH_SIBLINGS: usize = 1 << 12;

/// One empty file in each of [`CLASH_SIBLINGS`] sibling folders that give one
/// namespace name.
fn generate_with_sibling_clashes() -> Generated {
    generate_project((0..CLASH_SIBLINGS).map(|bits| {
        let separators: String = (0..12)
            .map(|bit| if bits >> bit & 1 == 0 { '-' } else { '_' })
            .collect();
        (format!("src/{separators}x/Clash.mr"), String::new())
    }))
}

/// The entry file and the given sources, with the embedded standard library
/// as dependency `Std`. The layer benchmarks walk only the project's files.
fn generate_project(sources: impl IntoIterator<Item = (String, String)>) -> Generated {
    let db = Database::default();
    let mut files = Vec::new();
    let mut next = 0;
    let mut add = |db: &Database, path: String, text: String| {
        let file = SourceFile::new(db, FileId::new(next), path, SourceText::new(text).unwrap());
        next += 1;
        file
    };
    files.push(add(
        &db,
        "src/Program.mr".into(),
        "Console.WriteLine(\"hello\");\n".into(),
    ));
    for (path, text) in sources {
        files.push(add(&db, path, text));
    }
    let std = Dependency {
        name: mora_hir::STD.into(),
        project: mora_std::project(&db, |path, text| add(&db, path.into(), text.into())),
    };
    let project = Project::new(
        &db,
        "bench-app".into(),
        files.clone(),
        "BenchApp".into(),
        ProjectKind::App,
        "src/Program.mr".into(),
        vec![std],
        false,
    );
    Generated { db, project, files }
}

/// Runs `parse` on every file.
fn parsed() -> Generated {
    parse_all(generate())
}

/// [`parsed`] for the project with [`empty_statements_text`] added.
fn parsed_with_empty_statements() -> Generated {
    parse_all(generate_with_empty_statements())
}

fn parse_all(g: Generated) -> Generated {
    for &file in &g.files {
        black_box(parse(&g.db, file));
    }
    g
}

/// Runs `item_tree` on every file.
fn lowered() -> Generated {
    lower(generate())
}

fn lower(g: Generated) -> Generated {
    for &file in &g.files {
        black_box(item_tree(&g.db, file));
    }
    g
}

/// Runs `def_map` and lowers every body, for the resolution benchmark.
fn bodies_lowered() -> Generated {
    lower_bodies(lowered())
}

fn lower_bodies(g: Generated) -> Generated {
    black_box(def_map(&g.db, g.project));
    for &file in &g.files {
        for owner in body_owners(&g.db, file) {
            black_box(body(&g.db, file, owner));
        }
    }
    g
}

/// Resolves every body and lowers every signature, for the inference
/// benchmark.
fn bodies_resolved() -> Generated {
    resolve_bodies(bodies_lowered())
}

/// [`bodies_lowered`] for the project with [`waits_text`] added.
fn bodies_lowered_with_waits() -> Generated {
    lower_bodies(lower(generate_with_waits()))
}

/// [`bodies_resolved`] for the project with [`mistakes_text`] added.
fn bodies_resolved_with_mistakes() -> Generated {
    resolve_bodies(lower_bodies(lower(generate_with_mistakes())))
}

fn resolve_bodies(g: Generated) -> Generated {
    for item in items(&g) {
        black_box(signature(&g.db, item));
    }
    for &file in &g.files {
        for owner in body_owners(&g.db, file) {
            black_box(body_resolution(&g.db, g.project, file, owner));
        }
    }
    g
}

/// Runs inference on every body of the generated project.
fn infer_bodies(g: Generated) -> Generated {
    for &file in &g.files {
        for owner in body_owners(&g.db, file) {
            black_box(infer(&g.db, g.project, file, owner));
        }
    }
    g
}

/// Every item of every file, for the signature benchmark.
fn items(g: &Generated) -> Vec<ItemId> {
    g.files
        .iter()
        .flat_map(|&file| {
            item_tree(&g.db, file).items().map(move |(item, _)| ItemId {
                project: g.project,
                file,
                item,
            })
        })
        .collect()
}

fn cold(c: &mut Criterion) {
    let mut group = c.benchmark_group("cold");
    // Each iteration takes tens of milliseconds, so 100 samples need longer
    // than criterion's default five seconds.
    group
        .sample_size(50)
        .measurement_time(Duration::from_secs(8));
    group.bench_function("parse", |b| {
        b.iter_batched(
            generate,
            |g| {
                for &file in &g.files {
                    black_box(parse(&g.db, file).errors().len());
                }
                g
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("item_tree", |b| {
        b.iter_batched(
            parsed,
            |g| {
                for &file in &g.files {
                    black_box(item_tree(&g.db, file).items().count());
                }
                g
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("def_map", |b| {
        b.iter_batched(
            lowered,
            |g| {
                black_box(def_map(&g.db, g.project).files().count());
                g
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("def_map-sibling-clashes-4096", |b| {
        b.iter_batched(
            || lower(generate_with_sibling_clashes()),
            |g| {
                black_box(def_map(&g.db, g.project).folder_problems().len());
                g
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("signatures", |b| {
        b.iter_batched(
            || {
                let g = lowered();
                black_box(def_map(&g.db, g.project));
                let items = items(&g);
                (g, items)
            },
            |(g, items)| {
                for &item in &items {
                    black_box(signature(&g.db, item));
                }
                (g, items)
            },
            BatchSize::LargeInput,
        );
    });
    let measure_bodies = |g: Generated| {
        for &file in &g.files {
            for owner in body_owners(&g.db, file) {
                black_box(body(&g.db, file, owner).exprs.len());
            }
        }
        g
    };
    group.bench_function("bodies", |b| {
        b.iter_batched(parsed, measure_bodies, BatchSize::LargeInput);
    });
    group.bench_function("bodies-empty-statements", |b| {
        b.iter_batched(
            parsed_with_empty_statements,
            measure_bodies,
            BatchSize::LargeInput,
        );
    });
    group.bench_function("body_resolution", |b| {
        b.iter_batched(
            bodies_lowered,
            |g| {
                for &file in &g.files {
                    for owner in body_owners(&g.db, file) {
                        black_box(body_resolution(&g.db, g.project, file, owner).paths.len());
                    }
                }
                g
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("body_resolution-recovery", |b| {
        b.iter_batched(
            bodies_lowered_with_waits,
            |g| {
                for &file in &g.files {
                    for owner in body_owners(&g.db, file) {
                        black_box(body_resolution(&g.db, g.project, file, owner).paths.len());
                    }
                }
                g
            },
            BatchSize::LargeInput,
        );
    });
    group.bench_function("infer", |b| {
        b.iter_batched(bodies_resolved, infer_bodies, BatchSize::LargeInput);
    });
    group.bench_function("infer-recovery", |b| {
        b.iter_batched(
            bodies_resolved_with_mistakes,
            infer_bodies,
            BatchSize::LargeInput,
        );
    });
    group.bench_function("captures-tuple-places", |b| {
        b.iter_batched(
            || {
                let g = lower_bodies(lower(generate_with_tuple_places()));
                infer_bodies(resolve_bodies(g))
            },
            |g| {
                for &file in &g.files {
                    for owner in body_owners(&g.db, file) {
                        black_box(local_functions(&g.db, g.project, file, owner));
                    }
                }
                g
            },
            BatchSize::LargeInput,
        );
    });
    let mut bench_diagnostics = |name: &str, setup: fn() -> Generated| {
        group.bench_function(name, |b| {
            b.iter_batched(
                setup,
                |g| {
                    black_box(diagnostics(&g.db, g.project).len());
                    g
                },
                BatchSize::LargeInput,
            );
        });
    };
    bench_diagnostics("struct-graph", generate_with_struct_graph);
    bench_diagnostics("struct-options", generate_with_struct_options);
    bench_diagnostics("struct-cycles", generate_with_struct_cycles);
    bench_diagnostics("diagnostics", generate);
    bench_diagnostics("export-names", generate_with_exports);
    bench_diagnostics("entry-mains", cold_entry_mains);
    bench_diagnostics("declared-again", generate_with_declared_again);
    bench_diagnostics("overloads", generate_with_overloads);
    group.finish();
}

fn std_features(c: &mut Criterion) {
    let mut group = c.benchmark_group("std-features");
    group
        .sample_size(50)
        .measurement_time(Duration::from_secs(8));
    group.bench_function("infer", |b| {
        b.iter_batched(
            || resolve_bodies(lower_bodies(lower(generate_with_features()))),
            infer_bodies,
            BatchSize::LargeInput,
        );
    });
    group.bench_function("diagnostics", |b| {
        b.iter_batched(
            generate_with_features,
            |g| {
                black_box(diagnostics(&g.db, g.project).len());
                g
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn incremental(c: &mut Criterion) {
    let mut group = c.benchmark_group("edit");
    group.bench_function("body", |b| {
        let mut g = generate();
        let file = g.files[1];
        let texts =
            [file_text(0, 0, 1), file_text(0, 0, 2)].map(|text| SourceText::new(text).unwrap());
        black_box(diagnostics(&g.db, g.project).len());
        let mut edit = 0;
        b.iter(|| {
            edit = 1 - edit;
            file.set_text(&mut g.db).to(texts[edit].clone());
            black_box(diagnostics(&g.db, g.project).len())
        });
    });
    group.bench_function("signature", |b| {
        let mut g = generate();
        let file = g.files[1];
        let original = file_text(0, 0, 1);
        let changed =
            SourceText::new(original.replace("Helper0_0_0(a: int", "Helper0_0_0(a: long")).unwrap();
        let original = SourceText::new(original).unwrap();
        black_box(diagnostics(&g.db, g.project).len());
        let mut flip = false;
        b.iter(|| {
            flip = !flip;
            let text = if flip { &changed } else { &original };
            file.set_text(&mut g.db).to(text.clone());
            black_box(diagnostics(&g.db, g.project).len())
        });
    });
    group.finish();
}

fn check_syntax(g: &Generated) {
    for &file in &g.files {
        let errors = parse(&g.db, file).errors();
        assert!(errors.is_empty(), "{}: {errors:?}", file.path(&g.db));
    }
}

/// The generated project must be valid, or the benchmarks measure error
/// recovery instead of the common path.
fn check_generated(_: &mut Criterion) {
    let g = generate();
    check_syntax(&g);
    let found = diagnostics(&g.db, g.project);
    assert!(found.is_empty(), "{found:#?}");
    let g = generate_with_features();
    let found = diagnostics(&g.db, g.project);
    assert!(found.is_empty(), "{found:#?}");
    let g = generate_with_tuple_places();
    let found = diagnostics(&g.db, g.project);
    assert!(found.is_empty(), "{found:#?}");
    let g = generate_with_empty_statements();
    let found = diagnostics(&g.db, g.project);
    assert!(found.is_empty(), "{found:#?}");
    for &file in &g.files[1..] {
        let text = file.text(&g.db);
        let mut count = 0;
        for owner in body_owners(&g.db, file) {
            let map = body_source_map(&g.db, file, owner);
            count += map
                .block_ends
                .values()
                .filter(|&&end| &text[end] == ";")
                .count();
        }
        assert_eq!(count, 6, "{}", file.path(&g.db));
    }
}

fn check_sibling_clashes(_: &mut Criterion) {
    let g = generate_with_sibling_clashes();
    let problems = def_map(&g.db, g.project).folder_problems();
    // The first folder makes the namespace and every later one clashes with it.
    assert_eq!(problems.len(), CLASH_SIBLINGS - 1);
    for problem in problems {
        let FolderProblem::Clash { same_in_nfc, .. } = problem else {
            panic!("unexpected folder problem: {problem:?}");
        };
        assert_eq!(same_in_nfc, &None);
    }
}

/// The number of diagnostics of each code in the generated project.
fn diagnostic_counts(g: &Generated) -> BTreeMap<String, usize> {
    let mut found = BTreeMap::new();
    for diagnostic in diagnostics(&g.db, g.project) {
        *found.entry(diagnostic.code.to_string()).or_default() += 1;
    }
    found
}

/// The project with [`mistakes_text`] added reports each mistake once in
/// every file, and nothing else, so `infer-recovery` measures recovery and
/// not a cascade of errors. The lexer and the parser report the unreadable
/// literal (`MR0014`), the literal too large for a `double` (`MR0010`) and
/// the missing operand (`MR0110`); the checks of the bodies the rest.
fn check_recovery(_: &mut Criterion) {
    let g = generate_with_mistakes();
    let generated = FOLDERS * FILES;
    let syntax: usize = g
        .files
        .iter()
        .map(|&file| parse(&g.db, file).errors().len())
        .sum();
    assert_eq!(syntax, 3 * generated);
    let found = diagnostic_counts(&g);
    let expected: BTreeMap<String, usize> = [
        "MR0127", "MR0129", "MR0154", "MR0203", "MR0204", "MR0205", "MR0206", "MR0207", "MR0208",
    ]
    .iter()
    .map(|code| ((*code).to_owned(), generated))
    .collect();
    assert_eq!(found, expected);
}

/// Multiple paths to a struct form a cycle only when a link leads back.
fn check_struct_graph(_: &mut Criterion) {
    for generate in [generate_with_struct_graph, generate_with_struct_options] {
        let g = generate();
        let found = diagnostics(&g.db, g.project);
        assert!(found.is_empty(), "{found:#?}");
    }
    assert_eq!(
        diagnostic_counts(&generate_with_option_cycles()),
        BTreeMap::from([("MR0150".to_owned(), FOLDERS * FILES)])
    );
}

/// Each of the three cycles per file reports once.
fn check_struct_cycles(_: &mut Criterion) {
    assert_eq!(
        diagnostic_counts(&generate_with_struct_cycles()),
        BTreeMap::from([("MR0150".to_owned(), 3 * FOLDERS * FILES)])
    );
}

/// The project with [`exports_text`] added reports one `MR0508` for the valid
/// name and five `MR0455` diagnostics for the refused exports in every file, and
/// nothing else, so `export-names` measures the check of `@Export` and not a
/// cascade of errors.
fn check_exports(_: &mut Criterion) {
    let g = generate_with_exports();
    let generated = FOLDERS * FILES;
    let found = diagnostic_counts(&g);
    let expected: BTreeMap<String, usize> = [("MR0455", 5), ("MR0508", 1)]
        .iter()
        .map(|(code, count)| ((*code).to_owned(), count * generated))
        .collect();
    assert_eq!(found, expected);
}

fn check_declared_again(_: &mut Criterion) {
    let g = generate_with_declared_again();
    let mut counts = BTreeMap::<FileId, usize>::new();
    for diagnostic in diagnostics(&g.db, g.project) {
        assert_eq!(diagnostic.code, mora_diag::codes::MR0146, "{diagnostic:?}");
        *counts.entry(diagnostic.primary.span.file).or_default() += 1;
    }
    check_syntax(&g);
    for folder in g.files[1..=FOLDERS * FILES].as_chunks::<FILES>().0 {
        for (index, file) in folder.iter().enumerate() {
            // Action, Limit and Billing in every file. Shared repeats once
            // after the first file and once more in the last for the wrap.
            let expected = 3 + usize::from(index > 0) + usize::from(index == FILES - 1);
            let found = counts.remove(&file.id(&g.db)).unwrap_or_default();
            assert_eq!(found, expected, "{}", file.path(&g.db));
        }
    }
    assert!(counts.is_empty(), "{counts:?}");
}

fn check_overloads(_: &mut Criterion) {
    let g = generate_with_overloads();
    check_syntax(&g);
    let map = def_map(&g.db, g.project);
    let root = map.namespace(map.root());
    assert_eq!(root.items["Over"].len(), OVERLOADS);

    let [members] = root.items["Members"].as_slice() else {
        panic!("expected one Members struct");
    };
    assert_eq!(members.file.path(&g.db), "src/Overloads.mr");
    let item = item_tree(&g.db, members.file).item(members.item);
    assert_eq!(item.members.len(), OVERLOADS);
    assert_eq!(item.values.len(), OVERLOADS);

    let [_, overloads, extensions @ ..] = g.files.as_slice() else {
        panic!("expected the entry file and the overloads file");
    };
    assert_eq!(*overloads, members.file);
    assert_eq!(extensions.len(), EXTENSION_FILES);
    for (i, &file) in extensions.iter().enumerate() {
        let path = file.path(&g.db);
        assert_eq!(path, &format!("src/Extensions/File{i}.mr"));
        let [block] = item_tree(&g.db, file).extensions() else {
            panic!("{path}: expected one extension block");
        };
        let [method] = block.members.as_slice() else {
            panic!("{path}: expected one extension member");
        };
        assert!(method.is_method, "{path}");
        assert_eq!(method.name, "Describe", "{path}");
    }

    let found = diagnostics(&g.db, g.project);
    assert!(found.is_empty(), "{found:#?}");
}

/// Every candidate conflicts with the statements, even an invalid one.
fn check_entry_mains(_: &mut Criterion) {
    let generated = FOLDERS * FILES;
    let mut expected = BTreeMap::from([("MR0124".to_owned(), generated)]);
    for (_, code) in ENTRY_MAINS.iter().cycle().take(generated) {
        if let Some(code) = code {
            *expected.entry((*code).to_owned()).or_default() += 1;
        }
    }
    assert_eq!(diagnostic_counts(&cold_entry_mains()), expected);
}

/// The project with [`waits_text`] added reports only the two names
/// nothing declares, once each in every file (`MR0127`): the names of the
/// prelude wait, so `body_resolution-recovery` measures the lookup that
/// finds them, and not a cascade of errors.
fn check_waits(_: &mut Criterion) {
    let g = generate_with_waits();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    for diagnostic in diagnostics(&g.db, g.project) {
        *found.entry(diagnostic.message.clone()).or_default() += 1;
    }
    let generated = FOLDERS * FILES;
    let expected: BTreeMap<String, usize> = ["cannot find `cerr`", "cannot find `cout`"]
        .iter()
        .map(|message| ((*message).to_owned(), generated))
        .collect();
    assert_eq!(found, expected);
}

criterion_group!(
    benches,
    check_generated,
    check_sibling_clashes,
    check_recovery,
    check_struct_graph,
    check_struct_cycles,
    check_exports,
    check_entry_mains,
    check_declared_again,
    check_overloads,
    check_waits,
    cold,
    std_features,
    incremental
);
criterion_main!(benches);
