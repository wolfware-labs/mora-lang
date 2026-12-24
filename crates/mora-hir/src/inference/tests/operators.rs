//! Operators, their operands and the cast fixes for mixed operands.

use super::*;

#[test]
fn operands_are_promoted() {
    let text = "let b: byte = 1;\nlet u: uint = 2;\nlet x: float = 1.5;\nlet n = 3;\n\
                let l = 4L;\nlet s: short = 5;\n\
                let bb = b + b;\nlet iu = n + u;\nlet nf = n + x;\nlet half = x * 0.5;\n\
                let twice = b * 2;\nlet ll = l + 1;\nlet shifted = b << 1;\nlet neg = -u;\n\
                let inv = ~s;\nlet nd = n * 0.5;\nlet cmp = b < u;\nlet wrap = n +% 1;\n\
                let big = b + 300;\nlet cat = \"a\" + \"b\";\nlet both = true & false;\n";
    let types = local_types(text);
    assert_eq!(
        types[6..],
        [
            "bb: int",
            "iu: long",
            "nf: double",
            "half: float",
            "twice: int",
            "ll: long",
            "shifted: int",
            "neg: long",
            "inv: int",
            "nd: double",
            "cmp: bool",
            "wrap: int",
            "big: int",
            "cat: string",
            "both: bool",
        ]
    );
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn operators_not_defined_for_their_operands_are_mr0204() {
    let text = "let l = 1L;\nlet u = 2ul;\nlet x = 1.5;\nlet n = 1;\nlet t = true;\n\
                let a = l + u;\nlet b = x & x;\nlet c = -u;\nlet d = !n;\nlet e = \"s\" + n;\n\
                let f = t < t;\nlet g = (string)n;\nvar h = t;\nh++;\nlet i = x << 1;\n\
                let j = x +% x;\nlet k = ~x;\nlet m = n == t;\nlet o = (int)'c';\n";
    assert_eq!(reported(text), ["MR0204"; 13]);
}

#[test]
fn mixed_operands_get_a_cast_fix() {
    let db = TestDb::new();
    let text = "let l = 1L;\nlet u = 2ul;\nlet a = l + (u + u);\nlet x: float = 1.5;\n\
                let b = l * x;\nlet c = -u;\nvar d: byte = 1;\nd += 1;\nif (l) {}\n\
                let s: string = l;\n";
    let project = app(&db, &[("src/Program.mr", text)]);
    let fixed: Vec<_> = diagnostics(&db, project)
        .iter()
        .map(|d| {
            let fix = &d.fixes[0];
            assert_eq!(fix.applicability, mora_diag::Applicability::Review);
            let edits: Vec<_> = fix
                .edits
                .iter()
                .map(|edit| (u32::from(edit.span.range.start()), edit.replacement.clone()))
                .collect();
            (fix.message.clone(), edits)
        })
        .collect();
    let at = |pattern: &str| u32::try_from(text.find(pattern).unwrap()).unwrap();
    let end = |pattern: &str| at(pattern) + u32::try_from(pattern.len()).unwrap();
    let last = |pattern: &str| u32::try_from(text.rfind(pattern).unwrap()).unwrap();
    assert_eq!(
        fixed,
        [
            (
                "convert it explicitly with `(long)`".to_owned(),
                vec![
                    (at("(u + u)") + 1, "(long)(".to_owned()),
                    (end("u + u"), ")".to_owned())
                ]
            ),
            (
                "convert it explicitly with `(double)`".to_owned(),
                vec![(at("l * x"), "(double)".to_owned())]
            ),
            (
                "convert it explicitly with `(long)`".to_owned(),
                vec![(at("u;\nvar"), "(long)".to_owned())]
            ),
            (
                "compare it with zero".to_owned(),
                vec![(at("l) {}") + 1, " != 0".to_owned())]
            ),
            (
                "format it with interpolation".to_owned(),
                vec![
                    (last("l;\n"), "$\"{".to_owned()),
                    (last("l;\n") + 1, "}\"".to_owned())
                ]
            ),
        ]
    );
}

#[test]
fn a_compound_assignment_narrows_back_to_its_place() {
    let text = "var b: byte = 1;\nb += 1;\nb +%= 300;\nb <<= 1;\nvar i = 0;\ni += 2L;\n\
                i *= 1.5;\nvar s = \"\";\ns += \"x\";\n";
    assert_eq!(reported(text), Vec::<String>::new());
    let wrong = "var s = \"\";\ns += 1;\nvar l = 1L;\nl += 1ul;\nvar f = true;\nf += f;\n";
    assert_eq!(reported(wrong), ["MR0204"; 3]);
}

#[test]
fn messages_name_the_types() {
    let db = TestDb::new();
    let text = "let l = 1L;\nlet u = 2ul;\nlet a = l + u;\nlet b: int = l;\n\
                let c: byte = 300;\nlet d: byte = 200 + 100;\nlet e = (int)'c';\n";
    let project = app(&db, &[("src/Program.mr", text)]);
    assert_eq!(
        messages(diagnostics(&db, project)),
        [
            "`+` is not defined for `long` and `ulong`",
            "mismatched types: expected `int`, found `long`",
            "the literal `300` does not fit in `byte`",
            "the value of `200 + 100` does not fit in `byte`",
            "cannot cast `char` to `int`",
        ]
    );
}

#[test]
fn equality_and_ordering_cover_bool_char_and_string() {
    let text = "let a = \"a\" == \"b\";\nlet b = 'a' != 'b';\nlet c = true == false;\n\
                let d = \"a\" < \"b\";\nlet e = 'a' >= 'b';\nlet f = true & false;\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(reported("let f = true & 1;\n"), ["MR0204"]);
}

#[test]
fn expressions_inside_matches_patterns_and_arguments_are_checked() {
    let n = "let n = 1;\n";
    for (text, code) in [
        ("let a = match (n) { 1 => !n, _ => true };\n", "MR0204"),
        (
            "let a = match (n) { var m when n => 1, _ => 2 };\n",
            "MR0203",
        ),
        ("let b = n is < -true;\n", "MR0204"),
        ("let c = (n, n) is (1, < -true);\n", "MR0204"),
        ("Console.WriteLine(!n);\n", "MR0204"),
    ] {
        assert_eq!(reported(&format!("{n}{text}")), [code], "{text}");
    }
}

#[test]
fn operators_on_a_struct_are_left_to_its_declarations() {
    let text = "public struct Money {\n    public Cents: int;\n    \
                public static operator +(a: Money, b: Money): Money => a;\n    \
                public static operator -(a: Money): Money => a;\n}\n\
                F(a: Money, b: Money) {\n    let c: int = a + b;\n    let d = -a;\n    \
                let e = a << 1;\n    let f = 1 << a;\n    var g = a;\n    g++;\n    \
                g += b;\n    let h = !a;\n    let i = ~a;\n    let j = a == b;\n    \
                let k = a < b;\n    let m = 1 + a;\n}\n";
    assert_eq!(reported(text), Vec::<String>::new());
    // Comparing a struct with a number is still not defined.
    let mixed = text.replace("let k = a < b;", "let k = a == 1;");
    assert_eq!(reported(&mixed), ["MR0204"]);
}

#[test]
fn tuples_of_different_types_compare_to_an_unknown_result() {
    let text = "let t: (byte, byte) = (1, 2);\nlet a = t == (1, 2);\nlet b = t != (1L, 2);\n\
                let c = t == t;\nlet d: (Left: byte, Right: byte) = t;\nlet e = t == d;\n";
    assert_eq!(
        local_types(text),
        [
            "t: (byte, byte)",
            "a: ?",
            "b: ?",
            "c: bool",
            "d: (Left: byte, Right: byte)",
            "e: bool"
        ]
    );
    assert_eq!(reported(text), Vec::<String>::new());
    // A tuple compared with something that is not a tuple of its length
    // is not defined.
    let wrong = "let t = (1, 2);\nlet a = t < t;\nlet b = t == 1;\nlet c = 1 != t;\n\
                 let d = t == (1, 2, 3);\n";
    assert_eq!(reported(wrong), ["MR0204"; 4]);
}

#[test]
fn logical_operators_take_bool_operands() {
    let text = "let n = 1;\nlet a = n && true;\nlet b = true || n;\nlet c = 1 && 2;\n\
                let d: bool = n > 0 && n < 9;\n";
    // `1 && 2` has two operands that are not `bool`.
    assert_eq!(reported(text), ["MR0204"; 4]);
    assert_eq!(
        note("let n = 1;\nlet a = n || true;\n"),
        "`&&` and `||` combine `bool` values; compare a number explicitly, as in `x != 0`"
    );
    // An operand of unknown type does not hide the other one.
    let text = "let e: Unknwn = 1;\nlet a = e && 1;\nlet b = Console.ReadLine() || \"s\";\n";
    let reported = diagnostics_of(text);
    let shown: Vec<_> = reported
        .iter()
        .map(|d| format!("{} {}", d.code, &text[d.primary.span.range]))
        .collect();
    assert_eq!(shown, ["MR0127 Unknwn", "MR0204 1", "MR0204 \"s\""]);
    assert_eq!(
        reported[1].message,
        "`&&` takes `bool` operands, and this one is `int`"
    );
}

#[test]
fn a_compound_assignment_is_named_and_fixed_through_its_value() {
    let text = "var u = 1ul;\nlet l = 2L;\nu += l;\nvar f: float = 1.5;\nf -= l;\n\
                var s = \"\";\ns += 1;\nvar x = 1.5;\nx <<= 1;\n";
    let reported = diagnostics_of(text);
    let shown: Vec<_> = reported
        .iter()
        .map(|d| {
            let fix = d.fixes.first().map(|fix| {
                let edit = &fix.edits[0];
                let at = usize::try_from(u32::from(edit.span.range.start())).unwrap();
                (
                    fix.message.clone(),
                    text[at..].lines().next().unwrap().to_owned(),
                )
            });
            (d.message.clone(), fix)
        })
        .collect();
    let fixed = |message: &str, at: &str| Some((message.to_owned(), at.to_owned()));
    assert_eq!(
        shown,
        [
            (
                "`+=` is not defined for `ulong` and `long`".to_owned(),
                fixed("convert it explicitly with `(ulong)`", "l;")
            ),
            (
                "`-=` is not defined for `float` and `long`".to_owned(),
                fixed("convert it explicitly with `(float)`", "l;")
            ),
            (
                "`+=` is not defined for `string` and `int`".to_owned(),
                None
            ),
            ("`<<=` cannot shift a `double`".to_owned(), None),
        ]
    );
}

#[test]
fn every_cast_fix_for_mixed_operands_type_checks() {
    const NUMERIC: [&str; 12] = [
        "byte", "sbyte", "short", "ushort", "int", "uint", "long", "ulong", "nint", "nuint",
        "float", "double",
    ];
    const OPERATORS: [&str; 11] = ["+", "-", "*", "/", "%", "&", "|", "^", "+%", "-%", "*%"];
    // One program per type of the place keeps each one small: a
    // mistake that leaves names unresolved then fails in seconds,
    // rather than searching every name of one large file for each.
    let mut edits = 0;
    for place in NUMERIC {
        let mut text = String::new();
        let mut index = 0;
        for value in NUMERIC {
            for op in OPERATORS {
                // Writing to a `String` cannot fail.
                let _ = write!(
                    text,
                    "F{index}(p: {place}, x: {value}) {{\n    var q = p;\n    q {op}= x;\n    \
                     let r = p {op} x;\n}}\n"
                );
                index += 1;
            }
        }
        let fixed = apply_fixes(&text);
        assert_eq!(fixed.remaining, Vec::<String>::new(), "{place}");
        edits += fixed.edits;
    }
    assert!(edits > 100, "{edits}");
}

#[test]
fn a_number_in_a_logical_operation_is_compared_with_zero() {
    let text = "F(n: int, x: double, b: byte, c: bool, s: string) {\n    \
                let a = n && c;\n    let d = c || x;\n    let e = (n + 1) && c;\n    \
                let f = (n & 1) || c;\n    let g = (c ? n : 2) && c;\n    \
                let h = c && (b ^ b);\n    let i = s && c;\n}\n";
    let fixed = apply_fixes(text);
    assert_eq!(fixed.remaining, Vec::<String>::new());
    let fixed = fixed.text;
    for expected in [
        "let a = n != 0 && c;",
        "let d = c || x != 0;",
        "let e = (n + 1 != 0) && c;",
        "let f = ((n & 1) != 0) || c;",
        "let g = ((c ? n : 2) != 0) && c;",
        "let h = c && ((b ^ b) != 0);",
        "let i = s && c;",
    ] {
        assert!(fixed.contains(expected), "{expected}\n{fixed}");
    }
    // A string has no fix.
    assert_eq!(reported(&fixed), ["MR0204"]);
}

#[test]
fn an_integer_only_operator_on_a_float_says_so() {
    let huge = "(18446744073709551615 * 18446744073709551615 * 18446744073709551615)";
    for (text, sym) in [
        (
            "let p = 1L;\nlet x: float = 1;\nlet a = p & x;\n".to_owned(),
            "&",
        ),
        (
            "let l = 1L;\nlet f: float = 1;\nlet a = l | f;\n".to_owned(),
            "|",
        ),
        ("var g: float = 1;\nlet l = 1L;\ng &= l;\n".to_owned(), "&="),
        (format!("let a: long = 1.5 & {huge};\n"), "&"),
        (
            "let y = 1.5;\nlet z: nint = 1;\nlet a = y & z;\n".to_owned(),
            "&",
        ),
        ("let y = 1.5;\nlet a = y ^ y;\n".to_owned(), "^"),
    ] {
        assert_eq!(
            note(&text),
            format!("`{sym}` is defined only on integer types"),
            "{text}"
        );
        assert!(diagnostics_of(&text)[0].fixes.is_empty(), "{text}");
    }
}

#[test]
fn an_operand_of_unknown_type_leaves_the_result_unknown() {
    let text = "let a: int = !Missing;\nlet b: int = Missing && true;\n\
                let c: int = true || Missing;\nlet d: int = Missing == 1;\n\
                let e: int = 1 < Missing;\nlet f: int = !Console.ReadLine();\n\
                let g: int = Console.ReadLine() != 1;\nlet h: int = Console.ReadLine() || true;\n";
    assert_eq!(reported(text), ["MR0127"; 5]);
    assert_eq!(
        local_types(
            "let f = !Console.ReadLine();\nlet g = Console.ReadLine() == 1;\nlet h = true && Console.ReadLine();\n"
        ),
        ["f: ?", "g: ?", "h: ?"]
    );
    // With known operands, the result is a `bool` even after an error.
    let known = "let a: int = !true;\nlet b: int = 1 == 1;\nlet c: int = \"a\" < 1;\n\
                 let d: int = 1 && true;\n";
    assert_eq!(
        reported(known),
        ["MR0203", "MR0203", "MR0204", "MR0203", "MR0204", "MR0203"]
    );
}

#[test]
fn tuples_of_tuples_compare_by_shape_at_every_level() {
    let t = "let t = ((1, 2), 3);\n";
    for (text, expected) in [
        ("let a = t == (1, 3);\n", vec!["MR0204"]),
        ("let b = t == ((1, 2, 3), 3);\n", vec!["MR0204"]),
        ("let c = t != ((1, 2), (3, 4));\n", vec!["MR0204"]),
        ("let d = t == ((1L, 2), 3);\n", vec![]),
    ] {
        assert_eq!(reported(&format!("{t}{text}")), expected, "{text}");
    }
    let types = local_types(&format!("{t}let d = t == ((1L, 2), 3);\nlet e = t == t;\n"));
    assert_eq!(types[1..], ["d: ?", "e: bool"]);
}

#[test]
fn operands_of_unknown_type_cause_no_diagnostic() {
    let text = "let e: Unknwn = 1;\nlet a = -e;\nlet b = e << 1;\nvar c = e;\nc++;\n\
                let d = true ? e : \"s\";\nlet f = true ? Console.ReadLine() : 1;\n";
    assert_eq!(reported(text), ["MR0127"]);
    assert_eq!(
        reported("let a = -\"s\";\nlet b = -true;\nlet c = -'c';\n"),
        ["MR0204"; 3]
    );
}

#[test]
fn mixed_and_negated_native_integers_get_a_cast_fix() {
    let text =
        "let n: nint = 1;\nlet b: byte = 2;\nlet k = b + n;\nlet nu: nuint = 1;\nlet x = -nu;\n";
    let fixes: Vec<_> = diagnostics_of(text)
        .iter()
        .map(|d| d.fixes[0].message.clone())
        .collect();
    assert_eq!(
        fixes,
        [
            "convert it explicitly with `(nint)`",
            "convert it explicitly with `(nint)`"
        ]
    );
}

#[test]
fn a_cast_between_char_and_an_integer_points_to_a_function() {
    let named = "a cast `(T)x` converts only from one numeric type to another, and a `char` is not a number; convert between `char` and integers with a named conversion function";
    let plain = "a cast `(T)x` converts only from one numeric type to another";
    for (text, expected) in [
        ("let a = (int)'c';\n", named),
        ("let l = 1L;\nlet b = (char)l;\n", named),
        ("let c = (int)true;\n", plain),
        ("let d = (string)'c';\n", plain),
    ] {
        assert_eq!(note(text), expected, "{text}");
    }
    let text = "let t = true;\nlet c = (int)t;\n";
    let reported = diagnostics_of(text);
    let operand = reported[0].secondary[0].span.range;
    assert_eq!(&text[operand], "t");
}
