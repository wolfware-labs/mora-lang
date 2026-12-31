use super::*;
use crate::diagnostics;
use crate::test_support::{TestDb, app, codes};

#[test]
fn entry_points() {
    let db = TestDb::new();
    let entry = |files: &[(&str, &str)]| {
        let project = app(&db, files);
        (entry_point(&db, project), codes(diagnostics(&db, project)))
    };
    let (point, reported) = entry(&[("src/Program.mr", "let x = 1;\nHelper() {}\n")]);
    assert!(matches!(point, EntryPoint::Statements(_)), "{point:?}");
    assert!(reported.is_empty());

    // Only a function counts, not a type named `Main`.
    let (point, _) = entry(&[("src/Program.mr", "let x = 1;\nclass Main {}\n")]);
    assert!(matches!(point, EntryPoint::Statements(_)), "{point:?}");

    let (point, reported) = entry(&[("src/App.mr", "class App {\n    static Main() {}\n}\n")]);
    assert!(matches!(point, EntryPoint::Main(_)), "{point:?}");
    assert!(reported.is_empty());

    // An instance method named `Main` is not an entry point.
    let (point, _) = entry(&[("src/App.mr", "class App {\n    Main() {}\n}\n")]);
    assert_eq!(point, EntryPoint::None);

    let (point, reported) = entry(&[("src/Program.mr", "let x = 1;\nMain() {}\n")]);
    assert_eq!(point, EntryPoint::Conflict);
    assert_eq!(reported, ["MR0124"]);

    let (_, reported) = entry(&[("src/A.mr", "Main() {}\n"), ("src/B.mr", "Main() {}\n")]);
    assert_eq!(reported, ["MR0124"]);

    let (_, reported) = entry(&[
        ("src/Program.mr", "let x = 1;\n"),
        ("src/Util.mr", "let y = 2;\n"),
    ]);
    assert_eq!(reported, ["MR0125"]);

    let lib = db.project(
        "lib",
        ProjectKind::Lib,
        &[("src/Lib.mr", "let x = 1;\n")],
        Vec::new(),
    );
    assert_eq!(entry_point(&db, lib), EntryPoint::None);
    assert_eq!(codes(diagnostics(&db, lib)), ["MR0125"]);

    let lib = db.project(
        "lib-attributed",
        ProjectKind::Lib,
        &[("src/Lib.mr", "public struct S {}\n@Cfg(Debug = true) ;\n")],
        Vec::new(),
    );
    let (point, reported) = entry(&[
        ("src/Program.mr", "@Cfg(Debug = true) ;\n"),
        ("src/App.mr", "Main() {}\n"),
    ]);
    let library = codes(diagnostics(&db, lib));
    assert!(library.is_empty(), "{library:?}, {point:?}, {reported:?}");
    assert!(matches!(point, EntryPoint::Main(_)), "{point:?}");
    assert!(reported.is_empty());
}

#[test]
fn a_main_with_other_parameters_or_type_parameters_is_not_an_entry_point() {
    let db = TestDb::new();
    let cases: &[(&str, &[&str])] = &[
        ("Main(x: int, y: string): string => y;", &["x: int"]),
        ("async Main<T>(a: T): T => a;", &["<T>", "a: T"]),
        (
            "struct A<T> { public static Main(x: T) { } }",
            &["<T>", "x: T"],
        ),
        ("Main(x: int) {}", &["x: int"]),
        ("Main(ref args: string[]) {}", &["ref args: string[]"]),
        ("Main(move args: string[]) {}", &["move args: string[]"]),
        ("Main(params args: string[]) {}", &["params args: string[]"]),
        ("Main(args: string[] = []) {}", &["args: string[] = []"]),
        ("Main(args: int[]) {}", &["args: int[]"]),
        ("Main(args: char[]) {}", &["args: char[]"]),
        ("Main(args: string[][]) {}", &["args: string[][]"]),
        ("Main(args: string[]?) {}", &["args: string[]?"]),
        ("Main(args: string?) {}", &["args: string?"]),
        ("Main(f: () => string) {}", &["f: () => string"]),
        ("Main(args: string[], n: int) {}", &["n: int"]),
        (
            "Main(args: string[], rest: string[]) {}",
            &["rest: string[]"],
        ),
        ("Main<T>() {}", &["<T>"]),
        ("class A<T> { static Main() {} }", &["<T>"]),
        ("struct O<T> { struct I { static Main() {} } }", &["<T>"]),
        (
            "struct O<T> { struct I<U> { static Main<V>(x: int) {} } }",
            &["<V>", "<U>", "x: int"],
        ),
    ];
    for &(text, labels) in cases {
        let project = app(&db, &[("src/Program.mr", text)]);
        let point = entry_point(&db, project);
        assert!(matches!(point, EntryPoint::Invalid(_)), "{text}: {point:?}");
        let reported = diagnostics(&db, project);
        let mut errors = reported.iter().filter(|d| d.code.to_string() == "MR0119");
        let error = errors
            .next()
            .unwrap_or_else(|| panic!("{text}: {:?}", codes(reported)));
        assert!(errors.next().is_none(), "{text}: {:?}", codes(reported));
        let file = project.files(&db)[0].text(&db);
        assert_eq!(&file[error.primary.span.range], "Main", "{text}");
        assert_eq!(secondary_texts(file, error), labels, "{text}");
    }
}

fn secondary_texts<'a>(file: &'a str, error: &Diagnostic) -> Vec<&'a str> {
    error
        .secondary
        .iter()
        .map(|label| &file[label.span.range])
        .collect()
}

#[test]
fn each_signature_of_4_6_is_an_entry_point() {
    let db = TestDb::new();
    let check = |text: &str| {
        let project = app(&db, &[("src/Program.mr", text)]);
        let point = entry_point(&db, project);
        assert!(matches!(point, EntryPoint::Main(_)), "{text}: {point:?}");
        let reported = codes(diagnostics(&db, project));
        assert!(
            !reported
                .iter()
                .any(|code| matches!(code.as_str(), "MR0119" | "MR0120")),
            "{text}: {reported:?}"
        );
    };
    for modifier in ["", "async "] {
        for param in ["", "args: string[]"] {
            for body in [
                "{}",
                ": () {}",
                ": int { return 0; }",
                ": Result<(), string> { return Ok(()); }",
                ": Result<int, string> { return Ok(0); }",
            ] {
                let main = format!("{modifier}Main({param}){body}");
                check(&main);
                check(&format!("class A {{ static {main} }}"));
                check(&format!("struct A {{ static {main} }}"));
            }
        }
    }
    check("Main(argv: string[]) {}");
    check("Main(in args: string[]) {}");
    check("Main<>() {}");
}

#[test]
fn a_main_with_an_invalid_return_type_is_not_an_entry_point() {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", "Main(): string => \"hello\";")]);
    assert_eq!(codes(diagnostics(&db, project)), ["MR0120"]);
    assert!(matches!(entry_point(&db, project), EntryPoint::Invalid(_)));
}

#[test]
fn a_type_error_in_main_is_reported_once() {
    let db = TestDb::new();
    for text in [
        "Main(args: Strin[]) {}",
        "Main(args: (int, Missing)) {}",
        "Main(): Result<int, Missing> { return Ok(0); }",
        "Main(): Missing {}",
    ] {
        let project = app(&db, &[("src/Program.mr", text)]);
        assert_eq!(codes(diagnostics(&db, project)), ["MR0127"], "{text}");
        let point = entry_point(&db, project);
        assert!(matches!(point, EntryPoint::Invalid(_)), "{text}: {point:?}");
    }
}

#[test]
fn a_refused_parameter_after_a_type_error_is_still_labeled() {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", "Main(args: Strin[], n: int) {}")]);
    let reported = diagnostics(&db, project);
    assert_eq!(codes(reported), ["MR0127", "MR0119"]);
    let file = project.files(&db)[0].text(&db);
    assert_eq!(secondary_texts(file, &reported[1]), ["n: int"]);
    assert!(matches!(entry_point(&db, project), EntryPoint::Invalid(_)));
}

#[test]
fn a_library_main_is_an_ordinary_function() {
    let db = TestDb::new();
    let lib = db.project(
        "lib",
        ProjectKind::Lib,
        &[("src/Lib.mr", "Main(x: int) {}")],
        Vec::new(),
    );
    assert_eq!(entry_point(&db, lib), EntryPoint::None);
    assert!(diagnostics(&db, lib).is_empty());
}

#[test]
fn two_library_mains_with_the_same_parameters_are_declared_again() {
    let db = TestDb::new();
    let lib = db.project(
        "lib",
        ProjectKind::Lib,
        &[
            ("src/A.mr", "public Main(): int => 0;"),
            (
                "src/B.mr",
                "public Main(): int => 1;\npublic Main(args: string[]): int => 2;",
            ),
        ],
        Vec::new(),
    );
    assert_eq!(codes(diagnostics(&db, lib)), ["MR0146"]);
}

#[test]
fn two_static_mains_of_one_app_type_are_only_a_conflict() {
    let db = TestDb::new();
    let project = app(
        &db,
        &[(
            "src/App.mr",
            "class App {\n    static Main() {}\n    static Main() {}\n}\n",
        )],
    );
    assert_eq!(codes(diagnostics(&db, project)), ["MR0124"]);
}

#[test]
fn two_app_methods_named_main_one_static_are_declared_again() {
    let db = TestDb::new();
    let project = app(
        &db,
        &[(
            "src/App.mr",
            "class App {\n    static Main() {}\n    Main() {}\n}\n",
        )],
    );
    assert_eq!(codes(diagnostics(&db, project)), ["MR0146"]);
}
