//! Lowering of local functions and what they capture.

use super::*;

#[test]
fn local_function_capture_is_lifted() {
    let lowered = lowered(
        "F(n: int): int {\n    var total = 0;\n    Add(k: int) { total += k * n; }\n    \
         Add(1);\n    Add(2);\n    return total;\n}\n",
    );
    assert_eq!(lowered.bodies("F"), ["UsersApi.F", "UsersApi.F.Add"]);
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    let add = out
        .split("\n\n")
        .filter(|part| part.starts_with("fn UsersApi.F.Add"))
        .count();
    assert_eq!(add, 1, "{out}");
    assert!(
        out.contains("fn UsersApi.F.Add(k#3: in int, n#0: in int, total#1: ref int) -> () {"),
        "{out}"
    );
    let mir = lowered.mir("F");
    assert_in_order(
        &body_code(&lowered, "F", 0),
        &[
            "_3 = 1;",
            "_4 = &in _3;",
            "_5 = &in (*n#0);",
            "_6 = &ref total#1;",
            "call UsersApi.F.Add(copy _4, copy _5, copy _6) -> bb1;",
            "call UsersApi.F.Add(copy _8, copy _9, copy _10) -> bb2;",
        ],
    );
    let TerminatorKind::Call { callee, .. } = &mir.bodies[0].blocks[0].terminator.kind else {
        panic!("a call ends bb0");
    };
    assert_eq!(*callee, Callee::Local(1));
    assert_in_order(
        &body_code(&lowered, "F", 1),
        &[
            "_4 = copy (*k#3) * copy (*n#0);",
            "(*total#1) = copy (*total#1) + copy _4;",
            "_0 = ();",
            "return;",
        ],
    );
}

#[test]
fn local_function_bodies_follow_owner_in_text_order() {
    let lowered = lowered(
        "F(): int {\n    A(): int => 1;\n    B(): int {\n        C(): int => 2;\n        \
         return C() + A();\n    }\n    D(): int => 3;\n    return B() + D();\n}\n",
    );
    assert_eq!(
        lowered.bodies("F"),
        [
            "UsersApi.F",
            "UsersApi.F.A",
            "UsersApi.F.B",
            "UsersApi.F.B.C",
            "UsersApi.F.D"
        ]
    );
    let mir = lowered.mir("F");
    let callees = |body: usize| -> Vec<Callee> {
        mir.bodies[body]
            .blocks
            .iter()
            .filter_map(|block| match &block.terminator.kind {
                TerminatorKind::Call { callee, .. } => Some(callee.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(callees(0), [Callee::Local(2), Callee::Local(4)]);
    assert_eq!(callees(2), [Callee::Local(3), Callee::Local(1)]);
}

#[test]
fn a_capture_takes_the_borrow_its_uses_need() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    public mut Scale(k: int) { X *= k; }\n    \
         public Get(): int => X;\n}\nBump(ref n: int) { n += 1; }\nF(): int {\n    \
         var a = 0;\n    var b = 0;\n    var c = 0;\n    var d = 0;\n    \
         var p = new P { X = 1 };\n    var q = new P { X = 1 };\n    var r = new P { X = 1 };\n    \
         G() {\n        a++;\n        ++b;\n        Bump(ref c);\n        p.Scale(2);\n        \
         q.X = 3;\n        let n = r.Get() + d;\n    }\n    \
         G();\n    return a;\n}\n",
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    assert!(
        out.contains(
            "fn UsersApi.F.G(a#0: ref int, b#1: ref int, c#2: ref int, d#3: in int, \
             p#4: ref P, q#5: ref P, r#6: in P) -> () {"
        ),
        "{out}"
    );
}

#[test]
fn a_local_function_takes_what_the_ones_it_calls_take() {
    // `A` calls `B`, which calls `C`: what `C` assigns reaches `A` too.
    // `A` reads `total` itself and still takes it by `ref`. `E` declares
    // the `count` that `D` uses, so it takes nothing.
    let lowered = lowered(
        "F(): int {\n    var total = 0;\n    var other = 0;\n    \
         C() {\n        total += 1;\n        other += 0;\n    }\n    \
         B() {\n        C();\n        let o = other;\n    }\n    \
         A() {\n        let t = total;\n        B();\n    }\n    \
         E() {\n        var count = 1;\n        D() { count += 1; }\n        D();\n    }\n    \
         A();\n    E();\n    return total;\n}\n",
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    let headers: Vec<&str> = out.lines().filter(|line| line.starts_with("fn ")).collect();
    assert_eq!(
        headers,
        [
            "fn UsersApi.F() -> int {",
            "fn UsersApi.F.C(total#0: ref int, other#1: ref int) -> () {",
            "fn UsersApi.F.B(total#0: ref int, other#1: ref int) -> () {",
            "fn UsersApi.F.A(total#0: ref int, other#1: ref int) -> () {",
            "fn UsersApi.F.E() -> () {",
            "fn UsersApi.F.E.D(count#8: ref int) -> () {",
        ]
    );
}

#[test]
fn a_local_function_inside_a_local_function_takes_its_parameters() {
    let lowered = lowered(
        "F(n: int): int {\n    G(k: int): int {\n        H(): int => k + n;\n        \
         return H();\n    }\n    return G(1);\n}\n",
    );
    assert_eq!(
        lowered.bodies("F"),
        ["UsersApi.F", "UsersApi.F.G", "UsersApi.F.G.H"]
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    assert!(
        out.contains("fn UsersApi.F.G(k#2: in int, n#0: in int) -> int {"),
        "{out}"
    );
    assert!(
        out.contains("fn UsersApi.F.G.H(n#0: in int, k#2: in int) -> int {"),
        "{out}"
    );
    assert_in_order(
        &body_code(&lowered, "F", 1),
        &[
            "_3 = &in (*n#0);",
            "_4 = &in (*k#2);",
            "_0 = call UsersApi.F.G.H(copy _3, copy _4) -> bb1;",
        ],
    );
}

#[test]
fn a_local_function_takes_its_default_arguments() {
    let lowered = lowered("F(): int {\n    G(k: int = 5): int => k;\n    return G();\n}\n");
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = 5;",
            "_2 = &in _1;",
            "_0 = call UsersApi.F.G(copy _2) -> bb1;",
        ],
    );
}

/// A local function with no parameters and no captures has only its
/// return slot, and its callers still validate.
#[test]
fn a_call_of_a_local_function_without_parameters_validates() {
    let lowered =
        lowered("F(): int {\n    G(): int => 1;\n    H() {}\n    H();\n    return G();\n}\n");
    assert_in_order(
        &lowered.code("F"),
        &[
            "call UsersApi.F.H() -> bb1;",
            "_0 = call UsersApi.F.G() -> bb2;",
        ],
    );
}

#[test]
fn local_function_parameters_take_their_modes() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nF(): int {\n    var x = 1;\n    \
         G(ref k: int) { k += 1; }\n    G(ref x);\n    let p = new P { X = 1 };\n    \
         H(move q: P): int => q.X;\n    let a = H(p);\n    M(move q: int): int => q;\n    \
         return a + M(move x);\n}\n",
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    let headers: Vec<&str> = out.lines().filter(|line| line.starts_with("fn ")).collect();
    assert_eq!(
        headers,
        [
            "fn UsersApi.F() -> int {",
            "fn UsersApi.F.G(k#2: ref int) -> () {",
            "fn UsersApi.F.H(q#5: P) -> int {",
            "fn UsersApi.F.M(q#8: int) -> int {",
        ]
    );
    assert_in_order(&body_code(&lowered, "F", 1), &["(*k#2) = copy (*k#2) + 1;"]);
    assert_eq!(body_code(&lowered, "F", 2), ["_0 = copy q#5.X;", "return;"]);
    assert_in_order(
        &body_code(&lowered, "F", 0),
        &[
            "_4 = &ref x#0;",
            "call UsersApi.F.G(copy _4) -> bb1;",
            "a#6 = call UsersApi.F.H(copy p#3) -> bb2;",
            "_6 = call UsersApi.F.M(copy x#0) -> bb3;",
        ],
    );
}

#[test]
fn this_in_a_local_function_is_lifted() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    \
         Get(): int {\n        G(): int => X;\n        return G();\n    }\n    \
         mut Set() {\n        H() { X = 2; }\n        H();\n    }\n    \
         mut Look(): int {\n        K(): int => X;\n        return K();\n    }\n}\n",
    );
    assert_eq!(
        lowered.bodies("Get"),
        ["UsersApi.P.Get", "UsersApi.P.Get.G"]
    );
    // A `mut` method's local function that only reads takes `this` as `in`.
    let mut out = String::new();
    write_mir(
        &mut out,
        &lowered.db,
        Some(lowered.file),
        lowered.mir("Look"),
    );
    assert!(
        out.contains("fn UsersApi.P.Look.K(this: in P) -> int {"),
        "{out}"
    );
    assert_in_order(&body_code(&lowered, "Look", 0), &["_2 = &in (*this);"]);
    let mut out = String::new();
    write_mir(
        &mut out,
        &lowered.db,
        Some(lowered.file),
        lowered.mir("Get"),
    );
    assert!(
        out.contains("fn UsersApi.P.Get.G(this: in P) -> int {"),
        "{out}"
    );
    assert_eq!(
        body_code(&lowered, "Get", 1),
        ["_0 = copy (*this).X;", "return;"]
    );
    assert_in_order(
        &body_code(&lowered, "Get", 0),
        &[
            "_2 = &in (*this);",
            "_0 = call UsersApi.P.Get.G(copy _2) -> bb1;",
        ],
    );
    let mut out = String::new();
    write_mir(
        &mut out,
        &lowered.db,
        Some(lowered.file),
        lowered.mir("Set"),
    );
    assert!(
        out.contains("fn UsersApi.P.Set.H(this: ref P) -> () {"),
        "{out}"
    );
    assert_in_order(&body_code(&lowered, "Set", 1), &["(*this).X = 2;"]);
    assert_in_order(
        &body_code(&lowered, "Set", 0),
        &[
            "_2 = &ref (*this);",
            "call UsersApi.P.Set.H(copy _2) -> bb1;",
        ],
    );
}

#[test]
fn local_functions_of_one_name_get_their_own_names() {
    let lowered = lowered(
        "F(a: bool): int {\n    if (a) {\n        G(): int => 1;\n        return G();\n    } else {\n        \
         G(): int => 2;\n        return G();\n    }\n}\n",
    );
    assert_eq!(
        lowered.bodies("F"),
        ["UsersApi.F", "UsersApi.F.G", "UsersApi.F.G#2"]
    );
    assert_in_order(
        &body_code(&lowered, "F", 0),
        &[
            "_0 = call UsersApi.F.G() -> bb3;",
            "_0 = call UsersApi.F.G#2() -> bb4;",
        ],
    );
}

#[test]
#[should_panic(expected = "UsersApi.F: the generic local function `Id` is not lowered until M3.9")]
fn a_call_of_a_generic_local_function_is_not_lowered() {
    let lowered = lowered("F(): int {\n    Id<T>(move x: T): T => x;\n    return Id(1);\n}\n");
    lowered.mir("F");
}

#[test]
fn a_captured_this_is_borrowed_after_the_arguments() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    mut Inc(): int { X += 1; return X; }\n    \
         mut Run(): int {\n        var n = 1;\n        \
         G(k: int): int => X + k + n;\n        return G(Inc() + n++);\n    }\n}\n",
    );
    let code = body_code(&lowered, "Run", 0);
    let inc = code
        .iter()
        .position(|l| l.contains("P.Inc"))
        .expect("the argument call");
    let call = code
        .iter()
        .position(|l| l.contains("P.Run.G"))
        .expect("the local call");
    let borrow = code
        .iter()
        .position(|l| l.ends_with("&in (*this);"))
        .unwrap_or_else(|| panic!("{code:#?}"));
    assert!(inc < borrow && borrow < call, "{code:#?}");
    assert!(code[call].contains("(copy _"), "{code:#?}");
}

#[test]
fn a_call_from_deep_inside_a_local_function_passes_what_the_callee_takes() {
    // `D`, inside `B` inside `A`, calls `C`, which reads `x`: `A` and `B`
    // take `x` to pass it on, and so does `E`, which calls `A`.
    let lowered = lowered(
        "F(x: int): int {\n    C(): int => x;\n    \
         A(): int {\n        B(): int {\n            D(): int => C() + A();\n            \
         return D();\n        }\n        return B();\n    }\n    \
         E(): int => A();\n    return E();\n}\n",
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    let headers: Vec<&str> = out.lines().filter(|line| line.starts_with("fn ")).collect();
    assert_eq!(
        headers,
        [
            "fn UsersApi.F(x#0: in int) -> int {",
            "fn UsersApi.F.C(x#0: in int) -> int {",
            "fn UsersApi.F.A(x#0: in int) -> int {",
            "fn UsersApi.F.A.B(x#0: in int) -> int {",
            "fn UsersApi.F.A.B.D(x#0: in int) -> int {",
            "fn UsersApi.F.E(x#0: in int) -> int {",
        ]
    );
}
