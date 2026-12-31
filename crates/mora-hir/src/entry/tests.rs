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
