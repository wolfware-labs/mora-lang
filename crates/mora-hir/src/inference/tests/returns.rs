//! The return type of the generated `Main` and the returns of bodies.

use super::*;

/// The return type of the generated `Main` of the top-level statements
/// of `text`, as inference names it.
fn entry_return(text: &str) -> Option<String> {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    inference.entry_return().map(|ty| super::ty_name(&db, ty))
}

#[test]
fn the_return_of_top_level_statements_types_the_generated_main() {
    assert_eq!(entry_return("return 3;\n"), Some("int".to_owned()));
    assert_eq!(entry_return("let x = 1;\n"), None);
    assert_eq!(
        entry_return("let x: long = 1;\nif (x > 0) { return 1; }\nreturn 2;\n"),
        Some("int".to_owned())
    );
}

/// The return type of the generated `Main` of the top-level statements
/// of `text`, as inference records it.
fn entry_return_ty(text: &str) -> Option<Ty> {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    infer(&db, project, file, BodyOwner::TopLevel)
        .entry_return()
        .cloned()
}

#[test]
fn a_question_mark_makes_the_generated_main_return_a_result() {
    let f = "F(): Result<long, string> => Ok(1);\nlet x = F()?;\n";
    let string = Ty::String;
    assert_eq!(
        entry_return_ty(f),
        Some(result_of(Ty::UNIT, string.clone()))
    );
    assert_eq!(
        entry_return_ty(&format!("{f}return 3;\n")),
        Some(result_of(Ty::Primitive(Primitive::Int), string.clone()))
    );
    assert_eq!(
        entry_return_ty(&format!("{f}return;\n")),
        Some(result_of(Ty::UNIT, string.clone()))
    );
    // A value whose type the checker does not know (`MR0120`).
    assert_eq!(
        entry_return_ty(&format!("{f}return (y: int) => y;\n")),
        Some(result_of(Ty::Error, string.clone()))
    );
    // A value that is a `Result` already is the return type.
    let g = "G(): Result<int, bool> => Ok(2);\nreturn G();\n";
    assert_eq!(
        entry_return_ty(&format!("{f}{g}")),
        Some(result_of(
            Ty::Primitive(Primitive::Int),
            Ty::Primitive(Primitive::Bool)
        ))
    );
    // The first `?` gives the error type, whatever the later ones give.
    let h = "H(): Result<long, bool> => Ok(2);\nlet y = H()?;\n";
    assert_eq!(
        entry_return_ty(&format!("{f}{h}")),
        Some(result_of(Ty::UNIT, string.clone()))
    );
    // An operand the checker does not see as a `Result` gives no error
    // type.
    assert_eq!(
        entry_return_ty("let x = 1?;\n"),
        Some(result_of(Ty::UNIT, Ty::Error))
    );
}

#[test]
fn a_question_mark_in_a_local_function_does_not_type_the_generated_main() {
    let f = "F(): Result<int, string> => Ok(1);\n";
    assert_eq!(
        entry_return_ty(&format!(
            "{f}G(): Result<int, string> {{ let x = F()?; return Ok(x); }}\n"
        )),
        None
    );
}

#[test]
fn a_return_in_a_local_function_does_not_type_the_generated_main() {
    assert_eq!(entry_return("F(): int { return 3; }\nlet x = F();\n"), None);
}

#[test]
fn a_return_in_a_lambda_does_not_type_the_generated_main() {
    assert_eq!(
        entry_return("let f = (a: int) => { return a + 1; };\n"),
        None
    );
    // Nor does a `return;` there, which would give it `()`.
    assert_eq!(
        entry_return("let f = (a: int) => { return; };\nreturn 3;\n"),
        Some("int".to_owned())
    );
}

#[test]
fn a_return_without_a_value_types_the_generated_main_as_unit() {
    assert_eq!(entry_return("return;\n"), Some("()".to_owned()));
    assert_eq!(
        reported("let x = 1;\nif (x == 1) { return; }\nreturn;\n"),
        Vec::<String>::new()
    );
}

#[test]
fn a_return_with_and_one_without_a_value_mismatch_in_either_order() {
    let unit_first = diagnostics_of("let x = 1;\nif (x == 1) { return; }\nreturn 3;\n");
    assert_eq!(codes(&unit_first), ["MR0203"]);
    assert_eq!(
        messages(&unit_first),
        ["mismatched types: expected `()`, found `int`"]
    );
    let int_first = diagnostics_of("let x = 1;\nif (x == 1) { return 3; }\nreturn;\n");
    assert_eq!(codes(&int_first), ["MR0203"]);
    assert_eq!(
        messages(&int_first),
        ["mismatched types: expected `int`, found `()`"]
    );
    assert_eq!(
        int_first[0].primary.span.range,
        mora_span::TextRange::new(37.into(), 44.into())
    );
    // A local function's `return;` is checked against its own type.
    assert_eq!(
        reported("F() { return; }\nF();\nreturn 3;\n"),
        Vec::<String>::new()
    );
}

#[test]
fn a_second_return_checks_against_the_first() {
    let db = TestDb::new();
    let project = app(
        &db,
        &[("src/Program.mr", "if (true) { return 1; }\nreturn \"a\";\n")],
    );
    let file = file_named(&db, project, "src/Program.mr");
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    assert_eq!(inference.errors.len(), 1);
}

#[test]
fn return_values_and_parameters_follow_the_signature() {
    let text = "Half(x: int): long => x / 2;\nName(x: int): string {\n    return x;\n}\n\
                Wide(x: long = 1): int => 0;\nNarrow(x: byte = 300) {}\n\
                Unit() {\n    return 1;\n}\nlet n = 1;\n";
    assert_eq!(reported(text), ["MR0203", "MR0010", "MR0203"]);
}

#[test]
fn an_expression_body_of_a_unit_function_is_not_a_return_value() {
    let text = "Unit() => 1;\nAlso(): () => 1;\nBlock(): int {\n    return 1;\n}\nlet n = 1;\n";
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn a_local_function_checks_what_it_returns_async_or_not() {
    assert_eq!(reported("F() {\n    G(): int => \"s\";\n}\n"), ["MR0203"]);
    // `return v` in an `async` function gives its declared type (§12).
    assert_eq!(
        reported("F() {\n    async H(): int => \"s\";\n}\n"),
        ["MR0203"]
    );
    assert_eq!(
        reported("async F(): int {\n    return \"s\";\n}\n"),
        ["MR0203"]
    );
}

#[test]
fn a_result_whose_arguments_the_checker_does_not_see_is_an_entry_return() {
    let result = |parts| {
        crate::test_support::unsupported_of(
            Construct::External(crate::test_support::library_row_id("Std.Result")),
            parts,
        )
    };
    assert!(is_entry_return(&result(Vec::new())));
    assert!(is_entry_return(&result(vec![Ty::UNIT, Ty::String])));
    assert!(!is_entry_return(&result(vec![Ty::String, Ty::String])));
    assert!(!is_entry_return(&result(vec![Ty::UNIT])));
}
