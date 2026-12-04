//! Number literals, and operations on them folded in their target type.

use super::*;

/// The value inference records for each number literal and negated
/// number literal in the top-level statements of `text`, in expression
/// order.
fn literal_values(text: &str) -> Vec<Constant> {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    body.exprs
        .iter()
        .filter_map(|(id, _)| inference.literal(id))
        .collect()
}

#[test]
fn records_the_value_of_each_literal_in_its_type() {
    assert_eq!(
        literal_values(
            "let b: sbyte = -128;\nlet x: long = -1;\nlet d: double = 2;\nlet f: float = 0.1;\n\
             let r = -1.5;\nlet k = -1u;\nlet c = 'a';\n"
        ),
        [
            Constant::Int(-128),
            Constant::Int(-1),
            Constant::Real(2.0f64.to_bits()),
            Constant::Real(f64::from(0.1f32).to_bits()),
            Constant::Real((-1.5f64).to_bits()),
            Constant::Int(1),
        ]
    );
    // A literal that does not fit its type has no value, and the parts
    // of an operation on literals are not values of their own.
    assert_eq!(literal_values("let b: byte = 256;\n"), []);
    assert_eq!(
        literal_values("let b: byte = 200 + 55;\nlet n = 2L;\n"),
        [Constant::Int(2)]
    );
}

#[test]
fn literals_take_their_target_type() {
    let text = "let a: byte = 255;\nlet b: float = 1.5;\nlet c = 3_000_000_000;\n\
                let d = 18446744073709551615;\nlet e: sbyte = -128;\nlet f = 1.5f;\n\
                let g = 2u;\nlet h = -2147483648;\nlet i = 2.5;\nlet j: double = 1;\n\
                let k: (byte, float) = (1, 2.0);\nlet l = 'x';\nlet m = \"s\";\n";
    assert_eq!(
        local_types(text),
        [
            "a: byte",
            "b: float",
            "c: long",
            "d: ulong",
            "e: sbyte",
            "f: float",
            "g: uint",
            "h: int",
            "i: double",
            "j: double",
            "k: (byte, float)",
            "l: char",
            "m: string",
        ]
    );
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn a_literal_that_does_not_fit_its_type_is_reported_once() {
    let text = "let a: byte = 256;\nlet b: sbyte = -129;\nlet c = 4294967296u;\n\
                let d: float = 1e39;\nlet e = -18446744073709551615;\n\
                let f: float = 16777217;\nlet g = 9223372036854775808L;\n";
    assert_eq!(reported(text), ["MR0010"; 7]);
    // The lexer reports a literal larger than any `ulong`, and the
    // checker says nothing more about it.
    assert_eq!(
        reported("let a = 18446744073709551616;\nlet b: float = 1e400;\n"),
        Vec::<String>::new()
    );
}

#[test]
fn operations_on_literals_take_their_target_type() {
    let text = "let n = 1;\nlet a: float = 1.5 * 2.0;\nlet b: byte = 1 + 2;\n\
                let c: sbyte = -(64 * 2);\nlet d: byte = ~0 & 255;\nlet e: float = 1 / 3;\n\
                let f: ulong = 18446744073709551615 - 1;\nlet g: double = (1 + 2) * 0.5;\n";
    assert_eq!(reported(text), Vec::<String>::new());
    let wrong = "let n = 1;\nlet a: byte = 200 + 100;\nlet b: sbyte = -(64 * 2) - 1;\n\
                 let c: long = 9223372036854775807 * 4;\nlet d: float = 1e38 * 10.0;\n\
                 let e: byte = 1 + n;\nlet f: int = 1.5 * 2.0;\nlet g: byte = 1 / 0;\n";
    // Not made only of literals, a real for an integer type, and a
    // division by zero follow the usual rules.
    assert_eq!(
        reported(wrong),
        [
            "MR0010", "MR0010", "MR0010", "MR0010", "MR0203", "MR0203", "MR0203"
        ]
    );
}

#[test]
fn every_part_of_an_operation_on_literals_takes_the_target_type() {
    assert_eq!(
        expr_types("let c: sbyte = -(1 + 2);\n"),
        [
            "1: sbyte",
            "2: sbyte",
            "1 + 2: sbyte",
            "-(1 + 2): sbyte",
            // The top-level statements, a block, have no value.
            "let c: sbyte = -(1 + 2);: ?"
        ]
    );
}

#[test]
fn operations_on_literals_follow_their_operators() {
    let fine = "let a: byte = +(1 + 2);\nlet b: float = -(1.5 * 2.0);\n";
    assert_eq!(reported(fine), Vec::<String>::new());
    let huge = "18446744073709551615 * 18446744073709551615 * 18446744073709551615";
    for (text, code) in [
        ("let d: double = 1e308 * 10.0;\n".to_owned(), "MR0010"),
        (format!("let l: long = -({huge});\n"), "MR0010"),
        (format!("let l: double = {huge} * 1.5;\n"), "MR0010"),
        ("let x: double = ~(1.5 + 1.0);\n".to_owned(), "MR0204"),
        ("let b: byte = 1u + 1;\n".to_owned(), "MR0203"),
        ("let f: float = 1.5f * 2.0;\n".to_owned(), "MR0203"),
    ] {
        assert_eq!(reported(&text), [code], "{text}");
    }
}

#[test]
fn negating_the_smallest_value_too_large_to_compute_is_mr0010() {
    // `-(2^63 * 2^63) * 2` is `-2^127`, whose negation overflows.
    let text = "let x: long = -(-(9223372036854775808 * 9223372036854775808) * 2);\n";
    assert_eq!(reported(text), ["MR0010"]);
}

#[test]
fn a_real_the_lexer_reported_is_not_reported_again() {
    let text = "let a: double = -1e400;\nlet b: float = -1e400;\nlet c: double = 1e400 + 1.0;\n";
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn a_real_operation_that_is_not_a_number_fits() {
    let text = "let a: double = 0.0 / 0.0;\nlet b: float = 0.0 / 0.0;\n";
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn only_arithmetic_prefix_operators_fold_a_huge_literal_operation() {
    let huge = "(18446744073709551615 * 18446744073709551615 * 18446744073709551615)";
    // `!` and `^` are not arithmetic: the operation follows §7.12, where
    // `ulong * ulong` is a `ulong`, and `!` on it is MR0204.
    assert_eq!(reported(&format!("let a: bool = !{huge};\n")), ["MR0204"]);
    assert_eq!(
        reported(&format!("let b: long = ^{huge};\n")),
        Vec::<String>::new()
    );
    assert_eq!(reported(&format!("let c: long = ~{huge};\n")), ["MR0010"]);
    // Dividing by zero is not folded, so it is not MR0010.
    assert_eq!(
        reported(&format!("let d: ulong = {huge} / 0;\n")),
        Vec::<String>::new()
    );
}

#[test]
fn an_integer_too_large_to_compute_in_a_real_is_named_as_such() {
    let huge = "(18446744073709551615 * 18446744073709551615 * 18446744073709551615)";
    let label = |text: &str| {
        let reported = diagnostics_of(text);
        assert_eq!(codes(&reported), ["MR0010"], "{text}");
        reported[0].primary.message.clone().unwrap_or_default()
    };
    assert_eq!(
        label(&format!("let a: double = {huge} * 1.5;\n")),
        "an integer in it is too large to compute"
    );
    assert_eq!(
        label(&format!("let b: double = -({huge} * 1.5) * 2.0;\n")),
        "an integer in it is too large to compute"
    );
    assert_eq!(
        label("let c: double = 1e308 * 10.0;\n"),
        "this would be infinity as a `double`"
    );
    assert_eq!(
        label(&format!("let d: double = {huge} * 1.5 + 1e308 * 10.0;\n")),
        "this would be infinity as a `double`"
    );
    assert_eq!(
        reported(&format!("let e: long = {huge} * 1.5;\n")),
        ["MR0204"]
    );
}

#[test]
fn integer_operators_on_literals_fold_as_integers_for_a_float() {
    let db = TestDb::new();
    let text = "let a: float = ~1;\nlet b: double = 1 & 2;\nlet c: double = (1 | 2) * 3;\n\
                let d: float = ~1 ^ 2;\nlet e: double = 1 +% 2;\nlet f: double = -0;\n\
                let g: double = -0.0;\nlet h: int = -1;\n";
    let project = app(&db, &[("src/Program.mr", text)]);
    assert_eq!(diagnostics(&db, project), &[]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let inits: Vec<_> = body
        .stmts
        .iter()
        .filter_map(|(_, stmt)| match stmt {
            Stmt::Local { init, .. } => *init,
            _ => None,
        })
        .collect();
    let values: Vec<_> = inits.iter().map(|&init| inference.constant(init)).collect();
    let real = |value: f64| Some(Constant::Real(value.to_bits()));
    assert_eq!(
        values,
        [
            real(-2.0),
            real(0.0),
            real(9.0),
            real(-4.0),
            // `+%` is not an operator of §3.5, so the operation follows
            // §7.12; a negated literal is a literal, not an operation.
            None,
            None,
            None,
            None,
        ]
    );
    assert_eq!(
        inference.expr(inits[4]),
        Some(&Ty::Primitive(Primitive::Int))
    );
    let dumped = hir_dump(&db, project, file);
    assert!(dumped.contains("let f#5: double = -0;"), "{dumped}");
}

#[test]
fn an_operation_on_literals_has_its_exact_value_in_the_target_type() {
    let db = TestDb::new();
    let text = "let a: double = 9007199254740993 - 9007199254740992;\n\
                let b: float = 1 / 3;\nlet c: byte = 200 + 55;\nlet d: float = 0.1 * 1;\n\
                let e: double = 0.1 * 1;\nlet f: float = 1 + 2;\nlet g: int = 1 + n;\n\
                let h: byte = 200 + 100;\nlet n = 1;\n";
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let values: Vec<_> = body
        .stmts
        .iter()
        .filter_map(|(_, stmt)| match stmt {
            Stmt::Local {
                init: Some(init), ..
            } => Some(inference.constant(*init)),
            _ => None,
        })
        .collect();
    let float = |value: f32| Some(Constant::Real(f64::from(value).to_bits()));
    assert_eq!(
        values,
        [
            Some(Constant::Real(1.0f64.to_bits())),
            float(0.0),
            Some(Constant::Int(255)),
            float(0.1),
            Some(Constant::Real(0.1f64.to_bits())),
            float(3.0),
            // Not made only of literals, and not fitting.
            None,
            None,
            // A literal on its own is not an operation.
            None,
        ]
    );
    assert_eq!(Constant::Real(0.5f64.to_bits()).to_string(), "0.5");
    let float = f64::from(0.1f32).to_bits();
    assert_eq!(real_text(5f64.to_bits(), Primitive::Double), "5.0");
    assert_eq!(real_text(float, Primitive::Float), "0.1");
    assert_eq!(real_text(float, Primitive::Double), "0.10000000149011612");
    assert_eq!(real_text((-0.0f64).to_bits(), Primitive::Double), "-0.0");
    assert_eq!(real_text((-3f64).to_bits(), Primitive::Float), "-3.0");
    assert_eq!(
        real_text(1e21f64.to_bits(), Primitive::Double),
        "1000000000000000000000.0"
    );
    assert_eq!(real_text(f64::NAN.to_bits(), Primitive::Double), "NaN");
    assert_eq!(real_text(f64::INFINITY.to_bits(), Primitive::Float), "inf");
    assert_eq!(
        real_text(f64::NEG_INFINITY.to_bits(), Primitive::Double),
        "-inf"
    );
    let dumped = hir_dump(&db, project, file);
    assert!(
        dumped.contains("let a#0: double = 9007199254740993 - 9007199254740992{= 1};"),
        "{dumped}"
    );
    assert!(dumped.contains("let b#1: float = 1 / 3{= 0};"), "{dumped}");
}

#[test]
fn a_native_integer_literal_fits_every_target() {
    assert_eq!(
        note("let n: nint = 3000000000;\n"),
        "a literal of type `nint` must be from -2147483648 to 2147483647, the range of \
         `int`, so that it is valid on every target; cast a `long` for a larger value"
    );
    assert_eq!(
        note("let u: nuint = 5000000000;\n"),
        "a literal of type `nuint` must be from 0 to 4294967295, the range of `uint`, so \
         that it is valid on every target; cast a `ulong` for a larger value"
    );
    assert_eq!(
        reported("let n: nint = 2147483647;\nlet m: nint = (nint)3000000000L;\n"),
        Vec::<String>::new()
    );
}

#[test]
fn a_real_divided_by_an_integer_zero_is_folded() {
    assert_eq!(reported("let a: double = 1.5 / 0;\n"), ["MR0010"]);
    assert_eq!(reported("let b: double = 1.5 / 0.0;\n"), ["MR0010"]);
    assert_eq!(reported("let c: int = 1 / 0;\n"), Vec::<String>::new());
}

#[test]
fn the_remainder_of_the_smallest_value_by_minus_one_is_zero() {
    let text = "let a: long = (-(9223372036854775808 * 9223372036854775808) * 2) % -1;\n";
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn a_bitwise_operator_on_a_real_and_a_huge_integer_is_not_folded() {
    let huge = "(18446744073709551615 * 18446744073709551615 * 18446744073709551615)";
    assert_eq!(
        reported(&format!("let a: long = 1.5 & {huge};\n")),
        ["MR0204"]
    );
    assert_eq!(
        reported(&format!("let b: long = {huge} | 1;\n")),
        ["MR0010"]
    );
}

#[test]
fn an_infinity_at_any_step_does_not_fit() {
    let huge = "(18446744073709551615 * 18446744073709551615 * 18446744073709551615)";
    for (text, expected) in [
        (
            "let a: double = (1e308 * 10.0) - (1e308 * 10.0);\n".to_owned(),
            vec!["MR0010"],
        ),
        (
            "let b: double = (1e308 * 10.0) * 0.0;\n".to_owned(),
            vec!["MR0010"],
        ),
        (
            "let c: float = -(1e308 * 10.0);\n".to_owned(),
            vec!["MR0010"],
        ),
        ("let d: double = 0.0 / 0.0;\n".to_owned(), vec![]),
        // A real for an integer type follows the usual rules.
        ("let e: int = 1e308 * 10.0;\n".to_owned(), vec!["MR0203"]),
        (format!("let f: long = {huge} + 1.5;\n"), vec!["MR0204"]),
        (
            "let g: long = ~(1e308 * 10.0);\n".to_owned(),
            vec!["MR0204"],
        ),
    ] {
        assert_eq!(reported(&text), expected, "{text}");
    }
    // The parts of a fitting real operation take the target type.
    assert_eq!(expr_types("let h: double = 1 + 0.5;\n")[0], "1: double");
}

#[test]
fn literal_operands_take_the_other_operand_type() {
    let text = "let x: float = 1.5;\nlet y = x * 1e39;\nlet z = x * -0.5;\nlet w = 0.5 * x;\n\
                let n = -1u;\nlet c = 1 ?? 2;\nlet u: ushort = 65535;\n";
    assert_eq!(
        local_types(text),
        [
            "x: float",
            "y: double",
            "z: float",
            "w: float",
            "n: long",
            "c: ?",
            "u: ushort"
        ]
    );
    assert_eq!(reported(text), Vec::<String>::new());
}
