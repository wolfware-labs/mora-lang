//! Places, assignments and assignments used as values.

use super::*;

#[test]
fn a_constant_or_a_function_is_not_a_place() {
    let text = "Bump(ref x: int) {}\nconst Max: int = 1;\nTwice(): int => 2;\n\
                Bump(Max);\nBump(Twice);\nstruct P {\n    X: int;\n    M() {\n        Bump(X);\n    }\n}\n";
    let fixes: Vec<_> = diagnostics_of(text).iter().map(|d| d.fixes.len()).collect();
    assert_eq!(fixes, [0, 0, 1]);
}

#[test]
fn a_type_or_a_namespace_is_no_value() {
    let head = "public struct P {\n    public X: int;\n    public static S(): int => 1;\n    \
                public struct N {\n        public Y: int;\n        \
                public static NS(): int => 1;\n        public const NK: int = 1;\n    }\n    \
                Probe(): int {\n        BARE\n        return 0;\n    }\n}\n\
                public enum Color { Red }\n";
    for (bare, line, expected) in [
        ("let a = N;", "", vec!["MR0127"]),
        ("", "let a = p.N;", vec!["MR0127"]),
        ("", "let a = P.N;", vec!["MR0127"]),
        // A member of a value is no way to write a type, even as a
        // receiver; through the type it is.
        ("", "let a = p.N.NS();", vec!["MR0127"]),
        ("", "let a = p.N.NK;", vec!["MR0127"]),
        ("", "let a = p.N.NS;", vec!["MR0127"]),
        ("", "let a = nameof(p.N);", vec!["MR0127"]),
        ("", "let a = P.N.NS();", vec![]),
        // A type keyword is a type too.
        ("", "let a = int;", vec!["MR0127"]),
        ("", "let a = int.Parse(\"1\");", vec![]),
        ("", "p.N();", vec!["MR0127"]),
        ("", "P.N();", vec!["MR0127"]),
        ("", "let a = P;", vec!["MR0127"]),
        ("", "P();", vec!["MR0127"]),
        ("", "let a = Color;", vec!["MR0127"]),
        ("", "let a = UsersApi;", vec!["MR0127"]),
        // The receiver of a member, `nameof` and a pattern name types.
        ("", "let a = P.S();", vec![]),
        ("", "let a = nameof(P);", vec![]),
        ("", "let a = p is P;", vec![]),
        ("", "let a = new P.N { Y = 1 };", vec![]),
        ("", "let a = Color.Red;", vec![]),
        ("", "let a = p.X;", vec![]),
        // A path that names a type and then something the type does
        // not have is one error, that name not being found.
        ("", "let a = P.X;", vec!["MR0127"]),
    ] {
        let text = format!("{}F(p: P) {{\n    {line}\n}}\n", head.replace("BARE", bare));
        assert_eq!(reported(&text), expected, "{bare}{line}");
    }
    let found = only_diagnostic(&format!("{}let a = P;\n", head.replace("BARE", "")));
    assert_eq!(found.message, "`P` is not a value");
    let notes = format!("{found:?}");
    assert!(notes.contains("`new P { ... }` creates one"), "{notes}");
    let found = only_diagnostic(&format!("{}let a = Color;\n", head.replace("BARE", "")));
    assert!(format!("{found:?}").contains("a type or a namespace names no value"));
    let found = only_diagnostic(&format!(
        "{}F(p: P) {{\n    let a = p.N;\n}}\n",
        head.replace("BARE", "")
    ));
    assert!(format!("{found:?}").contains("`new UsersApi.P.N { ... }`"));
}

#[test]
fn the_places_of_an_assignment_come_depth_first_in_the_order_of_the_text() {
    let db = TestDb::new();
    let text = "var a = 1;\nvar b = 2;\nvar p = new P { X = 1 };\n\
                ((a, _), p.X, (b)) = ((1, 2), 3, 4);\na = 5;\n\
                struct P { public mut X: int; }\n";
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let map = body_source_map(&db, file, BodyOwner::TopLevel);
    let source = |expr| &text[map.expr(expr)];
    let places = |written: &str| {
        let lhs = body
            .exprs
            .iter()
            .find_map(|(expr, node)| match node {
                Expr::Assign { lhs, op: None, .. } if source(expr) == written => Some(*lhs),
                _ => None,
            })
            .expect("a plain assignment");
        let mut found = Vec::new();
        body.for_each_place(lhs, |place| found.push(source(place)));
        found
    };
    assert_eq!(
        places("((a, _), p.X, (b)) = ((1, 2), 3, 4)"),
        ["a", "_", "p.X", "b"]
    );
    assert_eq!(places("a = 5"), ["a"]);
}

#[test]
fn a_local_swap_takes_both_locals_by_ref() {
    let text = "F(): int {\n    var a = 1;\n    var b = 2;\n    \
                Swap() { (a, b) = (b, a); }\n    Swap();\n    return a;\n}\n";
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    assert!(diagnostics(&db, project).is_empty());
    let file = file_named(&db, project, "src/Program.mr");
    let tree = item_tree(&db, file);
    let (f, _) = tree.items().find(|(_, item)| item.name == "F").expect("F");
    let owner = BodyOwner::Item(f);
    let body = body(&db, file, owner);
    let [swap] = local_functions(&db, project, file, owner).as_slice() else {
        panic!("expected one local function");
    };
    assert_eq!(body.locals[swap.local].name, "Swap");
    let [(Captured::Local(a), first), (Captured::Local(b), second)] = swap.captures.as_slice()
    else {
        panic!("expected two captured locals");
    };
    assert_eq!(body.locals[*a].name, "a");
    assert_eq!(body.locals[*b].name, "b");
    assert_eq!((*first, *second), (ParamMode::Ref, ParamMode::Ref));
}

#[test]
fn a_tuple_is_a_place_only_for_plain_assignment() {
    for (line, expected) in [
        ("(a, b)++;", &["MR0186", "MR0204"][..]),
        ("--(a, b);", &["MR0204", "MR0186"]),
        ("((a, b))--;", &["MR0204", "MR0186"]),
        ("(a, b) = (b, a);", &[]),
    ] {
        let text = format!("F() {{\n    var a = 1;\n    var b = 2;\n    {line}\n}}\n");
        assert_eq!(codes(&diagnostics_of(&text)), expected, "{line}");
    }
}

#[test]
fn only_a_place_takes_an_assignment() {
    let head = "public struct P {\n    public X: int;\n    public mut M: int;\n    \
                public G: int => X;\n    public Inst(): int => X;\n    \
                public static S(): int => 1;\n    public static mut SF: int = 1;\n    \
                public static SG: int => 1;\n    public const K: int = 2;\n    \
                public static SQ: Q => new Q { Y = 1 };\n    \
                public GQ: Q => new Q { Y = 1 };\n    \
                public static mut SR: Q = new Q { Y = 1 };\n    \
                Probe() {\n        BARE\n    }\n}\n\
                public struct Q {\n    public mut Y: int;\n    public static QS(): int => 1;\n}\n\
                public struct R {\n    public mut Q: Q;\n}\n\
                public enum Color { Red }\nOne(): int => 1;\nOne2(): Q => new Q { Y = 1 };\n";
    for (bare, line, expected) in [
        ("Inst = 1;", "", vec!["MR0186"]),
        ("G = 1;", "", vec!["MR0186"]),
        ("K = 1;", "", vec!["MR0186"]),
        ("SF = 1;", "", vec![]),
        ("M = 1;", "", vec![]),
        // The path names the getter and then a field of what it gives.
        ("GQ.Y = 1;", "", vec!["MR0186"]),
        ("L() {}\n        L = L;", "", vec!["MR0186"]),
        ("", "q.Inst = 1;", vec!["MR0186"]),
        ("", "q.Inst += 1;", vec!["MR0186"]),
        ("", "q.Inst++;", vec!["MR0186"]),
        ("", "q.G = 1;", vec!["MR0186"]),
        ("", "q.G--;", vec!["MR0186"]),
        ("", "P.S = 1;", vec!["MR0186"]),
        ("", "P.SG = 1;", vec!["MR0186"]),
        ("", "P.K = 1;", vec!["MR0186"]),
        ("", "Color.Red = 1;", vec!["MR0186"]),
        ("", "One() = 1;", vec!["MR0186"]),
        ("", "(1 + 2) = 1;", vec!["MR0186"]),
        ("", "var a = 1;\n    (a, One()) = (1, 2);", vec!["MR0186"]),
        // Places; a static member through a value waits for statics.
        ("", "q.M = 1;", vec![]),
        ("", "q.M += 1;", vec![]),
        ("", "q.M++;", vec![]),
        ("", "P.SF = 1;", vec![]),
        ("", "xs[0] = 1;", vec![]),
        (
            "",
            "var a = 1;\n    var b = 2;\n    (a, b) = (b, a);",
            vec![],
        ),
        ("", "var a = 1;\n    (a, _) = (1, 2);", vec![]),
        ("", "q.SF = 1;", vec![]),
        ("", "q.K = 1;", vec![]),
        ("", "q.Nope = 1;", vec!["MR0127"]),
        // A field of a struct is a place only when the value that
        // holds it is one: not what a getter or a call gives.
        ("", "P.SQ.Y = 1;", vec!["MR0186"]),
        ("", "One2().Y = 1;", vec!["MR0186"]),
        ("", "One2().Y++;", vec!["MR0186"]),
        ("", "One2().Y += 1;", vec!["MR0186"]),
        ("", "new Q { Y = 1 }.Y++;", vec!["MR0186"]),
        // Only a declared instance field is part of the value: any
        // other name keeps the rule of its own milestone, and a name
        // nothing declares is not found.
        ("", "One2().QS = 1;", vec![]),
        ("", "One2().Nope = 1;", vec!["MR0127"]),
        ("", "One2().Nope++;", vec!["MR0127"]),
        ("", "One2().Item1 = 1;", vec!["MR0127"]),
        ("", "P.SQ.Item1 = 1;", vec!["MR0127"]),
        (
            "",
            "var b = true;\n    (b ? q : q).Item1 = 1;",
            vec!["MR0127"],
        ),
        ("", "var b = true;\n    (b ? q : q).M = 1;", vec!["MR0186"]),
        ("", "var r = new Q { Y = 1 };\n    r.Y = 2;", vec![]),
        ("", "P.SR.Y = 1;", vec![]),
        (
            "",
            "xs[0] = 1;\n    var s = new R { Q = new Q { Y = 1 } };\n    s.Q.Y = 2;",
            vec![],
        ),
    ] {
        let text = format!(
            "{}F(p: P, xs: int[]) {{\n    var q = p;\n    {line}\n}}\n",
            head.replace("BARE", bare)
        );
        assert_eq!(reported(&text), expected, "{bare}{line}");
    }
    let found = only_diagnostic(&format!(
        "{}F(p: P) {{\n    var q = p;\n    q.G = 1;\n}}\n",
        head.replace("BARE", "")
    ));
    assert_eq!(found.message, "cannot assign to `q.G`");
    assert!(format!("{found:?}").contains("a getter, which has no setter"));
    let found = only_diagnostic(&format!(
        "{}F() {{\n    One() = 1;\n}}\n",
        head.replace("BARE", "")
    ));
    assert!(format!("{found:?}").contains("the result of a call"));
}

#[test]
fn a_constant_in_a_namespace_is_no_place() {
    let head = "public const C1: int = 1;\npublic static mut G1: int = 1;\n";
    for (line, expected) in [
        ("C1 = 2;", vec!["MR0186"]),
        ("C1++;", vec!["MR0186"]),
        ("C1 += 1;", vec!["MR0186"]),
        ("UsersApi.C1 = 2;", vec!["MR0186"]),
        ("G1 = 2;", vec![]),
        ("G1++;", vec![]),
        ("UsersApi.G1 = 2;", vec![]),
    ] {
        let text = format!("{head}F() {{\n    {line}\n}}\n");
        assert_eq!(reported(&text), expected, "{line}");
    }
}

#[test]
fn an_assignment_used_as_a_value_is_mr0185() {
    let head =
        "Show(n: int) {}\nTake(f: () => ()) {}\nTakeInt(f: () => int) {}\nvar x = 0;\nvar y = 0;\n";
    for use_ in [
        "x = y = 5;",
        "Show(x = 3);",
        "let z = (x += 1);",
        "if ((x = 2) > 1) {}",
        "while ((x -= 1) > 0) {}",
        "Show((x = 2) + 1);",
        "let z = x == (y = 1);",
        "return (x = 1);",
        "let f = () => (x = 1);",
        "let t = $\"{x = 1}\";",
        "TakeInt(() => x = 1);",
    ] {
        let text = format!("{head}{use_}\n");
        assert_eq!(reported(&text), ["MR0185"], "{use_}");
    }
    // Each assignment whose value is used is reported.
    assert_eq!(
        reported(&format!("{head}Show(x = y = 1);\n")),
        ["MR0185", "MR0185"]
    );
}

#[test]
fn a_lambda_that_returns_unit_may_assign() {
    let head = "Take(f: () => ()) {}\nTakeInt(f: () => int) {}\nvar x = 0;\n";
    for ok in [
        "Take(() => x = 1);",
        "Take(() => x += 1);",
        "let f: () => () = () => x = 1;",
        "Take(() => x == 1 ? x = 2 : x = 3);",
        "Take(f: () => x = 1);",
        "x == 1 ? x = 2 : x = 3;",
        "x ??= 1;",
    ] {
        assert_eq!(
            reported(&format!("{head}{ok}\n")),
            Vec::<String>::new(),
            "{ok}"
        );
    }
    for bad in ["TakeInt(() => x = 1);", "let f = () => x = 1;"] {
        assert!(
            reported(&format!("{head}{bad}\n")).contains(&"MR0185".to_owned()),
            "{bad}"
        );
    }
}

#[test]
fn a_conditional_of_conditionals_of_assignments_is_a_statement() {
    let head = "Take(f: () => ()) {}\nlet c = true;\nlet d = false;\nvar x = 0;\n";
    for ok in [
        "c ? (d ? x = 1 : x = 2) : (d ? x = 3 : x = 4);",
        "c ? d ? x = 1 : x = 2 : d ? x = 3 : x = 4;",
        "c ? (d ? (c ? x = 1 : x = 2) : x = 3) : x = 4;",
        "c ? (d ? x = 1 : x = 2) : x = 3;",
        "Take(() => c ? (d ? x = 1 : x = 2) : (d ? x = 3 : x = 4));",
        "c ? (match (d) { true => x = 1, false => x = 2 }) : \
         (match (d) { true => x = 3, false => x = 4 });",
        "c ? match (d) { true => x = 1, false => x = 2 } : \
         match (d) { true => x = 3, false => x = 4 };",
        "c ? (match (d) { true => x = 1, false => x = 2 }) : x = 3;",
        "c ? (match (d) { true => x = 1, false => x++ }) : x++;",
        "c ? (match (d) { true => d ? x = 1 : x = 2, false => x = 3 }) : \
         (d ? (match (c) { true => x = 4, false => x = 5 }) : x = 6);",
    ] {
        assert_eq!(
            reported(&format!("{head}{ok}\n")),
            Vec::<String>::new(),
            "{ok}"
        );
    }
    // Used as a value, each assignment is still reported.
    assert_eq!(
        reported(&format!("{head}let z = c ? (d ? x = 1 : x = 2) : 3;\n")),
        ["MR0185", "MR0185"]
    );
}

#[test]
fn only_a_function_type_makes_a_lambda_body_a_statement() {
    let text = "struct Box<T> {}\nTakeBox(b: Box<()>) {}\nvar x = 0;\nTakeBox(() => x = 1);\n";
    assert_eq!(reported(text), ["MR0185"]);
}

#[test]
fn a_conditional_statement_without_an_assignment_keeps_its_type() {
    let types = expr_types("let c = true;\nc ? 1 : 2;\n");
    assert!(types.contains(&"c ? 1 : 2: int".to_owned()), "{types:?}");
}

#[test]
fn only_a_lambda_argument_takes_its_parameter_type_as_a_target() {
    // A conditional is checked against a target, and its literal does
    // not fit a `byte`; without a target the `int` is the mismatch.
    let text = "F(b: byte) {}\nvar c = true;\nF(c ? 1 : 300);\n";
    let found = reported(text);
    assert_eq!(found, ["MR0203"], "{found:?}");
}

#[test]
fn an_expression_body_of_a_unit_function_may_assign() {
    let text = "F(ref x: int) => x = 1;\n\
                G(n: int, ref x: int, ref y: int) => match (n) {\n    1 => x = 2,\n    _ => y = 3,\n};\n\
                H(c: bool, ref x: int, ref y: int) => c ? x = 1 : y = 2;\n\
                struct S {\n    public V: int;\n    public M() => V = 1;\n    \
                public S(v: int) => V = v;\n}\n";
    assert_eq!(reported(text), Vec::<String>::new());
    // A getter's value is used.
    let getter = "class C {\n    private _a: int = 0;\n    public A: int => _a = 1;\n}\n";
    assert_eq!(reported(getter), ["MR0185"]);
    // So is the arm of a `match` that is a value.
    assert_eq!(
        reported("var x = 0;\nlet r = match (x) {\n    1 => x = 2,\n    _ => x = 3,\n};\n"),
        ["MR0185", "MR0185"]
    );
}

#[test]
fn a_coalescing_assignment_used_as_a_value_is_mr0185() {
    let text = "Show(n: int) {}\nF(a: int?) {\n    Show(a ??= 1);\n}\n";
    let found = diagnostics_of(text);
    let at = usize::from(found[0].primary.span.range.start());
    assert_eq!(&text[at..at + 7], "a ??= 1", "{found:#?}");
}

#[test]
fn an_assignment_as_a_statement_is_not_a_value() {
    let text = "var x = 0;\nvar y = 0;\nx = 1;\nx += 2;\nx = y;\n\
                for (var i = 0; i < 3; i += 1) {\n    y = i;\n}\n\
                for (x = 0; x < 3; x = x + 1) {}\n\
                {\n    x -= 1;\n}\nif (x > 0) x = 1; else y = 2;\n\
                while (x > 5) x = 0;\nlet w = x++;\nlet v = --y;\nx++;\n\
                match (x) {\n    1 => y = 2,\n    _ => y = 3,\n}\n";
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn an_assignment_message_says_what_goes_wrong() {
    let d = only_diagnostic("var x = 0;\nvar y = 0;\nx = y = 5;\n");
    assert_eq!(d.message, "an assignment gives no value to use here");
    assert_eq!(
        d.primary.message.as_deref(),
        Some("this assignment must stand as a statement of its own")
    );
    assert_eq!(
        d.note.as_deref(),
        Some("assign first, then read the variable: an assignment is only a statement")
    );
    // The label is on the inner assignment.
    let text = "var x = 0;\nvar y = 0;\nx = y = 5;\n";
    let at = usize::from(d.primary.span.range.start());
    assert_eq!(&text[at..at + 5], "y = 5");
}

#[test]
fn an_assignment_in_an_assignment_splits_into_two_statements() {
    let head = "var x = 0;\nvar y = 0;\n";
    for (text, expected) in [
        ("x = y = 5;", "y = 5; x = y;"),
        ("x = y += 2;", "y += 2; x = y;"),
    ] {
        let source = format!("{head}var z = 0;\n{text}\n");
        let fixed = apply_fixes(&source);
        assert!(fixed.text.contains(expected), "{}", fixed.text);
        assert_eq!(fixed.remaining, Vec::<String>::new(), "{}", fixed.text);
    }
    // The innermost of three is split in a second round.
    let once = apply_fixes("var x = 0;\nvar y = 0;\nvar z = 0;\nx = y = z = 5;\n");
    assert!(once.text.contains("y = z = 5; x = y;"), "{}", once.text);
    let twice = apply_fixes(&once.text);
    assert!(
        twice.text.contains("z = 5; y = z; x = y;"),
        "{}",
        twice.text
    );
    let nested = apply_fixes("F() {\n    var x = 0;\n    var y = 0;\n    x = y = 5;\n}\n");
    assert!(
        nested.text.contains("    y = 5; x = y;\n"),
        "{}",
        nested.text
    );
}

#[test]
fn an_assignment_to_a_field_splits_into_two_statements() {
    let text = "struct P {\n    public X: int;\n    public Y: int;\n}\n\
                var p = new P { X = 1, Y = 2 };\np.X = p.Y = 5;\n";
    let fixed = apply_fixes(text);
    assert!(fixed.text.contains("p.Y = 5; p.X = p.Y;"), "{}", fixed.text);
}

#[test]
fn an_assignment_used_as_a_value_has_a_fix_only_when_it_is_mechanical() {
    let head = "Show(n: int) {}\nvar x = 0;\nvar y = 0;\nvar a = [1, 2];\n";
    for use_ in [
        "Show(x = 3);",
        "let z = (x += 1);",
        "a[x++] = y = 5;",
        "if ((x = 2) > 1) {}",
        "for (x = 0; x < 3; x = y = 1) {}",
    ] {
        let text = format!("{head}{use_}\n");
        for d in diagnostics_of(&text)
            .iter()
            .filter(|d| d.code == mora_diag::codes::MR0185)
        {
            assert!(d.fixes.is_empty(), "{use_}: {d:#?}");
        }
    }
    let found = only_diagnostic(&format!("{head}x = y = 5;\n"));
    assert_eq!(found.fixes.len(), 1);
    assert_eq!(
        found.fixes[0].applicability,
        mora_diag::Applicability::Review
    );
    assert_eq!(
        found.fixes[0].message,
        "assign first, then use the variable"
    );
}
