//! Lowering of structs: creation, fields, methods and their receivers.

use super::*;

#[test]
fn struct_creation_is_an_aggregate_in_field_order() {
    let lowered = lowered(
        "struct P {\n    X: int;\n    Y: int;\n}\nG(): int => 1;\nH(): int => 2;\n\
         F(): P => new P { Y = 1, X = 2 };\nK(): P => new P { Y = G(), X = H() };\n",
    );
    assert_eq!(
        lowered.code("F"),
        ["_0 = UsersApi.P{struct UsersApi.P}(2, 1);", "return;"]
    );
    // The written values are evaluated in the order of the text, then
    // passed in the order of the fields.
    assert_eq!(
        lowered.code("K"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "storage_live(_2);",
            "_2 = call UsersApi.H{fn UsersApi.H}() -> bb2;",
            "_0 = UsersApi.P{struct UsersApi.P}(copy _2, copy _1);",
            "storage_dead(_2);",
            "storage_dead(_1);",
            "return;",
        ]
    );
}

#[test]
fn omitted_field_calls_its_initializer() {
    let lowered = lowered(
        "struct P {\n    X: int;\n    Y: long = 7;\n    Z: int = 8;\n}\n\
         F(): P => new P { X = 1 };\nG(): P => new P { Z = 3, X = 1 };\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "storage_live(_2);",
            "_2 = call UsersApi.P{struct UsersApi.P}.Z{init}() -> bb2;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1, copy _2);",
            "storage_dead(_2);",
            "storage_dead(_1);",
            "return;",
        ]
    );
    assert_in_order(
        &lowered.code("G"),
        &[
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1, 3);",
        ],
    );
    // The initializer is a body of its own, of the field's type, which
    // converts its value as inference records.
    let mut out = String::new();
    let init = lowered.mir_of(lowered.initializer("P", "Y"));
    write_mir(&mut out, &lowered.db, Some(lowered.file), init);
    assert_eq!(
        out,
        "\
fn UsersApi.P.Y() -> long {
    let _0: long;

    bb0: {
        _0 = 7; // 3:15
        return; // 3:15
    }
}
"
    );
}

#[test]
fn method_reads_fields_through_deref() {
    let lowered = lowered(
        "struct P {\n    X: int;\n    Y: int;\n    Sum(): int => X + Y;\n    \
         Both(): int => Sum() + this.X;\n}\nF(p: P): int => p.Sum();\n",
    );
    let dump = lowered.dump("Sum");
    assert!(
        dump.starts_with(
            "fn UsersApi.P.Sum(this: in P) -> int {\n    let _0: int;\n    let this: in P;\n"
        ),
        "{dump}"
    );
    assert_eq!(
        lowered.code("Sum"),
        ["_0 = copy (*this).X + copy (*this).Y;", "return;"]
    );
    // A method called inside another takes `this` on.
    assert_in_order(
        &lowered.code("Both"),
        &[
            "_2 = &in (*this);",
            "_3 = call UsersApi.P.Sum{fn UsersApi.P.Sum}(copy _2) -> bb1;",
            "_0 = copy _3 + copy (*this).X;",
        ],
    );
    // A call through a value borrows the receiver, its first argument.
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_2);",
            "_2 = &in (*p#0);",
            "_0 = call UsersApi.P.Sum{fn UsersApi.P.Sum}(copy _2) -> bb1;",
            "storage_dead(_2);",
            "return;",
        ]
    );
}

#[test]
fn mut_method_writes_through_ref() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    public mut Scale(k: int) { X *= k; }\n    \
         public move Take(): int => X;\n}\nF() {\n    var p = new P { X = 1 };\n    \
         p.Scale(2);\n    let n = p.Take();\n}\n",
    );
    let dump = lowered.dump("Scale");
    assert!(
        dump.starts_with("fn UsersApi.P.Scale(this: ref P, k#0: in int) -> () {"),
        "{dump}"
    );
    assert_eq!(
        lowered.code("Scale"),
        [
            "(*this).X = copy (*this).X * copy (*k#0);",
            "_0 = ();",
            "return;",
        ]
    );
    // A `move` method takes `this` by value.
    assert!(
        lowered
            .dump("Take")
            .starts_with("fn UsersApi.P.Take(this: P) -> int {"),
        "{}",
        lowered.dump("Take")
    );
    assert_eq!(lowered.code("Take"), ["_0 = copy this.X;", "return;"]);
    assert_in_order(
        &lowered.code("F"),
        &[
            "_5 = &ref p#0;",
            "call UsersApi.P.Scale{fn UsersApi.P.Scale}(copy _5, copy _4) -> bb1;",
            "n#1 = call UsersApi.P.Take{fn UsersApi.P.Take}(copy p#0) -> bb2;",
        ],
    );
}

#[test]
fn ref_argument_is_borrowed_ref() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n}\nBump(ref n: int) { n += 1; }\nF() {\n    \
         var x = 1;\n    Bump(ref x);\n    var p = new P { X = 1 };\n    Bump(ref p.X);\n}\n",
    );
    assert!(
        lowered
            .dump("Bump")
            .starts_with("fn UsersApi.Bump(n#0: ref int) -> () {"),
        "{}",
        lowered.dump("Bump")
    );
    assert_in_order(&lowered.code("Bump"), &["(*n#0) = copy (*n#0) + 1;"]);
    assert_in_order(
        &lowered.code("F"),
        &[
            "_3 = &ref x#0;",
            "call UsersApi.Bump{fn UsersApi.Bump}(copy _3) -> bb1;",
            "_4 = &ref p#1.X;",
            "call UsersApi.Bump{fn UsersApi.Bump}(copy _4) -> bb2;",
        ],
    );
}

#[test]
fn in_argument_is_borrowed_in() {
    let lowered = lowered(
        "Twice(x: int): int => x * 2;\nTake(move x: int): int => x;\nF(): int {\n    \
         let a = 3;\n    return Twice(a) + Take(a);\n}\n",
    );
    assert!(
        lowered
            .dump("Twice")
            .starts_with("fn UsersApi.Twice(x#0: in int) -> int {"),
        "{}",
        lowered.dump("Twice")
    );
    assert!(
        lowered
            .dump("Take")
            .starts_with("fn UsersApi.Take(x#0: int) -> int {"),
        "{}",
        lowered.dump("Take")
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_2 = &in a#0;",
            "_3 = call UsersApi.Twice{fn UsersApi.Twice}(copy _2) -> bb1;",
            "_4 = call UsersApi.Take{fn UsersApi.Take}(copy a#0) -> bb2;",
        ],
    );
}

#[test]
fn compound_assignment_on_field_evaluates_place_once() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n}\nG(): int => 1;\nF() {\n    \
         var p = new P { X = 1 };\n    p.X += G();\n    p.X++;\n}\n",
    );
    let code = lowered.code("F");
    assert_in_order(
        &code,
        &[
            "storage_live(_2);",
            "_2 = copy p#0.X;",
            "storage_live(_3);",
            "_3 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "p#0.X = copy _2 + copy _3;",
            "storage_dead(_3);",
            "storage_dead(_2);",
            "p#0.X = copy p#0.X + 1;",
        ],
    );
    let calls = code.iter().filter(|line| line.contains("call ")).count();
    assert_eq!(calls, 1, "{code:?}");
}

#[test]
fn a_member_index_or_method_of_a_diverging_value_diverges() {
    let lowered = lowered(
        "A(): int => Todo().Length;\nB(): int => Todo()[0];\nC() {\n    Todo().Foo();\n}\n\
         D() {\n    let x: int = Todo().X.Y;\n}\n",
    );
    for name in ["A", "B", "C"] {
        assert_eq!(
            lowered.code(name),
            ["call Std.Todo{fn Std.Todo}() -> !;"],
            "{name}"
        );
    }
    assert_eq!(
        lowered.code("D"),
        ["storage_live(x#0);", "call Std.Todo{fn Std.Todo}() -> !;"]
    );
}

#[test]
fn a_method_named_alone_takes_this() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    Plus(k: int): int => X + k;\n    \
         mut Add(k: int) { X += k; }\n    A(): int => Plus(G());\n    \
         mut B() { Add(G()); }\n}\nG(): int => 1;\n",
    );
    // An `in` receiver is borrowed after the arguments, which may change it.
    assert_in_order(
        &lowered.code("A"),
        &[
            "_2 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "_3 = &in _2;",
            "_4 = &in (*this);",
            "_0 = call UsersApi.P.Plus{fn UsersApi.P.Plus}(copy _4, copy _3) -> bb2;",
        ],
    );
    // A `ref` receiver is the place itself, borrowed after the arguments too.
    assert_in_order(
        &lowered.code("B"),
        &[
            "_2 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "_3 = &in _2;",
            "_4 = &ref (*this);",
            "call UsersApi.P.Add{fn UsersApi.P.Add}(copy _4, copy _3) -> bb2;",
        ],
    );
}

#[test]
fn a_method_call_evaluates_its_receiver_first_and_borrows_it_last() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    Show(k: int): int => X + k;\n    \
         mut Bump(): int { X += 1; return X; }\n    mut Run(): int => this.Show(Bump());\n}\n\
         Mk(): P => new P { X = 1 };\nG(): int => 2;\nF(): int => Mk().Show(G());\n",
    );
    // `Mk()` runs before `G()`, and its value is borrowed after it.
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = call UsersApi.Mk{fn UsersApi.Mk}() -> bb1;",
            "_2 = call UsersApi.G{fn UsersApi.G}() -> bb2;",
            "_3 = &in _2;",
            "_4 = &in _1;",
            "_0 = call UsersApi.P.Show{fn UsersApi.P.Show}(copy _4, copy _3) -> bb3;",
        ],
    );
    // `this` is borrowed after `Bump()` changes it, so `Show` sees the change.
    assert_in_order(
        &lowered.code("Run"),
        &[
            "_3 = call UsersApi.P.Bump{fn UsersApi.P.Bump}(copy _2) -> bb1;",
            "_4 = &in _3;",
            "_5 = &in (*this);",
            "_0 = call UsersApi.P.Show{fn UsersApi.P.Show}(copy _5, copy _4) -> bb2;",
        ],
    );
}

#[test]
fn a_move_receiver_is_a_value_taken_before_the_arguments() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    move Take(k: int): int => X + k;\n    \
         mut Bump(): int { X += 1; return X; }\n    mut Run(): int => Take(Bump());\n}\n\
         F(): int {\n    var p = new P { X = 1 };\n    return p.Take(p.Bump());\n}\n",
    );
    // `p` is copied before `Bump` changes it, so `Take` sees `X = 1`.
    assert_in_order(
        &lowered.code("F"),
        &[
            "_2 = copy p#0;",
            "_3 = &ref p#0;",
            "_4 = call UsersApi.P.Bump{fn UsersApi.P.Bump}(copy _3) -> bb1;",
            "_5 = &in _4;",
            "_0 = call UsersApi.P.Take{fn UsersApi.P.Take}(copy _2, copy _5) -> bb2;",
        ],
    );
    // `this` is copied before `Bump` too.
    assert_in_order(
        &lowered.code("Run"),
        &[
            "_2 = copy (*this);",
            "_3 = &ref (*this);",
            "_4 = call UsersApi.P.Bump{fn UsersApi.P.Bump}(copy _3) -> bb1;",
            "_5 = &in _4;",
            "_0 = call UsersApi.P.Take{fn UsersApi.P.Take}(copy _2, copy _5) -> bb2;",
        ],
    );
}

#[test]
fn a_field_of_a_field_and_of_a_value_are_places() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nstruct Q {\n    public Inner: P;\n    \
         Get(): int => Inner.X;\n}\nMake(): P => new P { X = 1 };\nF(): int => Make().X;\n\
         H(q: Q): int => q.Inner.X;\n",
    );
    assert_eq!(
        lowered.code("Get"),
        ["_0 = copy (*this).Inner.X;", "return;"]
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.Make{fn UsersApi.Make}() -> bb1;",
            "_0 = copy _1.X;",
            "storage_dead(_1);",
            "return;",
        ]
    );
    assert_eq!(lowered.code("H"), ["_0 = copy (*q#0).Inner.X;", "return;"]);
}

#[test]
fn fields_and_structs_without_effects_keep_earlier_places() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n    Two(a: int, b: int): int => a;\n    \
         M(k: int): int => Two(k, X);\n    N(k: int): int => Two(k, this.X);\n}\n\
         G(): int => 1;\nT(a: int, b: int): int => a;\nH(a: int, b: P): int => a;\n\
         K(x: int, p: P): int => T(x, p.X);\nL(x: int): int => H(x, new P { X = 1 });\n\
         W(x: int): int => H(x, new P { X = G() });\n",
    );
    for (name, borrowed) in [("K", "_3 = &in (*x#0);"), ("L", "_2 = &in (*x#0);")] {
        assert_in_order(&lowered.code(name), &[borrowed]);
    }
    for name in ["M", "N"] {
        let code = lowered.code(name);
        assert!(
            code.iter().any(|line| line == "_3 = &in (*k#0);"),
            "{name}: {code:?}"
        );
    }
    // A struct with a value that calls is evaluated after a copy of `x`.
    assert_in_order(&lowered.code("W"), &["_2 = copy (*x#0);", "_3 = &in _2;"]);
}

#[test]
fn a_getter_read_after_a_place_is_a_call_that_copies_it_first() {
    // The receiver `y` has no effects, but reading the getter calls it.
    let lowered = lowered(
        "extension (v: int) {\n    public Doubled: int => v * 2;\n}\n\
         F(x: int, y: int): int => x + y.Doubled;\n",
    );
    let code = lowered.code("F");
    let copied = code
        .iter()
        .position(|line| line.ends_with("= copy (*x#0);"))
        .unwrap_or_else(|| panic!("`x` is not copied first in {code:#?}"));
    let called = code
        .iter()
        .position(|line| line.contains("Doubled"))
        .unwrap_or_else(|| panic!("no getter call in {code:#?}"));
    assert!(copied < called, "{code:#?}");
}

#[test]
fn a_step_of_a_field_whose_value_is_used_keeps_the_old_value() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n}\nF(): int {\n    var p = new P { X = 1 };\n    \
         let old = p.X++;\n    return old;\n}\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_3 = copy p#0.X;",
            "p#0.X = copy p#0.X + 1;",
            "old#1 = copy _3;",
        ],
    );
}

#[test]
fn fields_are_numbered_among_the_instance_fields() {
    // A constant and a static field belong to the type: a value holds `X`
    // and `Y` only, as fields 0 and 1.
    let lowered = lowered(
        "struct P {\n    public const K: int = 1;\n    public X: int;\n    \
         public static S: int = 2;\n    public Y: int = 3;\n}\n\
         F(): P => new P { X = 1 };\nG(p: P): int => p.Y;\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1);",
            "storage_dead(_1);",
            "return;",
        ]
    );
    let TerminatorKind::Call { callee, .. } = &lowered.mir("F").bodies[0].blocks[0].terminator.kind
    else {
        panic!("a call");
    };
    assert_eq!(*callee, Callee::Initializer(lowered.item("P"), 1));
    let g = &lowered.mir("G").bodies[0];
    let projections: Vec<&[Projection]> = g
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(_, Rvalue::Use(Operand::Copy(place))) => {
                Some(place.projections.as_slice())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        projections,
        [&[Projection::Deref, Projection::Field(1)][..]]
    );
}

#[test]
fn an_initializer_that_uses_an_instance_member_stops_in_the_front_end() {
    let db = TestDb::new();
    let project = app(
        &db,
        &[(
            "src/Program.mr",
            "struct P {\n    public X: int = 1;\n    public Y: int = X;\n}\n\
             F(): P => new P();\n",
        )],
    );
    assert_eq!(codes(diagnostics(&db, project)), ["MR0152"]);
}

#[test]
fn a_nested_type_that_uses_the_type_around_it_stops_in_the_front_end() {
    let db = TestDb::new();
    let project = app(
        &db,
        &[(
            "src/Program.mr",
            "struct P {\n    public X: int;\n    struct In {\n        R(): int => X;\n    }\n}\n",
        )],
    );
    assert_eq!(codes(diagnostics(&db, project)), ["MR0149"]);
}

#[test]
fn new_with_empty_parentheses_on_a_struct_without_a_constructor_is_memberwise() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n    public Y: int = 2;\n}\n\
         F(): P => new P() { X = 1 };\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1);",
        ],
    );
}

#[test]
fn new_with_empty_parentheses_calls_a_declared_constructor() {
    let text = "struct P {\n    public mut X: int;\n    public P() { X = 1; }\n}\n\
                F(): P => new P();\nG(): P => new P() { X = 3 };\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: a constructor call is not lowered until M2.1"
    );
    let lowered = lowered(text);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    assert!(
        dump.contains(
            "// UsersApi.F: not lowered until M2.1\n\n// UsersApi.G: not lowered until M2.1\n"
        ),
        "{dump}"
    );
}

#[test]
fn target_typed_new_of_a_struct_lowers_like_new_with_the_type() {
    // Memberwise creation lowers, and a constructor call comes later.
    let lowered = lowered(
        "struct P {\n    public X: int;\n    public Y: int = 2;\n}\n\
         F(): P => new { X = 1 };\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1);",
        ],
    );
    let text = "struct P {\n    public mut X: int;\n    public P() { X = 1; }\n}\n\
                F(): P => new() { X = 3 };\nG(): P {\n    let p: P = new();\n    return p;\n}\n";
    for name in ["F", "G"] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: a constructor call is not lowered until M2.1"
            )
        );
    }
}

#[test]
fn target_typed_new_as_an_argument_takes_the_parameter_type() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nTake(p: P): int => p.X;\n\
         F(): int => Take(new { X = 2 });\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = UsersApi.P{struct UsersApi.P}(2);",
            "_2 = &in _1;",
            "_0 = call UsersApi.Take{fn UsersApi.Take}(copy _2) -> bb1;",
        ],
    );
}

#[test]
fn target_typed_new_takes_the_parameter_type_that_the_overloads_share() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nTake(p: P, n: int): int => p.X + n;\n\
         Take(p: P, s: string): int => p.X;\nF(): int => Take(new { X = 2 }, 1);\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = UsersApi.P{struct UsersApi.P}(2);",
            "_2 = &in _1;",
            "_0 = call UsersApi.Take{fn UsersApi.Take}(copy _2, copy _4) -> bb1;",
        ],
    );
}

#[test]
fn target_typed_new_takes_the_type_of_the_overload_the_other_arguments_allow() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nstruct Q {\n    public Y: int;\n}\n\
         Take(p: P, n: int): int => p.X + n;\nTake(q: Q, s: string): int => q.Y;\n\
         F(): int => Take(new { X = 2 }, 1);\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = UsersApi.P{struct UsersApi.P}(2);",
            "_0 = call UsersApi.Take{fn UsersApi.Take}(copy _2, copy _4) -> bb1;",
        ],
    );
}

#[test]
fn an_initializer_of_plain_values_lowers() {
    let lowered = lowered(
        "struct P {\n    Z: int;\n    public Y: int = 2 + 3;\n}\n\
         F(): P => new P { Z = 1 };\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &["_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;"],
    );
    let init = lowered.mir_of(lowered.initializer("P", "Y"));
    assert_eq!(init.bodies.len(), 1);
}

#[test]
fn an_equals_that_is_not_the_equality_of_its_struct_leaves_a_comparison_lowered() {
    for equals in [
        "public Equals(x: int): bool => X == x;",
        "public Equals(in other: int): bool => X == other;",
    ] {
        let lowered = lowered(&format!(
            "struct P {{\n    public X: int;\n    {equals}\n}}\nF(p: P, q: P): bool => p == q;\n"
        ));
        lowered.mir("F");
    }
}

#[test]
fn a_static_method_of_a_generic_struct_is_lowered() {
    let lowered = lowered("struct B<T> {\n    static F(): int => 1;\n}\n");
    assert_eq!(lowered.bodies("F"), ["UsersApi.B.F"]);
}

#[test]
fn the_fields_of_a_long_chain_of_structs_are_looked_into() {
    // Long enough to overflow the stack of a walk that recurses into
    // each field.
    const CHAIN: usize = 2_000;
    let chain: String = (0..CHAIN)
        .map(|n| format!("struct S{n} {{\n    public x: S{};\n}}\n", n + 1))
        .collect();
    let text = format!("{chain}struct S{CHAIN} {{\n    public c: int?;\n}}\nF(s: S0): int => 1;\n");
    assert_eq!(
        later_error(&text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: a signature with an option type is not lowered until M3.5"
    );
}

#[test]
fn a_field_of_a_field_of_this_is_one_place() {
    let lowered = lowered(
        "struct In {\n    public V: int;\n}\n\
         struct Out {\n    public Q: In;\n    M(): int => Q.V;\n}\n",
    );
    assert_eq!(lowered.code("M"), ["_0 = copy (*this).Q.V;", "return;"]);
}

#[test]
fn getters_and_type_members_between_fields_take_no_place() {
    // A getter first, one between two fields, a `static` field, a `static`
    // getter and a constant mixed in: only `X`, `Y` and `Z` are stored, in
    // that order.
    let lowered = lowered(
        "struct P {\n    public Get: int => 0;\n    public X: int;\n    public Two: int => X * 2;\n    \
         public static S: int = 4;\n    public static T: int => 6;\n    public Y: int = 5;\n    \
         public const C: int = 1;\n    public Z: int;\n}\n\
         F(): P => new P { Z = 3, X = 1 };\nR(p: P): int => p.X + p.Z + p.Y;\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1, 3);",
            "storage_dead(_1);",
            "return;",
        ]
    );
    assert_in_order(
        &lowered.code("R"),
        &[
            "_2 = copy (*p#0).X + copy (*p#0).Z;",
            "_0 = copy _2 + copy (*p#0).Y;",
        ],
    );
}
