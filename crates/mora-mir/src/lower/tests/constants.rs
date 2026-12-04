//! Reading constants, and the bodies of constants and default values.

use super::*;

#[test]
fn a_constant_declared_in_a_namespace_is_its_value() {
    let lowered = lowered("public const C1: int = 1;\nA(): int => C1;\n");
    assert_eq!(lowered.code("A"), ["_0 = 1;", "return;"]);
}

#[test]
fn a_read_of_a_struct_constant_is_an_aggregate() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n    public Y: int;\n}\n\
         const O: P = new P { X = 1, Y = 2 };\nF(): int => O.Y;\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = UsersApi.P{struct UsersApi.P}(1, 2);",
            "_0 = copy _1.Y;",
        ],
    );
}

#[test]
fn a_read_of_a_nested_aggregate_builds_the_inner_one_first() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n    public T: (int, string);\n}\n\
         const O: P = new P { X = 1, T = (2, \"a\") };\nF(): P => O;\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = (2, \"a\");",
            "_2 = UsersApi.P{struct UsersApi.P}(1, copy _1);",
            "_0 = copy _2;",
        ],
    );
}

#[test]
fn a_read_of_a_constant_without_a_value_is_an_internal_error() {
    // Evaluation reports the overflow, and the build stops before
    // lowering a body that reads `B`.
    let lowered = lowered("const A: int = 2_000_000_000;\nconst B: int = A * 2;\nF(): int => B;\n");
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: a read of a constant without a value: `B` at 3:13"
    );
}

#[test]
fn a_body_reading_a_constant_that_reads_itself_waits_with_it() {
    let text = "const A: int = match (true) { _ => A };\nF(): int => A;\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: a constant is not lowered until M3.3"
    );
    let lowered = lowered(text);
    assert_eq!(
        mir_dump(&lowered.db, lowered.project, lowered.file),
        "// UsersApi.A: not lowered until M3.3\n\n// UsersApi.F: not lowered until M3.3\n"
    );
}

#[test]
fn a_body_waits_for_the_latest_milestone_of_a_constant_it_reads() {
    let text = "struct P {\n    public static S: int = 1;\n}\nconst K: int = P.S;\n\
                const A: int = K + sizeof(int);\nF(): int => A;\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: a constant is not lowered until M3.13"
    );
}

#[test]
fn nameof_never_waits_for_the_value_of_a_constant() {
    // `K` waits for statics, later than `nameof`, which does not read it.
    let text = "struct P {\n    public static S: int = 1;\n}\nconst K: int = P.S;\n\
                F(): string => nameof(K);\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: `nameof` is not lowered until M3.12"
    );
}

#[test]
fn a_constant_is_not_a_place_to_borrow_by_ref() {
    let text = "struct P {\n    public X: int;\n    mut Bump() { X = X + 1; }\n}\n\
                const K: int = 1;\nconst O: P = new P { X = 1 };\nG(ref x: int) {}\n\
                A() {\n    G(ref K);\n}\nB() {\n    G(ref O.X);\n}\nC() {\n    O.Bump();\n}\n";
    for (name, what) in [
        ("A", "a `ref` argument that is not a place"),
        ("B", "a `ref` argument that is not a place"),
        ("C", "a `mut` method called on a value that is not a place"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what} is not lowered until M2.4")
        );
    }
}

#[test]
fn member_constants_are_read_by_name_and_through_their_type() {
    let lowered = lowered(
        "struct P {\n    public const K: int = 4;\n    public X: int;\n    \
         Get(): int => K;\n}\nF(): int => P.K;\n",
    );
    assert_eq!(lowered.code("F"), ["_0 = 4;", "return;"]);
    let get = lowered.mir_of(BodyOwner::Item(lowered.item("Get").item));
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), get);
    assert_in_order(&code(&out), &["_0 = 4;"]);
}

#[test]
fn a_read_of_a_constant_is_converted_as_inference_records() {
    let lowered = lowered("const K: int = 4;\nF(): long => K;\n");
    assert_in_order(&lowered.code("F"), &["_0 = (implicit long)4;"]);
}

#[test]
fn a_constant_initializer_lowers_to_a_body() {
    let lowered = lowered("const S: string = \"ab\" + \"cd\";\n");
    assert_eq!(lowered.bodies("S"), ["UsersApi.S"]);
    assert_eq!(
        lowered.code("S"),
        ["_0 = concat(\"ab\", \"cd\");", "return;"]
    );
}

#[test]
fn a_struct_constant_calls_the_initializers_it_leaves_out() {
    let lowered = lowered(
        "struct P {\n    public X: int = 1;\n    public Y: int;\n}\n\
         const C: P = new P { Y = 2 };\n",
    );
    assert_in_order(
        &lowered.code("C"),
        &[
            "_1 = call UsersApi.P{struct UsersApi.P}.X{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(copy _1, 2);",
            "return;",
        ],
    );
}

#[test]
fn a_member_constant_lowers() {
    let lowered = lowered("struct P {\n    public X: int;\n    public const K: int = 2 * 3;\n}\n");
    let mut out = String::new();
    let constant = lowered.mir_of(lowered.initializer("P", "K"));
    write_mir(&mut out, &lowered.db, Some(lowered.file), constant);
    assert!(out.starts_with("fn UsersApi.P.K() -> int {"), "{out}");
    assert_eq!(code(&out), ["_0 = 6;", "return;"]);
}

#[test]
fn a_default_value_lowers_to_a_body() {
    // The written cast makes the value an `int`, which is passed as the
    // `long` of the parameter.
    let lowered = lowered("O(x: long = (int)((1 > 0) ? 2 : 3)) {}\n");
    let owner = lowered.owner("O");
    let hir = body(&lowered.db, lowered.file, owner);
    let [(_, default)] = hir.defaults[..] else {
        panic!("one default: {:?}", hir.defaults);
    };
    let key = crate::eval::ConstKey::Default {
        file: lowered.file,
        owner,
        default,
    };
    let mir = super::consts::eval_mir(&lowered.db, lowered.project, key);
    assert_eq!(validate(&lowered.db, mir), Ok(()));
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), mir);
    assert!(
        out.starts_with("fn UsersApi.O: a default value() -> long {"),
        "{out}"
    );
    assert_eq!(
        code(&out),
        [
            "storage_live(_1);",
            "storage_live(_2);",
            "_2 = 1 > 0;",
            "switch copy _2 [false -> bb2] otherwise bb1;",
            "storage_dead(_2);",
            "_1 = 2;",
            "goto bb3;",
            "storage_dead(_2);",
            "_1 = 3;",
            "goto bb3;",
            "storage_live(_3);",
            "_3 = (int)copy _1;",
            "_0 = (implicit long)copy _3;",
            "storage_dead(_3);",
            "storage_dead(_1);",
            "return;",
        ]
    );
}

#[test]
fn a_default_value_passes_as_its_conversion() {
    let lowered = lowered("O(x: long = (int)2, y: int = 3, z: long = 4) {}\n");
    let owner = lowered.owner("O");
    let hir = body(&lowered.db, lowered.file, owner);
    let inference = mora_hir::infer(&lowered.db, lowered.project, lowered.file, owner);
    let tys: Vec<Option<mora_hir::Ty>> = hir
        .defaults
        .iter()
        .map(|&(_, default)| super::consts::default_ty(inference, default))
        .collect();
    assert_eq!(
        tys,
        [
            Some(mora_hir::Ty::Primitive(mora_hir::Primitive::Long)),
            Some(mora_hir::Ty::Primitive(mora_hir::Primitive::Int)),
            Some(mora_hir::Ty::Primitive(mora_hir::Primitive::Long)),
        ]
    );
}
