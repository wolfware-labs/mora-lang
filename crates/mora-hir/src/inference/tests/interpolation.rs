//! The `Formatter` calls of an interpolated string.

use super::*;

#[test]
fn an_interpolation_names_the_formatter_calls() {
    let text = "struct P {\n    X: int;\n}\nlet n = 1;\nlet d = 0.5;\nlet c = 'x';\n\
                let p = new P { X = 1 };\nlet s = $\"a{n}b{d}{c}{\"t\"}{p}\";\n";
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    assert_eq!(codes(diagnostics(&db, project)), Vec::<String>::new());
    let file = file_named(&db, project, "src/Program.mr");
    let hir = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let (expr, _) = hir
        .exprs
        .iter()
        .find(|(_, expr)| matches!(expr, Expr::Interpolated(_)))
        .unwrap();
    let interpolation = inference.interpolation(expr).unwrap();
    // A function of Std, by its file, its name and its parameter types.
    let shown = |item: ItemId| {
        let function = signature(&db, item).as_function().unwrap();
        let params: Vec<String> = function
            .params
            .iter()
            .map(|param| super::ty_name(&db, &param.ty))
            .collect();
        format!(
            "{}: {}({})",
            item.file.path(&db),
            crate::resolve::item_data(&db, item).name,
            params.join(", ")
        )
    };
    assert_eq!(
        shown(interpolation.begin),
        "src/Formatter.mr: Begin(int, int)"
    );
    assert_eq!(shown(interpolation.text), "src/Formatter.mr: Write(string)");
    // No overload takes a struct, which waits for interfaces.
    let holes: Vec<Option<String>> = interpolation
        .holes
        .iter()
        .map(|hole| hole.map(shown))
        .collect();
    assert_eq!(
        holes,
        [
            Some("src/Formatter.mr: Write(int)".to_owned()),
            Some("src/Formatter.mr: Write(double)".to_owned()),
            Some("src/Formatter.mr: Write(char)".to_owned()),
            Some("src/Formatter.mr: Write(string)".to_owned()),
            None,
        ]
    );
    assert_eq!(shown(interpolation.finish), "src/Formatter.mr: Finish()");
}

#[test]
fn the_write_overload_of_a_type_is_chosen_once_per_project() {
    let db = TestDb::isolated();
    let text = "public A(n: int): string => $\"a{n}\";\n\
                public B(n: int, m: int): string => $\"{n}b{m}\";\n";
    let project = app(&db, &[("src/Program.mr", text)]);
    assert_eq!(codes(diagnostics(&db, project)), Vec::<String>::new());
    // Five holes and literal parts, of two types: `int` and `string`.
    let chosen = db
        .take_executed()
        .iter()
        .filter(|key| key.starts_with("formatter_write("))
        .count();
    assert_eq!(chosen, 2);
}

#[test]
fn an_interpolation_without_a_formatter_names_no_calls() {
    // A project with no dependency `Std`, which only a test builds.
    let db = TestDb::new();
    let text = "let s = $\"a{1}\";\n";
    let project = db.project(
        "users-api",
        mora_span::ProjectKind::App,
        &[("src/Program.mr", text)],
        Vec::new(),
    );
    let file = file_named(&db, project, "src/Program.mr");
    let hir = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    assert!(
        hir.exprs
            .iter()
            .all(|(expr, _)| inference.interpolation(expr).is_none())
    );
}

#[test]
fn a_hole_of_a_type_not_known_yet_has_no_write_overload() {
    // With a single `Write`, nothing but the type rules out a hole of a
    // class, which waits for classes.
    let db = TestDb::new();
    let std = "public struct Formatter {\n    \
               internal static Begin(a: int, b: int): Formatter => new Formatter {};\n    \
               public mut Write(value: string) {}\n    public Finish(): string => \"\";\n}\n";
    let dependency = mora_span::Dependency {
        name: STD.into(),
        project: db.std_project(&[("src/Lib.mr", std)]),
    };
    let text = "class C {}\nlet c: C = new();\nlet s = $\"{c}\";\n";
    let project = db.project(
        "users-api",
        mora_span::ProjectKind::App,
        &[("src/Program.mr", text)],
        vec![dependency],
    );
    let file = file_named(&db, project, "src/Program.mr");
    let hir = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let (expr, _) = hir
        .exprs
        .iter()
        .find(|(_, expr)| matches!(expr, Expr::Interpolated(_)))
        .unwrap();
    let interpolation = inference.interpolation(expr).unwrap();
    assert_eq!(interpolation.holes, [None]);
}
