//! The conversions inference records, and values that do not convert.

use super::*;

/// The conversions of the elements of the value `pair` that the
/// assignment in `text` deconstructs, by leaf position, and the
/// conversion of the value itself.
fn element_conversions(text: &str, leaves: u32) -> (Vec<Option<String>>, Option<Conversion>) {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    assert_eq!(diagnostics(&db, project), &[]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let value = body
        .exprs
        .iter()
        .find_map(|(_, expr)| match expr {
            Expr::Assign { op: None, rhs, .. } => Some(*rhs),
            _ => None,
        })
        .unwrap();
    let elements = (0..leaves)
        .map(|index| {
            inference
                .element_conversion(value, index)
                .map(|conversion| {
                    assert_eq!(conversion.kind, ConversionKind::Implicit);
                    super::ty_name(&db, &conversion.to)
                })
        })
        .collect();
    (elements, inference.conversion(value).cloned())
}

#[test]
fn records_deconstructed_elements_one_by_one() {
    let text = "let a: long = 0;\nlet b: int = 0;\nlet pair: (int, int) = (1, 2);\n\
                (a, b) = pair;\n";
    let (elements, whole) = element_conversions(text, 2);
    assert_eq!(elements, [Some("long".to_owned()), None]);
    assert_eq!(whole, None);
}

#[test]
fn records_nested_deconstructed_elements_by_leaf() {
    let text = "let a: int = 0;\nlet b: long = 0;\nlet c: double = 0.0;\n\
                let t: (int, (int, int)) = (1, (2, 3));\n(a, (b, c)) = t;\n";
    let (elements, whole) = element_conversions(text, 3);
    assert_eq!(
        elements,
        [None, Some("long".to_owned()), Some("double".to_owned())]
    );
    assert_eq!(whole, None);
}

#[test]
fn a_call_left_to_a_static_overload_keeps_no_conversion_of_its_arguments() {
    // A call through a value that a static overload may take calls no
    // instance method, so no argument converts to an instance
    // parameter: here an argument of a type not known yet, and a
    // mismatch on another argument, leave the call to statics. A call
    // with every type known that the instance method takes converts.
    let text = "public struct S {\n    public X: int;\n    \
                public M(a: long, b: int): long => a;\n    \
                public static M(a: string, b: int): string => a;\n}\n\
                let s = new S { X = 1 };\nlet n: int = 1;\n\
                let p = s.M(n, Console.ReadLine());\nlet q = s.M(n, \"x\");\n\
                let r = s.M(n, 1);\n";
    assert_eq!(conversions(text), ["n: Implicit long"]);
}

#[test]
fn records_coerce_widening() {
    assert_eq!(
        conversions("let n: int = 1;\nlet x: long = n;\n"),
        ["n: Implicit long"]
    );
}

#[test]
fn records_struct_initializer_widening() {
    let text = "struct S { public L: long; }\nlet n: int = 1;\nlet s = new S { L = n };\n";
    assert_eq!(conversions(text), ["n: Implicit long"]);
}

#[test]
fn records_binary_promotion() {
    let text = "let b1: byte = 1;\nlet b2: byte = 2;\nlet r = b1 + b2;\n";
    assert_eq!(conversions(text), ["b1: Implicit int", "b2: Implicit int"]);
}

#[test]
fn records_only_the_operand_that_widens() {
    let text = "let i: int = 1;\nlet l: long = 2;\nlet r = i < l;\n";
    assert_eq!(conversions(text), ["i: Implicit long"]);
}

#[test]
fn records_unary_widening() {
    assert_eq!(
        conversions("let u: uint = 1u;\nlet r = -u;\n"),
        ["u: Implicit long"]
    );
    assert_eq!(
        conversions("let b: byte = 1;\nlet r = ~b;\n"),
        ["b: Implicit int"]
    );
}

#[test]
fn a_step_records_nothing() {
    assert_eq!(
        conversions("let b: byte = 1;\nb++;\n++b;\n"),
        Vec::<String>::new()
    );
}

#[test]
fn records_shift_left_operand() {
    let text = "let small: byte = 1;\nlet r = small << 2;\n";
    assert_eq!(conversions(text), ["small: Implicit int"]);
    let text = "let n: int = 1;\nlet c: byte = 2;\nlet r = n << c;\n";
    assert_eq!(conversions(text), ["c: Implicit int"]);
}

#[test]
fn records_conditional_branch() {
    let text = "let c = true;\nlet i: int = 1;\nlet l: long = 2;\nlet r = c ? i : l;\n";
    assert_eq!(conversions(text), ["i: Implicit long"]);
    let text = "let c = true;\nlet i: int = 1;\nlet l: long = 2;\nlet r = c ? l : i;\n";
    assert_eq!(conversions(text), ["i: Implicit long"]);
}

#[test]
fn records_targeted_conditional_branches_once() {
    let text = "let c = true;\nlet i: int = 1;\nlet r: long = c ? i : 2;\n";
    assert_eq!(conversions(text), ["i: Implicit long"]);
}

#[test]
fn records_explicit_cast() {
    assert_eq!(
        conversions("let n: int = 1;\nlet r = (byte)n;\n"),
        ["n: Numeric byte"]
    );
    assert_eq!(
        conversions("let n: int = 1;\nlet r = (int)n;\n"),
        ["n: Numeric int"]
    );
}

#[test]
fn records_compound_cast_back() {
    let text = "let b: byte = 1;\nb += 1;\n";
    assert_eq!(
        conversions(text),
        ["b: Implicit int", "_: Implicit int", "=: Numeric byte"]
    );
}

#[test]
fn a_compound_assignment_of_one_type_records_no_cast_back() {
    assert_eq!(
        conversions("let n: int = 1;\nn += 2;\n"),
        Vec::<String>::new()
    );
}

#[test]
fn same_type_records_nothing() {
    assert_eq!(
        conversions("let n: int = 1;\nlet x: int = n;\n"),
        Vec::<String>::new()
    );
}

#[test]
fn values_that_do_not_convert_are_mr0203() {
    let text = "let l = 1L;\nlet x: int = l;\nlet b: bool = 1;\nlet c: char = 65;\n\
                let s: string = 1;\nif (1) {}\nwhile (\"s\") {}\nvar small: byte = 1;\n\
                small += 1;\nlet pick = true ? 1 : \"a\";\nlet f: float = 1.5 * 2.0;\n\
                let t: (int, string) = (1, 2);\n";
    // `small += 1` narrows back to `byte`, and `1.5 * 2.0` is made only
    // of literals, so it takes the type `float`.
    assert_eq!(reported(text), ["MR0203"; 8]);
}

#[test]
fn struct_fields_and_constants_have_their_types() {
    let text = "struct P {\n    X: int;\n    Y: string;\n    \
                Sum(): int => X + Y;\n}\nconst Limit: long = 10;\n\
                F(p: P): int => p.X;\nG(p: P): int => p.Y;\nH(): int => Limit;\nlet n = 1;\n";
    assert_eq!(reported(text), ["MR0204", "MR0203", "MR0203"]);
}

#[test]
fn a_deconstructing_assignment_checks_each_place() {
    let body = |stmt: &str| {
        let text = format!(
            "struct P(X: int, Y: string);\nstruct Q {{\n    X: int;\n}}\n\
             F(p: (int, string), xs: int[], s: P, q: Q) {{\n    var a = 1;\n    \
             var b = 2;\n    {stmt}\n}}\n"
        );
        messages(&diagnostics_of(&text))
    };
    let mismatch = |expected: &str, found: &str| {
        vec![format!(
            "mismatched types: expected `{expected}`, found `{found}`"
        )]
    };
    let none = Vec::<String>::new;
    assert_eq!(body("(a, b) = (1, 2);"), none());
    assert_eq!(
        body("(a, b) = (\"x\", \"y\");"),
        [mismatch("int", "string"), mismatch("int", "string")].concat()
    );
    assert_eq!(body("(a, _) = (1, \"x\");"), none());
    // Each element of a literal is checked, and reported, where it is.
    let text = "F() {\n    var a = 1;\n    var b = 2;\n    (a, b) = (1, \"x\");\n}\n";
    let at = diagnostics_of(text)[0].primary.span.range;
    assert_eq!(&text[std::ops::Range::<usize>::from(at)], "\"x\"");
    assert_eq!(body("(_, a) = (1, \"x\");"), mismatch("int", "string"));
    assert_eq!(
        body("(a, (b, _)) = (1, (\"z\", 3));"),
        mismatch("int", "string")
    );
    // A discard counts toward the arity, and a value of another shape
    // does not deconstruct.
    assert_eq!(body("(a, _) = 5;"), mismatch("(int, _)", "int"));
    assert_eq!(body("(a, _) = \"s\";"), mismatch("(int, _)", "string"));
    assert_eq!(
        body("(a, _) = (1, 2, 3);"),
        mismatch("(int, _)", "(int, int, int)")
    );
    assert_eq!(
        body("(a, b, _) = (1, 2);"),
        mismatch("(int, int, _)", "(int, int)")
    );
    assert_eq!(
        body("(a, _) = (\"x\", 2, 3);"),
        mismatch("(int, _)", "(string, int, int)")
    );
    assert_eq!(body("(a, (b, _)) = (1, 5);"), mismatch("(int, _)", "int"));
    assert_eq!(
        body("let t = (\"x\", 2);\n    (a, _) = t;"),
        mismatch("int", "string")
    );
    assert_eq!(
        body("let t = (1, 2, 3);\n    (a, _) = t;"),
        mismatch("(int, _)", "(int, int, int)")
    );
    // A value that is not a tuple literal is checked element by element.
    assert_eq!(body("(a, b) = p;"), mismatch("int", "string"));
    // A place of unknown type checks nothing, and the others still do.
    assert_eq!(body("(a, xs[0]) = (\"x\", 2);"), mismatch("int", "string"));
    // A positional struct deconstructs, unchecked as in a declaration;
    // any other struct does not.
    assert_eq!(body("(a, b) = s;"), none());
    assert_eq!(body("(a, b) = q;"), mismatch("(int, int)", "Q"));
    assert_eq!(body("(a, b) = 1;"), mismatch("(int, int)", "int"));
    // Parentheses around places and discards only group them.
    assert_eq!(body("((a, _)) = (1, 2);"), none());
    assert_eq!(body("(a, (_)) = (1, \"x\");"), none());
    // `_` alone on the left of `=` discards the value (§5.7); anywhere
    // else it is no place, and as a value it names nothing.
    assert_eq!(body("_ = 1;"), none());
    assert_eq!(body("_ = (a, 1);"), none());
    assert_eq!(
        codes(&diagnostics_of("F() {\n    _ = new { X = 1 };\n}\n")),
        ["MR0154"]
    );
    assert_eq!(
        codes(&diagnostics_of("F() {\n    _ += 1;\n}\n")),
        ["MR0186"]
    );
    // No operator takes these tuples: a tuple on the left of `op=` is
    // one `MR0204`, whatever its elements are.
    for text in [
        "F() {\n    (_, _) += (1, 2);\n}\n",
        "F(i: int) {\n    var j = i;\n    (j, _) += (1, 2);\n}\n",
        "F(i: int) {\n    var j = i;\n    (j, j) += (1, 2);\n}\n",
        "F() {\n    (One(), 1) += (1, 2);\n}\nOne(): int => 1;\n",
    ] {
        assert_eq!(codes(&diagnostics_of(text)), ["MR0204"], "{text}");
    }
    // The operation is checked as any operator is: a struct on the right
    // waits for its operators (M3.6), and an error in the operands is the
    // one mistake.
    let q = "public struct Q {\n    public mut Y: int;\n    \
             public static operator +(a: (int, int), b: Q): (int, int) => a;\n}\n\
             public struct V {\n    public Y: int;\n}\n";
    for (line, expected) in [
        ("(x, y) += q;", vec![]),
        ("(x, y) <<= q;", vec![]),
        ("(x, y) += v;", vec![]),
        ("(x, y) += Nope;", vec!["MR0127"]),
        ("(x, y) += new { Y = 1 };", vec!["MR0154"]),
        ("(x, x) += (_, 1);", vec!["MR0127"]),
        ("(x, y) += (q, 1);", vec!["MR0204"]),
        // A name that did not resolve in the left tuple is the mistake
        // too, as one in the right operand is.
        ("(x, Nope) += (1, 2);", vec!["MR0127"]),
        ("(x, Nope()) += (1, 2);", vec!["MR0127"]),
        ("(int, x) += 1;", vec!["MR0127"]),
        ("((x, Nope), y) += ((1, 2), 3);", vec!["MR0127"]),
        ("(x, _) += One(1);", vec!["MR0205"]),
        ("(x, y) += (Nope, 1);", vec!["MR0127"]),
        // A tuple is never shifted: the left side decides, whatever the
        // count is, and a bad count is a second mistake.
        ("(x, y) <<= \"a\";", vec!["MR0204", "MR0203"]),
        ("(x, _) <<= \"a\";", vec!["MR0204", "MR0203"]),
        ("(x, _) <<= (1, 2);", vec!["MR0204", "MR0203"]),
        ("(x, _) <<= 1;", vec!["MR0204"]),
        ("(x, _) >>>= Nope;", vec!["MR0204", "MR0127"]),
        ("(x, Nope) <<= 1;", vec!["MR0127"]),
        ("(x, Q) += (1, 2);", vec!["MR0127"]),
        // An element whose type is not known yet is no mistake: no
        // operator takes the tuple.
        ("(x, [1, 2]) += (1, 2);", vec!["MR0204"]),
        ("(x, Console.ReadLine()) += (1, 2);", vec!["MR0204"]),
        // `??=` waits for options (M3.5), and checks no element as a
        // place before then.
        ("(x, _) ??= (1, 2);", vec![]),
        ("(x, One()) ??= (1, 2);", vec![]),
        ("(Console.ReadLine(), x) ??= (1, 2);", vec![]),
    ] {
        let text = format!(
            "{q}One(): int => 1;\nF(q: Q, v: V) {{\n    var x = 1;\n    var y = 2;\n    {line}\n}}\n"
        );
        assert_eq!(codes(&diagnostics_of(&text)), expected, "{line}");
    }
    // `??=` waits for options (M3.5), with a tuple on the left as well.
    assert_eq!(
        codes(&diagnostics_of(
            "F(i: int) {\n    var j = i;\n    (j, j) ??= (1, 2);\n}\n"
        )),
        [] as [&str; 0]
    );
    // `_` under `++` or `--` is no place either.
    for step in ["_++;", "++_;", "_--;", "--_;", "(_)++;"] {
        let text = format!("F() {{\n    {step}\n}}\n");
        assert_eq!(codes(&diagnostics_of(&text)), ["MR0186"], "{step}");
    }
    // A type keyword on the left is `MR0127` alone.
    for line in [
        "int = 1;",
        "int++;",
        "--int;",
        "int += 1;",
        "var i = 1;\n    (int, i) = (1, 2);",
        "string = \"a\";",
    ] {
        let text = format!("F() {{\n    {line}\n}}\n");
        assert_eq!(codes(&diagnostics_of(&text)), ["MR0127"], "{line}");
    }
    assert_eq!(
        codes(&diagnostics_of("F() {\n    int = int;\n}\n")),
        ["MR0127", "MR0127"]
    );
    assert_eq!(
        codes(&diagnostics_of("F(a: int) {\n    a += (_, 1).Item1;\n}\n")),
        ["MR0127"]
    );
}

#[test]
fn initializers_check_against_their_declared_type() {
    let text = "const Limit: byte = 300;\nclass A {\n    X: byte = 300;\n}\nlet n = 1;\n";
    assert_eq!(reported(text), ["MR0010", "MR0010"]);
}

#[test]
fn tuples_match_by_length_and_element_types_but_not_names() {
    let text = "let t: (int, int) = (1, 2, 3);\nlet p = (1, 2);\n\
                let q: (Left: int, Right: int) = p;\nlet r: (int,) = p;\n";
    assert_eq!(reported(text), ["MR0203", "MR0203"]);
}

#[test]
fn notes_say_why_a_value_does_not_convert() {
    for (text, expected) in [
        (
            "let b: bool = 1;\n",
            "there is no implicit conversion to or from `bool`",
        ),
        (
            "let c: char = 65;\n",
            "there is no implicit conversion to or from `char`",
        ),
        (
            "let d: double = 9007199254740993;\n",
            "a `double` holds every integer from -9007199254740992 to 9007199254740992 exactly, and only some beyond",
        ),
        (
            "let g: float = 16777217;\n",
            "a `float` holds every integer from -16777216 to 16777216 exactly, and only some beyond",
        ),
        (
            "let n: nint = 1;\nlet i = 2;\nlet a = n + i;\n",
            "`nint` and `nuint` mix with other integer types only through an explicit cast",
        ),
        (
            "let s = \"s\" + 1;\n",
            "`+` joins two `string` values; interpolation formats other values as text, as in `$\"{a}{b}\"`",
        ),
        ("let s = \"s\" - 1;\n", ""),
        (
            "let u = true < false;\n",
            "`bool` values are not ordered and are not numbers",
        ),
        (
            "let v = !1;\n",
            "`!` negates a `bool`; compare a number explicitly, as in `x == 0`",
        ),
        ("let w = ~1.5;\n", "`~` is defined only on integer types"),
    ] {
        assert_eq!(note(text), expected, "{text}");
    }
    let reported = diagnostics_of("let s: string = (1, 2);\nlet f: float = 1e39;\n");
    assert!(reported[0].fixes.is_empty());
    assert_eq!(
        reported[1].message,
        "the literal `1e39` is too large for a `float`"
    );
}

#[test]
fn types_are_named_as_code_writes_them() {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", "struct P {}\n")]);
    let file = file_named(&db, project, "src/Program.mr");
    let point = crate::test_db::item_named(&db, project, file, "P");
    let int = TupleElem {
        name: None,
        ty: Ty::Primitive(Primitive::Int),
    };
    let named = TupleElem {
        name: Some("Id".to_owned()),
        ty: Ty::Struct(point),
    };
    assert_eq!(
        super::ty_name(&db, &Ty::Tuple(vec![named, int.clone()])),
        "(Id: P, int)"
    );
    assert_eq!(super::ty_name(&db, &Ty::Tuple(vec![int])), "(int,)");
    assert_eq!(super::ty_name(&db, &Ty::Error), "_");
    assert_eq!(super::ty_name(&db, &Ty::Never), "!");
}

#[test]
fn return_types_agree_whatever_their_element_names() {
    let text = "T(x: int): (a: int, b: int) => (1, 2);\nT(x: string): (int, int) => (1, 2);\n\
                let t = T(Console.ReadLine());\n";
    assert_eq!(local_types(text), ["t: (a: int, b: int)"]);
}
