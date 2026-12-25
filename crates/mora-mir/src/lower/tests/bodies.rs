//! Bodies, their returns, parameters and the storage of their locals.

use super::*;

#[test]
fn a_top_level_return_gives_the_generated_main_its_type() {
    let lowered = lowered("Console.WriteLine(1);\nreturn 3;\n");
    assert_eq!(
        lowered.code("top-level"),
        [
            "storage_live(_1);",
            "_1 = 1;",
            "storage_live(_2);",
            "_2 = &in _1;",
            "call Std.Console.WriteLine{fn Std.Console.WriteLine}(copy _2) -> bb1;",
            "storage_dead(_2);",
            "storage_dead(_1);",
            "_0 = 3;",
            "return;",
        ]
    );
    assert!(
        lowered
            .dump("top-level")
            .starts_with("fn top-level() -> int {")
    );
}

#[test]
#[should_panic(expected = "the signature has 1 parameters but the body 0")]
fn a_parameter_without_a_local_is_an_internal_error() {
    // The parser recovers from the missing name, and the body declares no
    // local for the parameter; lowering never sees such a body from the
    // driver, which stops at the syntax error.
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", "F(: int) {}\n")]);
    let file = file_named(&db, project, "src/Program.mr");
    let tree = item_tree(&db, file);
    let (item, _) = tree
        .items()
        .find(|(_, item)| item.name == "F")
        .expect("the function");
    mir(&db, project, file, BodyOwner::Item(item));
}

#[test]
fn the_message_names_the_body_and_the_expression() {
    // The driver never lowers a body after an error; this one calls a name
    // that is not found (MR0127), so its call has no callee.
    let db = TestDb::new();
    let project = app(
        &db,
        &[("src/Program.mr", "F(): int {\n    return Missing();\n}\n")],
    );
    let file = file_named(&db, project, "src/Program.mr");
    assert_eq!(codes(diagnostics(&db, project)), ["MR0127"]);
    let lowered = Lowered { db, project, file };
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: the call has no callee: `Missing()` at 2:12"
    );
}

#[test]
fn a_broken_invariant_is_an_internal_error() {
    // The end of a body that returns a value is reachable only in a body
    // the control-flow checks report (MR0184), which the driver never
    // lowers; lowering it anyway breaks the invariant.
    let lowered = lowered("F(): int {\n}\n");
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: the end of a body that returns a value is reachable: `{\n}` at 1:10"
    );
}

#[test]
fn unit_body_returns_unit() {
    let lowered = lowered("F() {\n    let x = 1;\n}\n");
    assert_eq!(
        lowered.dump("F"),
        "\
fn UsersApi.F() -> () {
    let _0: ();
    let x#0: int;

    bb0: {
        storage_live(x#0); // 2:9
        x#0 = 1; // 2:13
        _0 = (); // 3:1
        storage_dead(x#0); // 3:1
        return; // 3:1
    }
}
"
    );
}

#[test]
fn empty_statements_lower_as_empty_blocks() {
    lowered("let a = 1;;\nConsole.WriteLine(a);\n").mir("top-level");

    let branches = lowered(
        "F(c: bool): int {\n    ;;\n    if (c) ; else ;\n    while (c) ;\n    return 1;\n}\n",
    );
    assert_in_order(&branches.code("F"), &["_0 = 1;", "return;"]);

    let loops =
        lowered("F(c: bool) {\n    do ; while (c);\n    for (var i = 0; i < 3; i++) ;\n}\n");
    let dump = loops.dump("F");
    assert!(dump.contains("storage_dead(i#1); // 3:33\n"), "{dump}");

    lowered("F(): int {\n    L(): int { ; return 2; }\n    return L();\n}\n").mir("F");
}

#[test]
fn a_block_ends_the_storage_of_its_locals() {
    let lowered = lowered("{\n    let x = 1;\n}\nlet y = 2;\n");
    let dump = lowered.dump("top-level");
    assert_in_order(
        &code(&dump),
        &[
            "storage_live(x#0);",
            "x#0 = 1;",
            "storage_dead(x#0);",
            "storage_live(y#1);",
            "storage_dead(y#1);",
        ],
    );
    assert!(dump.contains("storage_dead(x#0); // 3:1\n"), "{dump}");
}

#[test]
fn parameters_are_borrowed_and_read_through_a_dereference() {
    let lowered = lowered("Add(a: int, b: int): int {\n    return a + b;\n}\n");
    assert_eq!(
        lowered.dump("Add"),
        "\
fn UsersApi.Add(a#0: in int, b#1: in int) -> int {
    let _0: int;
    let a#0: in int;
    let b#1: in int;

    bb0: {
        _0 = copy (*a#0) + copy (*b#1); // 2:12
        return; // 2:5
    }
}
"
    );
}

#[test]
fn return_ends_the_storage_of_every_local() {
    let lowered = lowered(
        "F(n: int): int {\n    let x = n;\n    {\n        let y = x;\n        return y + 1;\n    }\n}\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(x#1);",
            "x#1 = copy (*n#0);",
            "storage_live(y#2);",
            "y#2 = copy x#1;",
            "_0 = copy y#2 + 1;",
            "storage_dead(y#2);",
            "storage_dead(x#1);",
            "return;",
        ]
    );
}

#[test]
fn return_without_a_value_returns_unit() {
    let lowered = lowered("F() {\n    return;\n}\n");
    assert_eq!(lowered.code("F"), ["_0 = ();", "return;"]);
}

#[test]
fn a_return_value_is_converted() {
    let lowered = lowered("F(b: byte): long {\n    return b;\n}\n");
    assert_eq!(
        lowered.code("F"),
        ["_0 = (implicit long)copy (*b#0);", "return;"]
    );
}

#[test]
fn expression_bodies_return_their_value() {
    let lowered = lowered("Twice(x: int): int => x * 2;\nHello() => Console.WriteLine(\"hi\");\n");
    assert_eq!(lowered.code("Twice"), ["_0 = copy (*x#0) * 2;", "return;"]);
    assert_eq!(
        lowered.code("Hello"),
        [
            "storage_live(_1);",
            "_1 = \"hi\";",
            "storage_live(_2);",
            "_2 = &in _1;",
            "call Std.Console.WriteLine{fn Std.Console.WriteLine}(copy _2) -> bb1;",
            "storage_dead(_2);",
            "storage_dead(_1);",
            "_0 = ();",
            "return;"
        ]
    );
}

#[test]
fn every_owner_of_the_run_tests_lowers_and_validates() {
    let files = [
        include_str!("../../../../../tests/run/arithmetic.mr"),
        include_str!("../../../../../tests/run/booleans.mr"),
        include_str!("../../../../../tests/run/control_flow.mr"),
        include_str!("../../../../../tests/run/float_target.mr"),
        include_str!("../../../../../tests/run/functions.mr"),
        include_str!("../../../../../tests/run/hello.mr"),
        include_str!("../../../../../tests/run/literal_values.mr"),
        include_str!("../../../../../tests/run/locals.mr"),
        include_str!("../../../../../tests/run/promotion.mr"),
        include_str!("../../../../../tests/run/structs.mr"),
    ];
    for text in files {
        let lowered = lowered(text);
        let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
        assert!(!dump.is_empty());
        for owner in body_owners(&lowered.db, lowered.file) {
            if body(&lowered.db, lowered.file, owner).root.is_some() {
                lowered.mir_of(owner);
            }
        }
    }
    let functions = lowered(include_str!("../../../../../tests/run/functions.mr"));
    assert_eq!(
        functions.bodies("Factorial"),
        ["UsersApi.Factorial", "UsersApi.Factorial.Step"]
    );
    // `strings.mr` holds `name.Length` and a `foreach` over an array, which
    // are not part of the language lowered here; its other owners are.
    let strings = lowered(include_str!("../../../../../tests/run/strings.mr"));
    for owner in body_owners(&strings.db, strings.file) {
        if owner != BodyOwner::TopLevel && body(&strings.db, strings.file, owner).root.is_some() {
            strings.mir_of(owner);
        }
    }
}
