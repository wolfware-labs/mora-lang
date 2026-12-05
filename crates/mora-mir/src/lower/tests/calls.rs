//! Lowering of calls: arguments, defaults, overloads and calls that do not return.

use super::*;

#[test]
fn a_diverging_call_does_not_return() {
    let lowered = lowered("F(): int {\n    Todo();\n}\n");
    assert_eq!(
        lowered.code("F"),
        ["call Std.Todo{fn Std.Todo}() -> !;"],
        "{}",
        lowered.dump("F")
    );
}

#[test]
fn a_call_of_a_no_return_import_ends_its_block() {
    let lowered = lowered_with_std(
        "@NoReturn @Import(Lib = \"mora_rt\", Name = \"stop\")\npublic extern Stop(code: int);\n",
        "F(): int {\n    Stop(3);\n    let x = 1;\n}\n",
    );
    // The call has no block to go on in, and the code after it, which
    // nothing reaches, is gone with its local.
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = 3;",
            "storage_live(_2);",
            "_2 = &in _1;",
            "call Std.Stop{fn Std.Stop}(copy _2) -> !;"
        ],
        "{}",
        lowered.dump("F")
    );
    assert!(!lowered.dump("F").contains("x#"), "{}", lowered.dump("F"));
}

#[test]
fn a_read_of_a_getter_marked_no_return_goes_on_after_it() {
    // `@NoReturn` is for functions (§6.11): the read of an extension
    // getter is a call that returns, and the code after it is lowered, as
    // is a constant's. A type's getter is not lowered until M2.1.
    let lowered = lowered_with_std(
        "public extension (v: int) {\n    @NoReturn public G: int => v;\n}\n\
         @NoReturn public const C: int = 3;\n",
        "F(i: int): int {\n    let g = i.G;\n    return g + C;\n}\n",
    );
    let code = lowered.code("F");
    assert!(
        !code.iter().any(|line| line.ends_with("-> !;")),
        "{}",
        lowered.dump("F")
    );
    assert_eq!(
        code.last().map(String::as_str),
        Some("return;"),
        "{}",
        lowered.dump("F")
    );
}

#[test]
fn a_call_of_a_no_return_extension_method_ends_its_block() {
    let lowered = lowered_with_std(
        "public extension (v: int) {\n    @NoReturn public Fail(): int => v;\n}\n",
        "F(i: int): int {\n    i.Fail();\n    let x = 1;\n}\n",
    );
    let code = lowered.code("F");
    assert!(
        code.last().is_some_and(|last| last.ends_with("-> !;")),
        "{}",
        lowered.dump("F")
    );
    assert!(!lowered.dump("F").contains("x#"), "{}", lowered.dump("F"));
}

#[test]
fn a_call_of_a_no_return_local_function_ends_its_block() {
    // The standard library alone may write `@NoReturn`.
    let db = TestDb::new();
    let std = db.std_project(&[(
        "src/Program.mr",
        "public F(): int {\n    @NoReturn G() {}\n    G();\n    let x = 1;\n}\n",
    )]);
    let lowered = in_project(db, std);
    // `F` ends at the call, and `G`, its local function, follows it.
    assert_eq!(
        lowered.code("F"),
        ["call Std.F.G() -> !;", "_0 = ();", "return;"],
        "{}",
        lowered.dump("F")
    );
    assert!(!lowered.dump("F").contains("x#"), "{}", lowered.dump("F"));
}

#[test]
fn calls_pass_in_arguments_as_borrows() {
    let lowered =
        lowered("Add(a: int, b: int): int => a + b;\nlet x = 1;\nlet r = Add(x, 2);\nAdd(r, r);\n");
    assert_eq!(
        lowered.code("top-level"),
        [
            "storage_live(x#0);",
            "x#0 = 1;",
            "storage_live(r#1);",
            "storage_live(_3);",
            "_3 = &in x#0;",
            "storage_live(_4);",
            "_4 = 2;",
            "storage_live(_5);",
            "_5 = &in _4;",
            "r#1 = call UsersApi.Add{fn UsersApi.Add}(copy _3, copy _5) -> bb1;",
            "storage_dead(_5);",
            "storage_dead(_4);",
            "storage_dead(_3);",
            "storage_live(_6);",
            "_6 = &in r#1;",
            "storage_live(_7);",
            "_7 = &in r#1;",
            "call UsersApi.Add{fn UsersApi.Add}(copy _6, copy _7) -> bb2;",
            "storage_dead(_7);",
            "storage_dead(_6);",
            "_0 = ();",
            "storage_dead(r#1);",
            "storage_dead(x#0);",
            "return;",
        ]
    );
}

#[test]
fn an_in_parameter_is_passed_on_as_a_borrow_of_its_value() {
    let lowered = lowered("Id(n: int): int => n;\nTwice(n: int): int => Id(n) + Id(n + 1);\n");
    assert_in_order(
        &lowered.code("Twice"),
        &[
            "_2 = &in (*n#0);",
            "_3 = call UsersApi.Id{fn UsersApi.Id}(copy _2) -> bb1;",
            "_4 = copy (*n#0) + 1;",
            "_5 = &in _4;",
            "_6 = call UsersApi.Id{fn UsersApi.Id}(copy _5) -> bb2;",
            "_0 = copy _3 + copy _6;",
            "return;",
        ],
    );
}

#[test]
fn ref_and_move_arguments_follow_their_modes() {
    let lowered = lowered(
        "Bump(ref x: int) {\n    x += 1;\n    x = x * 2;\n}\nTake(move s: string) {}\n\
         var n = 1;\nBump(ref n);\nlet s = \"a\";\nTake(s);\nTake(\"b\");\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_3 = &ref n#0;",
            "call UsersApi.Bump{fn UsersApi.Bump}(copy _3) -> bb1;",
            "call UsersApi.Take{fn UsersApi.Take}(copy s#1) -> bb2;",
            "call UsersApi.Take{fn UsersApi.Take}(\"b\") -> bb3;",
        ],
    );
    assert!(
        lowered
            .dump("Bump")
            .starts_with("fn UsersApi.Bump(x#0: ref int) -> () {\n"),
        "{}",
        lowered.dump("Bump")
    );
    assert_in_order(
        &lowered.code("Bump"),
        &["(*x#0) = copy (*x#0) + 1;", "(*x#0) = copy (*x#0) * 2;"],
    );
    assert!(
        lowered
            .dump("Take")
            .starts_with("fn UsersApi.Take(s#0: string) -> () {\n"),
        "{}",
        lowered.dump("Take")
    );
}

#[test]
fn an_argument_is_converted_to_its_parameter() {
    let lowered = lowered("Wide(v: long, move w: long) {}\nlet b: byte = 1;\nWide(b, b);\n");
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_2 = (implicit long)copy b#0;",
            "_3 = &in _2;",
            "_4 = (implicit long)copy b#0;",
            "call UsersApi.Wide{fn UsersApi.Wide}(copy _3, copy _4) -> bb1;",
        ],
    );
}

#[test]
fn an_argument_before_one_with_effects_is_copied_first() {
    let lowered = lowered(
        "Pair(a: int, move b: int) {}\nvar x = 1;\nPair(x, x++);\nPair(x, x);\nPair(1, ++x);\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_2 = copy x#0;",
            "_3 = &in _2;",
            "_4 = copy x#0;",
            "x#0 = copy x#0 + 1;",
            "call UsersApi.Pair{fn UsersApi.Pair}(copy _3, copy _4) -> bb1;",
            "_5 = &in x#0;",
            "call UsersApi.Pair{fn UsersApi.Pair}(copy _5, copy x#0) -> bb2;",
            "_6 = 1;",
            "_7 = &in _6;",
            "x#0 = copy x#0 + 1;",
            "call UsersApi.Pair{fn UsersApi.Pair}(copy _7, copy x#0) -> bb3;",
        ],
    );
}

#[test]
fn named_arguments_run_in_written_order_and_pass_in_parameter_order() {
    let lowered = lowered(
        "Pair(move a: int, move b: int) {}\nOne(): int => 1;\nTwo(): int => 2;\nPair(b: Two(), a: One());\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_1 = call UsersApi.Two{fn UsersApi.Two}() -> bb1;",
            "_2 = call UsersApi.One{fn UsersApi.One}() -> bb2;",
            "call UsersApi.Pair{fn UsersApi.Pair}(copy _2, copy _1) -> bb3;",
        ],
    );
}

#[test]
fn an_omitted_argument_takes_its_constant_default() {
    let lowered = lowered(
        "O(move a: int, move b: int = 2, move c: int = 1 + 2, move d: int = -1, move e: long = 4u, f: string = \"x\") {}\n\
         O(1);\nO(1, e: 5, b: 0);\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_1 = (implicit long)4;",
            "_2 = \"x\";",
            "_3 = &in _2;",
            "call UsersApi.O{fn UsersApi.O}(1, 2, 3, -1, copy _1, copy _3) -> bb1;",
            "_4 = \"x\";",
            "_5 = &in _4;",
            "call UsersApi.O{fn UsersApi.O}(1, 0, 3, -1, 5, copy _5) -> bb2;",
        ],
    );
}

#[test]
fn an_omitted_default_is_evaluated() {
    let text = "const Two: int = 2;\nO(move a: long = Two * 3) {}\n\
                struct P {\n    public X: int;\n    public M(move a: int = Two + 1) {}\n}\n\
                G(p: P) {\n    p.M();\n}\n\
                H() {\n    L(move a: int = Two * 5) {}\n    L();\n}\n\
                K(p: P) {\n    O(1);\n    p.M(a: 2);\n}\nO();\n";
    let lowered = lowered(text);
    assert_in_order(
        &lowered.code("top-level"),
        &["call UsersApi.O{fn UsersApi.O}(6) -> bb1;"],
    );
    // The value is passed as the type of the parameter.
    let args: Vec<&Operand> = lowered.mir("top-level").bodies[0]
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call { args, .. } => Some(args),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        args,
        [&Operand::Const(Const::Int(6, mora_hir::Primitive::Long))]
    );
    let g = lowered.code("G");
    assert!(g.iter().any(|line| line.contains(", 3) -> bb")), "{g:#?}");
    // A local function's default is evaluated as well.
    let h = lowered.code("H");
    assert!(h.iter().any(|line| line.contains("(10) -> bb")), "{h:#?}");
    // A call that passes every argument passes them.
    assert_in_order(
        &lowered.code("K"),
        &["call UsersApi.O{fn UsersApi.O}(1) -> bb1;"],
    );
}

#[test]
fn a_default_waiting_for_its_milestone_defers_only_callers_that_omit_it() {
    let text = "O(a: int = default) {}\nF() {\n    O();\n}\nG() {\n    O(1);\n}\n\
                H() {\n    L(a: int = default) {}\n    L();\n}\n\
                I() {\n    A(move a: int = 1) {}\n    B(move a: int = default) {}\n    B();\n}\n\
                J() {\n    A(move a: int = default) {}\n    B(move a: int = 1) {}\n    B();\n}\n";
    let what = "a call that leaves out a default that needs evaluation is not lowered until M3.12";
    for name in ["F", "H", "I"] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
    let lowered = lowered(text);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    for owner in ["UsersApi.F", "UsersApi.H", "UsersApi.I"] {
        let line = format!("// {owner}: not lowered until M3.12\n");
        assert!(dump.contains(&line), "{line}{dump}");
    }
    let g = lowered.code("G");
    assert!(
        g.iter()
            .any(|line| line.starts_with("call UsersApi.O{fn UsersApi.O}(")),
        "{g:#?}"
    );
    // A local function's own defaults decide, not those of another one:
    // `B()` in `J` takes a literal, so `J` waits only for the default of
    // `A`, a `default` written in its body, and not as a call does.
    assert_eq!(
        later_error(text, |l| l.owner("J")),
        "internal error lowering UsersApi.J: `default` is not lowered until M3.12"
    );
}

#[test]
fn a_call_of_a_unit_function_can_be_stored() {
    let lowered = lowered("Nothing() {}\nlet u = Nothing();\n");
    assert_in_order(
        &lowered.code("top-level"),
        &["u#0 = call UsersApi.Nothing{fn UsersApi.Nothing}() -> bb1;"],
    );
}

#[test]
fn a_call_reads_the_body_of_its_callee_only_for_a_default() {
    use salsa::Setter;

    let mut db = TestDb::isolated();
    let callee = |n: u32| format!("G(x: int, y: int = 2): int => x + {n};\n");
    let project = app(
        &db,
        &[
            (
                "src/Program.mr",
                "F(): int => G(1, 2);\nH(): int => G(1);\n",
            ),
            ("src/Other.mr", &callee(1)),
        ],
    );
    let (f, h, file) = {
        let lowered = in_project(db.clone(), project);
        (lowered.owner("F"), lowered.owner("H"), lowered.file)
    };
    let other = file_named(&db, project, "src/Other.mr");
    mir(&db, project, file, f);
    mir(&db, project, file, h);
    db.take_executed();
    other.set_text(&mut db).to(source_text(callee(12345)));
    mir(&db, project, file, f);
    mir(&db, project, file, h);
    let lowered: Vec<String> = db
        .take_executed()
        .into_iter()
        .filter(|key| key.starts_with("mir("))
        .collect();
    // An edit inside `G` lowers again only the caller that reads its
    // default value.
    assert_eq!(lowered.len(), 1, "{lowered:?}");
}

#[test]
fn an_argument_left_without_a_type_leaves_the_call_to_statics() {
    // A call through a value with a static overload checks its arguments
    // when statics do (D-152): an argument that holds a `new` without a
    // type, a lambda or a collection, at any depth, has no type until then,
    // and the body waits for statics instead of reaching lowering.
    let head = "struct Q {\n    public Y: int;\n}\n\
                struct P {\n    public X: int;\n    \
                public static S3(q: Q): int => 1;\n    public S3(x: int): int => X;\n    \
                public static S4(x: int): int => 1;\n    public S4(q: Q): int => X;\n    \
                public static S6(x: int): int => 1;\n    public S6(t: (Q, int)): int => X;\n    \
                public static S7(x: int): int => 1;\n    public S7(a: int, q: Q): int => X;\n}\n\
                One(): int => 1;\n";
    let calls = [
        // A `new` in a conditional, in an assignment, beside a typed
        // argument and in a tuple.
        "p.S4(b ? new { Y = 1 } : q);",
        "p.S4(b ? new { Y = 1 } : new { Y = 2 });",
        "p.S3(b ? new { Y = 1 } : new { Y = 2 });",
        "p.S4(b ? (b ? new { Y = 1 } : q) : q);",
        "var s = 0;\n    s = p.S4(b ? new { Y = 1 } : q);",
        "p.S7(1, b ? new { Y = 1 } : q);",
        "p.S7(One(), b ? q : new { Y = 1 });",
        "p.S6((new { Y = 1 }, 1));",
        // Depth 0, 1 and 2, in parentheses, a tuple and a conditional.
        "p.S4(new { Y = 1 });",
        "p.S4((new { Y = 1 }));",
        "p.S4((b ? (new { Y = 1 }) : q));",
        "p.S6(((b ? new { Y = 1 } : q), 1));",
        "p.S6((b ? (new { Y = 1 }, 1) : (q, 1)));",
        // A lambda and a collection in a conditional.
        "p.S4(b ? () => 1 : q);",
        "p.S4(b ? [1] : q);",
    ];
    for (n, call) in calls.iter().enumerate() {
        let text = format!("{head}F(p: P, q: Q, b: bool) {{\n    {call}\n}}\n");
        let lowered = lowered(&text);
        assert_eq!(
            lowered.internal_error("F"),
            "internal error lowering UsersApi.F: a static member named through a value is not lowered until M3.13",
            "{n}: {call}"
        );
    }
}

#[test]
fn a_call_a_static_overload_may_take_through_a_type_not_known_yet_waits_for_statics() {
    // A call through a value whose method has a static overload, with an
    // argument or the parameter it goes to of a type not known yet, may be
    // the static one's (D-137, D-152): inference leaves it uncalled, and
    // the body waits for statics instead of calling an instance method.
    let one = "public M(a: int, b: int): int => b;\n    \
               public static M(a: string, b: int): string => a;";
    let options = "public M(a: int?, b: int): int => b;\n    \
                   public M(a: string?, b: int): int => b;\n    \
                   public static M(a: string, b: int): string => a;";
    let two = "public K(x: int, y: string): int => x;\n    \
               public K(x: int, y: bool): int => x;\n    \
               public static K(x: string, y: string): string => x;";
    for (methods, call) in [
        // An argument of a type not known yet, to one instance method.
        (one, "s.M(Ok(1), 1)"),
        // Every argument known, both instance overloads taking the first
        // through an option parameter.
        (options, "s.M(1, 1)"),
        // One instance overload left by the known argument, the other
        // argument of a type not known yet.
        (two, "s.K(Ok(1), \"a\")"),
    ] {
        let text = format!(
            "struct S {{\n    public X: int;\n    {methods}\n}}\n\
             F(s: S) {{\n    let p = {call};\n}}\n"
        );
        assert_eq!(
            later_error(&text, |l| l.owner("F")),
            "internal error lowering UsersApi.F: a static member named through a value is not lowered until M3.13",
            "{call}"
        );
    }
}

#[test]
fn a_call_with_every_type_known_calls_the_instance_method_beside_a_static_one() {
    // The first declaration of the name is the instance method the call
    // takes: `M(a: int, b: int)` and `K(x: int, y: string)`.
    for (methods, call, name) in [
        (
            "public M(a: int, b: int): int => b;\n    \
             public static M(a: string, b: int): string => a;",
            "s.M(1, 1)",
            "M",
        ),
        (
            "public K(x: int, y: string): int => x;\n    \
             public K(x: int, y: bool): int => x;\n    \
             public static K(x: string, y: string): string => x;",
            "s.K(1, \"a\")",
            "K",
        ),
    ] {
        let text = format!(
            "struct S {{\n    public X: int;\n    {methods}\n}}\n\
             F(s: S) {{\n    let p = {call};\n}}\n"
        );
        let lowered = lowered(&text);
        let callees: Vec<&Callee> = lowered.mir("F").bodies[0]
            .blocks
            .iter()
            .filter_map(|block| match &block.terminator.kind {
                TerminatorKind::Call { callee, .. } => Some(callee),
                _ => None,
            })
            .collect();
        assert_eq!(callees, [&Callee::Item(lowered.item(name))], "{call}");
        // The receiver is the call's first argument.
        assert_in_order(&lowered.code("F"), &["_7 = &in (*s#0);"]);
    }
}

#[test]
fn an_instance_overload_with_a_static_sibling_is_lowered() {
    // The call names what inference resolved it to, whatever overloads
    // share its name; a call it leaves to statics comes with them.
    for (methods, call) in [
        (
            "public static S2(x: int): int => 1;\n    public S2(): int => X;",
            "s.S2()",
        ),
        (
            "public static S2(): int => 1;\n    public S2(x: int): int => X;",
            "s.S2(1)",
        ),
    ] {
        let text = format!(
            "struct S {{\n    public X: int;\n    {methods}\n}}\nH(s: S): int => {call};\n\
             G(s: S): int => s.S2(1, 2);\n"
        );
        assert!(!lowered(&text).code("H").is_empty(), "{call}");
        assert_eq!(
            later_error(&text, |l| l.owner("G")),
            "internal error lowering UsersApi.G: a static member named through a value is not lowered until M3.13"
        );
    }
}

#[test]
fn a_call_that_leaves_out_a_failing_default_is_an_internal_error() {
    // Constant evaluation reports the error, which stops the build before
    // the caller is lowered; the caller waits for no milestone.
    let lowered = lowered("O(move a: int = 1 / 0) {}\nF() {\n    O();\n}\n");
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: a left out default value without a value: \
         `O()` at 3:5"
    );
}

#[test]
fn a_ref_argument_or_a_mut_receiver_that_is_a_place_is_lowered() {
    // A local, a field of one, and a parenthesized local are places. In a
    // `mut` method, so are a field named alone, `this`, a field of `this`
    // and a field of that: `Bump(ref X)`, `Inc()`, `Bump(ref this.X)`,
    // `this.Inc()` and `this.In.Inc()`.
    let lowered = lowered(
        "struct I {\n    public mut N: int;\n    public mut Inc() { N += 1; }\n}\n\
         struct P {\n    public mut X: int;\n    public mut In: I;\n    \
         public mut Inc() { X += 1; }\n    \
         public mut Twice() {\n        Bump(ref X);\n        Inc();\n        \
         Bump(ref this.X);\n        this.Inc();\n        this.In.Inc();\n    }\n}\n\
         Bump(ref x: int) {}\nF() {\n    var n = 1;\n    \
         var p = new P { X = 1, In = new I { N = 0 } };\n    \
         Bump(ref n);\n    Bump(ref (n));\n    Bump(ref p.X);\n    p.Inc();\n}\n",
    );
    assert_eq!(lowered.bodies("F"), ["UsersApi.F"]);
    assert_eq!(lowered.bodies("Twice"), ["UsersApi.P.Twice"]);
}
