//! Types after an error, and diagnostics left out after one.

use super::*;

#[test]
fn unknown_types_cause_no_diagnostic() {
    let text = "let a = Missing + 1;\nlet b = Console.ReadLine() + 1;\nlet c: Unknwn = 1;\n\
                let d: int = Console.ReadLine();\nlet e = [1, 2];\nlet f = e[0] + \"s\";\n\
                let g: int? = 1;\nlet h = (x: int) => x + \"s\";\nlet k = d + g;\n";
    // `h`'s lambda adds a string to an `int`, which is checked.
    assert_eq!(reported(text), ["MR0127", "MR0127", "MR0204"]);
}

#[test]
fn the_error_type_shows_apart_from_an_unsupported_one() {
    let text = "let y = cout;\nlet g: int? = 1;\nlet t = (1, cout);\n";
    assert_eq!(
        local_types(text),
        ["y: {error}", "g: _", "t: (int, {error})"]
    );
    assert_eq!(expr_types(text)[0], "cout: {error}");
}

/// The type of the first expression of the top-level statements of
/// `text` written as `written`, as [`expr_types`] shows it.
fn type_at(text: &str, written: &str) -> String {
    let prefix = format!("{written}: ");
    expr_types(text)
        .into_iter()
        .find_map(|shown| shown.strip_prefix(&prefix).map(str::to_owned))
        .unwrap_or_else(|| panic!("no expression `{written}` in {text}"))
}

#[test]
fn a_mistake_takes_the_type_expected_at_its_position() {
    // D-159: whatever the mistake, the expression has the type its
    // position expects, and the error type where none is expected.
    let decls = "public struct P {\n    public X: int;\n}\nlet s = \"a\";\nlet n = 1;\n";
    for (line, written, ty) in [
        ("let x: int = cout;", "cout", "int"),
        ("let x: int = Lenght(s);", "Lenght(s)", "int"),
        ("let x: int = int;", "int", "int"),
        ("let x: int = P;", "P", "int"),
        ("let x: int = P();", "P()", "int"),
        ("let x: int = UsersApi;", "UsersApi", "int"),
        ("let x: int = 0x;", "0x", "int"),
        ("let x: double = 1e400;", "1e400", "double"),
        ("let x: int = s - 1;", "s - 1", "int"),
        ("let x: int = -s;", "-s", "int"),
        ("let x: int = n();", "n()", "int"),
        ("let x: (int, string) = (cout, s);", "cout", "int"),
        ("let x: bool = n == 1 ? cout : true;", "cout", "bool"),
        ("let x: P = new int();", "new int()", "P"),
        ("let x: P = new();", "new()", "P"),
        ("let y = cout;", "cout", "{error}"),
        ("let y = Lenght(s);", "Lenght(s)", "{error}"),
        ("let y = s - 1;", "s - 1", "{error}"),
    ] {
        let text = format!("{decls}{line}\n");
        assert_eq!(type_at(&text, written), ty, "{line}");
    }
    // A missing expression, which the parser reports: here the one in
    // the parentheses, whose range starts at `(`.
    assert_eq!(type_at("let x: int = (;\n", "("), "int");
    // A `new` of a type it cannot create is reported once, and takes
    // its target type as well.
    let text = format!("{decls}let x: P = new int();\nlet y: string = x;\n");
    assert_eq!(reported(&text), ["MR0154", "MR0203"]);
}

#[test]
fn a_member_or_an_operator_built_on_a_mistake_has_no_type() {
    // §14.5: a member, an operator or a call of a member built on a
    // mistake has no type, whatever is expected of it. A call of a
    // function keeps its return type, and a tuple or a conditional
    // under a target type takes it; an argument that takes no type from
    // its parameter has the error type. Only the names are reported.
    let text = "Len(x: int): int => x;\nlet n = 1;\nlet a = cout.Length;\n\
                let b = n + cout;\nlet e: int = n + cout;\nlet y = cout;\n\
                let c = y.Foo();\nlet d = Len(cout);\n\
                let t: (int, bool) = (cout, true);\n\
                let k: bool = n == 1 ? cout : true;\n";
    let shown = expr_types(text);
    let types_of = |written: &str| -> Vec<&str> {
        let prefix = format!("{written}: ");
        shown
            .iter()
            .filter_map(|shown| shown.strip_prefix(&prefix))
            .collect()
    };
    assert_eq!(types_of("cout.Length"), ["?"]);
    assert_eq!(types_of("n + cout"), ["?", "?"]);
    assert_eq!(types_of("y.Foo()"), ["?"]);
    assert_eq!(types_of("Len(cout)"), ["int"]);
    assert_eq!(types_of("(cout, true)"), ["(int, bool)"]);
    assert_eq!(types_of("n == 1 ? cout : true"), ["bool"]);
    assert_eq!(
        types_of("cout"),
        [
            "{error}", "{error}", "{error}", "{error}", "{error}", "int", "bool"
        ]
    );
    assert_eq!(reported(text), ["MR0127"; 7]);
}

#[test]
fn a_call_that_is_an_error_keeps_the_type_its_candidates_lead_to() {
    // D-158: the overloads the correct arguments still allow, or all of
    // them when none is left, give the type they all return.
    let decls = "O(x: int, flag: bool): int => 1;\nO(x: string, flag: bool): string => \"\";\n\
                 Two(x: int): int => 1;\nTwo(x: string): int => 2;\n\
                 Scale(x: int, factor: long): int => 1;\nScale(x: long, factor: int): int => 2;\n\
                 Mixed(x: int, y: long): int => 1;\nMixed(x: long, y: int): string => \"\";\n\
                 Tie(x: int, f: long): int => 1;\nTie(x: long, f: int): int => 2;\n\
                 Tie(x: long, f: long): string => \"\";\n\
                 Greet(name: string, greeting: string = \"Hello\"): string => greeting;\n";
    for (line, ty, expected) in [
        // The first argument rules out the second overload.
        ("let a = O(1, 2);", "int", vec!["MR0205", "MR0203"]),
        ("let a = O(\"s\", 2);", "string", vec!["MR0205", "MR0203"]),
        // No overload takes one argument as the other does.
        ("let a = O(true, 2);", "{error}", vec!["MR0205"]),
        // Nothing is left: a wrong count, an unknown name, a name given
        // by position too, named arguments out of order.
        ("let a = Two();", "int", vec!["MR0205", "MR0203"]),
        ("let a = Two(1, z: 2);", "int", vec!["MR0205", "MR0203"]),
        ("let a = Two(1, x: 2);", "int", vec!["MR0207", "MR0203"]),
        ("let a = Two(x: 1, 2);", "int", vec!["MR0207", "MR0203"]),
        ("let a = O();", "{error}", vec!["MR0205"]),
        // The tied overloads of an ambiguous call.
        ("let a = Scale(2, 3);", "int", vec!["MR0206", "MR0203"]),
        ("let a = Mixed(2, 3);", "{error}", vec!["MR0206"]),
        // An applicable overload that both tied ones beat is not tied.
        ("let a = Tie(2, 3);", "int", vec!["MR0206", "MR0203"]),
        // One declaration gives its return type.
        (
            "let a = Greet(greeting: \"Hi\", \"Ada\");",
            "string",
            vec!["MR0207", "MR0203"],
        ),
    ] {
        let text = format!("{decls}{line}\nlet later: bool = a;\n");
        assert_eq!(local_types(&text)[0], format!("a: {ty}"), "{line}");
        assert_eq!(reported(&text), expected, "{line}");
    }
    // An `async` overload gives a future, which its declared return
    // type does not say (D-137), so named arguments out of order leave
    // the call no type.
    let text = "F(a: int, b: int): int => a;\nasync F(a: string, b: int): int => b;\n\
                let x = F(a: 1, 2);\nlet y: string = x;\n";
    assert_eq!(local_types(text)[0], "x: {error}");
    assert_eq!(reported(text), ["MR0207"]);
    // A recovered call's type is the generated `Main`'s return type, so
    // a later `return` of another type is the second mistake.
    let text = format!("{decls}return O(1, 2);\nreturn \"s\";\n");
    assert_eq!(reported(&text), ["MR0205", "MR0203"]);
    // An argument list the parser recovered from, which the parser
    // reports, leaves the overloads unchecked: the call has the type
    // they share, or else the error type, which takes the type expected
    // of the call.
    for (line, written, ty) in [
        ("let a = Two(, 1);", "Two(, 1)", "int"),
        ("let a = O(, true);", "O(, true)", "{error}"),
        ("let a: int = O(, true);", "O(, true)", "int"),
    ] {
        let text = format!("{decls}{line}\n");
        assert_eq!(type_at(&text, written), ty, "{line}");
        assert_eq!(reported(&text), Vec::<String>::new(), "{line}");
    }
}

#[test]
fn a_recovered_call_calls_nothing_and_shows_its_type() {
    // The HIR dump shows the recovered type of a local, and the call
    // records no callee, so nothing after inference reads one.
    let text = "Two(x: int): int => 1;\nTwo(x: string): int => 2;\n\
                One(x: int): int => x;\nlet a = Two();\nlet b = One(x: 1, 2);\n";
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let dumped = hir_dump(&db, project, file);
    assert!(dumped.contains("let a#0: int = Two{"), "{dumped}");
    assert!(dumped.contains("let b#1: int = One{"), "{dumped}");
    let body = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let calls: Vec<_> = body
        .exprs
        .iter()
        .filter(|(_, expr)| matches!(expr, Expr::Call { .. }))
        .map(|(call, _)| call)
        .collect();
    assert_eq!(calls.len(), 2);
    for call in calls {
        assert_eq!(inference.callee(call), None);
    }
}

#[test]
fn a_recovered_type_adds_no_diagnostic() {
    // Each mistake is reported once, and only once.
    let decls = "public struct P {\n    public X: int;\n}\nlet s = \"a\";\nlet n = 1;\n";
    for (line, expected) in [
        ("let x: int = cout;", vec!["MR0127"]),
        ("let x: int = Lenght(s);", vec!["MR0127"]),
        ("let x: int = P;", vec!["MR0127"]),
        ("let x: int = P();", vec!["MR0127"]),
        ("let x: int = int;", vec!["MR0127"]),
        ("let x: int = s - 1;", vec!["MR0204"]),
        ("let x: int = n();", vec!["MR0208"]),
        ("var a = 1;\n(a, cout) += (1, 2);", vec!["MR0127"]),
    ] {
        let text = format!("{decls}{line}\n");
        assert_eq!(reported(&text), expected, "{line}");
    }
}

#[test]
fn a_parameter_without_a_name_leaves_the_others_unknown() {
    let text = "F(a: int = !1, : string, c: bool): bool => c;\nlet n = 1;\n";
    assert_eq!(reported(text), ["MR0204"]);
}
