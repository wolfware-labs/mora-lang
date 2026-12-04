//! Lowering of extension members and their calls.

use super::*;

#[test]
fn an_extension_call_passes_the_receiver_first() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n}\n\
         extension (v: int) {\n    public Plus(k: int): int => v + k;\n}\n\
         extension (ref p: P) {\n    public Bump(by: int = 1) { p.X += by; }\n}\n\
         G(): int => 2;\nF(x: int): int => x.Plus(G());\n\
         H() {\n    var p = new P { X = 1 };\n    p.Bump();\n}\n",
    );
    // The member's body takes the receiver as its first parameter, by the
    // block's mode.
    let plus = lowered.mir_of(BodyOwner::Extension(0, 1));
    let mut dump = String::new();
    write_mir(&mut dump, &lowered.db, Some(lowered.file), plus);
    assert!(
        dump.starts_with("fn UsersApi.extension(int).Plus(v#0: in int, k#1: in int) -> int {"),
        "{dump}"
    );
    assert_eq!(code(&dump), ["_0 = copy (*v#0) + copy (*k#1);", "return;"]);
    // The receiver is evaluated first and borrowed after the arguments,
    // as a method's is.
    assert_in_order(
        &lowered.code("F"),
        &[
            "_2 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "_3 = &in _2;",
            "_4 = &in (*x#0);",
            "_0 = call UsersApi.extension(int).Plus{extension UsersApi.extension(int).Plus}\
             (copy _4, copy _3) -> bb2;",
        ],
    );
    // A `ref` receiver is the place itself; a left out argument is its
    // default value.
    let code = lowered.code("H");
    assert!(
        code.iter().any(|line| line.starts_with(
            "call UsersApi.extension(P).Bump{extension UsersApi.extension(P).Bump}(copy "
        )),
        "{code:?}"
    );
    assert!(
        code.iter().any(|line| line.ends_with("= &ref p#0;")),
        "{code:?}"
    );
}

#[test]
fn an_extension_getter_read_is_a_call() {
    let lowered = lowered(
        "extension (s: string) {\n    public Size: int => 3;\n}\n\
         extension (v: int) {\n    public Doubled: int => v * 2;\n}\n\
         F(x: int): int => x.Doubled;\nG(): int => \"ab\".Size + 1;\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_2);",
            "_2 = &in (*x#0);",
            "_0 = call UsersApi.extension(int).Doubled{extension UsersApi.extension(int).Doubled}\
             (copy _2) -> bb1;",
            "storage_dead(_2);",
            "return;",
        ]
    );
    // A literal receiver is stored first, then borrowed.
    assert_in_order(
        &lowered.code("G"),
        &[
            "_1 = \"ab\";",
            "_2 = &in _1;",
            "_3 = call UsersApi.extension(string).Size{extension UsersApi.extension(string).Size}\
             (copy _2) -> bb1;",
            "_0 = copy _3 + 1;",
        ],
    );
    let size = lowered.mir_of(BodyOwner::Extension(0, 1));
    let mut dump = String::new();
    write_mir(&mut dump, &lowered.db, Some(lowered.file), size);
    assert!(
        dump.starts_with("fn UsersApi.extension(string).Size(s#0: in string) -> int {"),
        "{dump}"
    );
}

#[test]
fn the_validator_checks_an_extension_call_against_its_member() {
    let lowered = lowered(
        "extension (v: int) {\n    public Plus(k: int): int => v + k;\n}\n\
         F(x: int): int => x.Plus(1);\n",
    );
    let mut mir = lowered.mir("F").clone();
    let call = mir.bodies[0]
        .blocks
        .iter_mut()
        .find_map(|block| match &mut block.terminator.kind {
            TerminatorKind::Call { args, .. } => Some(args),
            _ => None,
        })
        .expect("the call");
    // The receiver comes first: without it the argument is the receiver's
    // borrow of `int`, and one is missing.
    call.remove(0);
    let problems = validate(&lowered.db, &mir).expect_err("a missing argument");
    assert!(
        problems
            .iter()
            .any(|problem| problem.ends_with("call passes 1 arguments but the callee takes 2")),
        "{problems:?}"
    );
}

#[test]
fn an_extension_call_waits_as_a_method_call_does() {
    // A `ref` receiver needs a place, as a `mut` method's does, and an
    // argument that converts to an option type waits for options.
    let text = "struct P {\n    public mut X: int;\n}\nMkP(): P => new P { X = 1 };\n\
                extension (ref p: P) {\n    public Shift() { p.X += 1; }\n    \
                public G: int => p.X;\n}\n\
                extension (v: int) {\n    public Opt(x: int?): int => 1;\n}\n\
                A() {\n    MkP().Shift();\n}\nB(): int => MkP().G;\nC(): int => 1.Opt(2);\n\
                D() {\n    var p = MkP();\n    p.Shift();\n    let g = p.G;\n}\n";
    let not_a_place = "an extension member with a `ref` receiver called on a value that is \
                       not a place is not lowered until M2.4";
    for (name, what) in [
        ("A", not_a_place),
        ("B", not_a_place),
        (
            "C",
            "a conversion to an option type is not lowered until M3.5",
        ),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
    // What a getter gives is a value, never a place: a `ref` argument,
    // a `ref` receiver or the receiver of a `mut` method waits for the
    // parameter modes, which report it.
    let getters = "public struct P {\n    public mut X: int;\n    public mut Bump() { X += 1; }\n}\n\
                   extension (p: P) {\n    public G: P => p;\n}\n\
                   extension (ref p: P) {\n    public Shift() { p.X += 1; }\n}\n\
                   F(ref x: int) {}\n\
                   R(p: P) {\n    F(ref p.G.X);\n}\nS(p: P) {\n    p.G.Shift();\n}\n\
                   M(p: P) {\n    p.G.Bump();\n}\n";
    for (name, what) in [
        (
            "R",
            "a `ref` argument that is not a place is not lowered until M2.4",
        ),
        ("S", not_a_place),
        (
            "M",
            "a `mut` method called on a value that is not a place is not lowered until M2.4",
        ),
    ] {
        assert_eq!(
            later_error(getters, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
    // On a place, both lower.
    let code = lowered(text).code("D");
    let calls = code
        .iter()
        .filter(|line| line.contains("{extension UsersApi.extension(P)."))
        .count();
    assert_eq!(calls, 2, "{code:?}");
}

#[test]
fn a_getter_changed_as_a_place_is_reported_before_lowering() {
    // An extension getter is not a place (§7.11, D-155): the front end
    // reports it, so no body that changes one reaches lowering.
    for change in ["p.G = 2;", "p.G++;", "p.G += 1;"] {
        let text = format!(
            "struct P {{\n    public mut X: int;\n}}\n\
             extension (p: P) {{\n    public G: int => p.X;\n}}\n\
             H() {{\n    var p = new P {{ X = 1 }};\n    {change}\n}}\n"
        );
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text.as_str())]);
        assert_eq!(codes(diagnostics(&db, project)), ["MR0186"], "{change}");
    }
}

#[test]
fn an_extension_member_lowers_whatever_its_receiver() {
    // A block of a tuple lowers with its uses; one of an array waits for
    // the array type.
    let text = "extension (p: (int, int)) {\n    public Sum(): int => 0;\n    \
                public Max: int => 0;\n}\n\
                extension (xs: int[]) {\n    public First(): int => 0;\n}\n\
                C(): int => (1, 2).Sum();\nG(): int => (1, 2).Max;\n\
                D(xs: int[]): int => xs.First();\n";
    let lowered = lowered(text);
    assert!(
        lowered.code("C").iter().any(|line| line.contains(
            "call UsersApi.extension((int, int)).Sum{extension UsersApi.extension((int, int)).Sum}"
        )),
        "{:?}",
        lowered.code("C")
    );
    assert!(
        lowered.code("G").iter().any(|line| line.contains(
            "call UsersApi.extension((int, int)).Max{extension UsersApi.extension((int, int)).Max}"
        )),
        "{:?}",
        lowered.code("G")
    );
    assert_eq!(
        later_error(text, |l| l.owner("D")),
        "internal error lowering UsersApi.D: a signature with an array type is not lowered until M2.3"
    );
}

#[test]
fn a_call_of_an_unchecked_extension_member_waits_for_its_own_milestone() {
    // As a call of such a method or function does: an `async` member waits
    // for async lowering, one with `params` for spans and a generic one
    // for generic code, whatever the receiver.
    let text = "struct P {\n    public X: int;\n}\n\
                extension (p: P) {\n    public async A(): int => 1;\n    \
                public M(params xs: int[]): int => 0;\n    public G<T>(x: T): int => 0;\n}\n\
                extension (v: int) {\n    public async A(): int => 1;\n    \
                public M(params xs: int[]): int => 0;\n}\n\
                C1(p: P) {\n    p.A();\n}\nC2(p: P) {\n    p.M(1, 2);\n}\n\
                C3(p: P) {\n    p.G(1);\n}\nC4(v: int) {\n    v.A();\n}\nC5(v: int) {\n    v.M(1);\n}\n";
    for (name, what) in [
        (
            "C1",
            "a call of an async function is not lowered until M6.2",
        ),
        (
            "C2",
            "a call of a function with `params` is not lowered until M2.9",
        ),
        (
            "C3",
            "a call of a generic function is not lowered until M3.9",
        ),
        (
            "C4",
            "a call of an async function is not lowered until M6.2",
        ),
        (
            "C5",
            "a call of a function with `params` is not lowered until M2.9",
        ),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
}

#[test]
fn a_member_of_a_generic_extension_block_waits_for_generic_code() {
    let text = "struct P {\n    public X: int;\n}\n\
                extension<T> (p: P) {\n    public Twice(): int => p.X * 2;\n    \
                public Size: int => 1;\n}\n\
                C(p: P): int => p.Twice();\nG(p: P): int => p.Size;\n";
    for (name, what) in [
        ("C", "a call of a generic extension member"),
        ("G", "a generic extension member"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what} is not lowered until M3.9")
        );
    }
    assert_eq!(
        later_error(text, |_| BodyOwner::Extension(0, 1)),
        "internal error lowering UsersApi.extension(P).Twice: \
         an extension member of a generic block is not lowered until M3.9"
    );
}
