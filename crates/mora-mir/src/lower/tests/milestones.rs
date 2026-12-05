//! Code that a later milestone lowers, and the milestone each one names.

use super::*;

#[test]
fn a_call_inference_does_not_check_comes_with_its_callee() {
    let text = "Id<T>(move x: T): T => x;\nasync Wait(): int => 1;\n\
                struct P {\n    public X: int;\n    public Get<T>(move t: T): int => X;\n\
                \x20   public this[i: int]: int { get => X + i; }\n}\n\
                Run(f: (int) => int) {}\nRun(f: (string) => int) {}\n\
                A() {\n    Id(1);\n}\nB() {\n    Wait();\n}\n\
                C(p: P) {\n    p.Get(1);\n}\nD(p: P): int => p[1];\n\
                E() {\n    Run(x => 1);\n}\nG() {\n    let f = (x: int) => x;\n}\n";
    for (name, what) in [
        (
            "A",
            "a call of a generic function is not lowered until M3.9",
        ),
        ("B", "a call of an async function is not lowered until M6.2"),
        (
            "C",
            "a call of a generic function is not lowered until M3.9",
        ),
        ("D", "an operator on a struct is not lowered until M3.6"),
        ("E", "a lambda is not lowered until M2.11"),
        ("G", "a lambda is not lowered until M2.11"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
}

#[test]
fn a_local_function_with_params_comes_with_spans() {
    // Spans come after arrays, so the `params` parameter names the
    // milestone, not its array type.
    let text = "F() {\n    Sum(params xs: int[]) {}\n    Sum(1, 2);\n}\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: the local function `Sum` with `params` is not lowered until M2.9"
    );
}

#[test]
fn a_params_call_comes_with_spans() {
    // A span holds the arguments of a `params` parameter, and so the
    // function's own body comes with spans too.
    let text = "Sum(params xs: int[]) {}\nF() {\n    Sum(1, 2);\n}\n\
                struct P {\n    public X: int;\n    public Add(params xs: int[]) {}\n}\n\
                G(p: P) {\n    p.Add(1);\n}\n";
    for (name, what) in [
        ("F", "a call of a function with `params`"),
        ("G", "a call of a function with `params`"),
        ("Sum", "a function with `params`"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what} is not lowered until M2.9")
        );
    }
}

#[test]
fn a_call_or_a_value_of_the_library_waits_for_its_row() {
    // A call of a function the library promises, wherever it stands, its
    // value used as an argument, stored, a receiver or a callee, wait for
    // the milestone of its row: `Console.ReadLine` comes with console input.
    for text in [
        "Console.ReadLine();\n",
        "Console.WriteLine(Console.ReadLine());\n",
        "let line = Console.ReadLine();\n",
        "let line: string = Console.ReadLine();\n",
        "Console.ReadLine().Trim();\n",
        "Console.ReadLine().Inst();\n",
        "Console.ReadLine()();\n",
        "Console.ReadLine()(1);\n",
    ] {
        let found = later_error(text, |l| l.owner("top-level"));
        assert!(
            found.ends_with(" is not lowered until M5.8"),
            "{text}: {found}"
        );
    }
    // A member that is read, not called.
    assert_eq!(
        later_error("let e = Console.Error;\n", |l| l.owner("top-level")),
        "internal error lowering top-level: a value of the standard library is not lowered until M5.8"
    );
    // A function of the prelude, named by its path alone.
    assert_eq!(
        later_error("let same = ReferenceEquals(1, 2);\n", |l| l
            .owner("top-level")),
        "internal error lowering top-level: a call of the standard library is not lowered until M2.6"
    );
}

#[test]
fn a_lambda_stored_in_a_local_comes_with_closures() {
    assert_eq!(
        later_error("let f = (x: int) => x;\n", |l| l.owner("top-level")),
        "internal error lowering top-level: a lambda is not lowered until M2.11"
    );
}

#[test]
fn a_static_member_named_through_a_value_comes_with_statics() {
    // MR0155 from M3.13 on (D-152): a static method, a static getter, a
    // constant and a static field, each read or called through a value.
    let text = "struct S {\n    public X: int;\n    public static K(): int => 1;\n    \
                public static G: int => 2;\n    public const N: int = 3;\n    \
                public static mut F: int = 4;\n}\n\
                A(s: S): int => s.K();\nB(s: S): int => s.G;\nC(s: S): int => s.G();\n\
                D(s: S): int => s.N;\nE(s: S): int => s.N();\nH(s: S): int => s.F();\n";
    for name in ["A", "B", "C", "D", "E", "H"] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: a static member named through a value is not lowered until M3.13"
            )
        );
    }
}

#[test]
fn a_member_listed_on_char_waits_for_text_before_interfaces() {
    // `ToString` is a member §15.2 lists on `char` and one of an interface
    // of §8.5; a standard library that declares neither leaves it to text.
    let lowered = lowered_with_std(
        "public struct Unused {}\n",
        "F() {\n    let t = 'a'.ToString();\n}\n",
    );
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: a member of a value of a built-in type is not \
         lowered until M5.2"
    );
}

#[test]
fn an_operator_on_a_struct_comes_with_operators() {
    // A struct may declare its operators, which are not looked up yet.
    let text = "struct P {\n    public X: int;\n}\n\
                A(p: P) {\n    var a = 1;\n    a += p;\n}\n\
                B(p: P) {\n    let b = 1 + p;\n}\n\
                C(p: P) {\n    let c = -p;\n}\n\
                D(p: P) {\n    var d = p;\n    d++;\n}\n\
                E(p: P, q: P): bool => p == q;\n\
                F(p: P) {\n    var x = 1;\n    var y = 2;\n    (x, y) += p;\n}\n\
                G(p: P) {\n    var x = 1;\n    var y = 2;\n    (x, y) <<= p;\n}\n";
    for name in ["A", "B", "C", "D", "F", "G"] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: an operator on a struct is not lowered until M3.6"
            )
        );
    }
    let lowered = lowered(text);
    assert!(!lowered.code("E").is_empty(), "{}", lowered.dump("E"));
}

#[test]
fn creating_a_class_or_a_generic_struct_comes_later() {
    // Each form of `new`, with the type written or taken from the target,
    // even where nothing else in the body has the type.
    let text = "class C {\n    public N: int;\n}\nstruct B<T> {\n    public V: T;\n}\n\
                Take(c: C) {}\n\
                F(): int {\n    new C();\n    return 1;\n}\n\
                G(): int {\n    let c = new C { N = 1 };\n    return 1;\n}\n\
                H(): int {\n    Take(new());\n    return 1;\n}\n\
                I(): int {\n    let c: C = new() { N = 1 };\n    return 1;\n}\n\
                J(): int {\n    new B<int> { V = 1 };\n    return 1;\n}\n\
                K(): int {\n    let b: B<int> = new { V = 1 };\n    return 1;\n}\n";
    let lowered = lowered(text);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    for (name, milestone) in [
        ("F", "M2.1"),
        ("G", "M2.1"),
        ("H", "M2.1"),
        ("I", "M2.1"),
        ("J", "M3.9"),
        ("K", "M3.9"),
    ] {
        let line = format!("// UsersApi.{name}: not lowered until {milestone}\n");
        assert!(dump.contains(&line), "{line}{dump}");
    }
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: an expression with a class type is not lowered until M2.1"
    );
    assert_eq!(
        later_error(text, |l| l.owner("J")),
        "internal error lowering UsersApi.J: an expression with a generic type is not lowered until M3.9"
    );
}

#[test]
fn creating_a_positional_struct_comes_with_positional_structs() {
    // The later milestone wins over a constructor call in the same body,
    // and a local function is lowered with the body it is in.
    let text = "struct U(Id: int);\nstruct P {\n    public X: int;\n    public P(x: int) { X = x; }\n}\n\
                F(): U => new U(1);\nG(): int {\n    let p = new P(1);\n    let u = new U(2);\n    \
                return p.X;\n}\nH(): int {\n    L(): U => new U(3);\n    return 1;\n}\n";
    for name in ["F", "G", "H"] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: the creation of a positional struct \
                 is not lowered until M2.2"
            )
        );
    }
}

#[test]
fn a_static_member_named_by_its_name_comes_with_statics() {
    // A static field read in a method by its bare name; a constant read
    // the same way in a field initializer is its value.
    let text = "struct P {\n    const K: int = 4;\n    public X: int = K + 1;\n    \
                public static S: int = 1;\n    Get(): int => S;\n}\nF(): P => new P();\n";
    let lowered = lowered(text);
    let mut out = String::new();
    let init = lowered.mir_of(lowered.initializer("P", "X"));
    write_mir(&mut out, &lowered.db, Some(lowered.file), init);
    assert_eq!(code(&out), ["_0 = 4 + 1;", "return;"]);
    assert_eq!(
        later_error(text, |l| l.owner("Get")),
        "internal error lowering UsersApi.P.Get: a static member is not lowered until M3.13"
    );
}

#[test]
fn a_static_read_through_this_comes_with_statics() {
    // `this` is a value, so this is `MR0155` from M3.13 on (D-152).
    let text = "struct P {\n    public X: int;\n    public static mut N: int = 2;\n    \
                Get(): int => this.N;\n}\n";
    assert_eq!(
        later_error(text, |l| l.owner("Get")),
        "internal error lowering UsersApi.P.Get: a static member named through a value is not lowered until M3.13"
    );
}

#[test]
fn a_match_comes_with_patterns() {
    // A match, alone, as the branch of a conditional whose branches are
    // statements because an arm assigns, or as a value, and an `is` test.
    let text = "F(d: bool) {\n    var x = 0;\n    \
                match (d) { true => x = 1, false => x = 2 }\n}\n\
                G(c: bool, d: bool) {\n    var x = 0;\n    \
                c ? (match (d) { true => x = 1, false => x++ }) : x++;\n}\n\
                H(d: bool): int => match (d) { true => 1, false => 2 };\n\
                I(d: bool): bool => d is true;\n";
    for (name, what) in [
        ("F", "a `match`"),
        ("G", "a `match`"),
        ("H", "a `match`"),
        ("I", "an `is` test"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what} is not lowered until M3.3")
        );
    }
}

#[test]
fn later_expressions_and_statements_come_with_their_milestone() {
    let text = "struct P {\n    public X: int;\n}\n\
                A() {\n    let a = new int[3];\n}\n\
                B(p: P): P => p with { X = 2 };\n\
                C() {\n    let t = (1, 2);\n    let a = t.Item1;\n}\n\
                D(s: string): char => s[0];\n\
                E() {\n    foreach (let c in \"ab\") {\n    }\n}\n\
                G(n: int) {\n    #Assert(n > 0);\n}\n";
    for (name, what, milestone) in [
        ("A", "an array creation", "M2.3"),
        ("B", "`with`", "M2.2"),
        ("C", "an element of a tuple", "M3.12"),
        ("D", "an index of a string", "M5.2"),
        ("E", "`foreach`", "M5.6"),
        ("G", "a quote, a splice or a macro call", "M4.4"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: {what} is not lowered until {milestone}"
            )
        );
    }
    assert_eq!(
        later_error("let x = await Console.ReadLine();\n", |l| l
            .owner("top-level")),
        "internal error lowering top-level: `await` is not lowered until M6.2"
    );
}

#[test]
fn an_as_expression_comes_with_dynamic_interfaces() {
    // `x as T` on an `any I` value gives `T?` (D-153).
    assert_eq!(
        later_error("F() {\n    let s = 1 as long;\n}\n", |l| l.owner("F")),
        "internal error lowering UsersApi.F: `as` is not lowered until M3.11"
    );
}

#[test]
fn a_member_of_a_type_keyword_comes_with_the_numbers() {
    // The members of the number types come with number parsing and
    // formatting.
    let text = "F(): int => int.MaxValue;\nG() {\n    let n = int.Parse(\"1\");\n}\n";
    for name in ["F", "G"] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: a member of a built-in type is not lowered until M5.3"
            )
        );
    }
}

#[test]
fn a_getter_comes_with_classes() {
    // Read through a value and read by name in a method; a static one
    // read through its type comes later still, with statics.
    let text = "struct S {\n    public X: int;\n    public G: int => X;\n    \
                public static K: int => 1;\n    Get(): int => G;\n}\n\
                A(s: S): int => s.G;\nB(): int => S.K;\nC(s: S): int => s.X;\n";
    for (name, label) in [("A", "A"), ("Get", "S.Get")] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{label}: a getter is not lowered until M2.1")
        );
    }
    assert_eq!(
        later_error(text, |l| l.owner("B")),
        "internal error lowering UsersApi.B: a static member is not lowered until M3.13"
    );
    // A field of a struct with getters is read now.
    assert!(!lowered(text).code("C").is_empty());
}

#[test]
fn every_member_and_expression_the_front_end_accepts_lowers_or_waits() {
    let text = "struct P {\n    public X: int;\n    public mut M: int;\n    \
                public Inst(): int => X;\n    public static S(): int => 1;\n}\n\
                extension (p: P) {\n    EG: int => 2;\n}\n\
                extension<T> (p: P) {\n    GG: int => 3;\n}\n\
                One(p: P) {}\nOpt(): int? => none;\n\
                F1(p: P) {\n    let f = One;\n}\nF2(p: P) {\n    let f = p.Inst;\n}\n\
                F3() {\n    let f = P.S;\n}\nF4(): int {\n    L(): int => 1;\n    let f = L;\n    return 1;\n}\n\
                F5() {\n    let f = Console.WriteLine;\n}\n\
                E1(p: P) {\n    let a = p.GG;\n}\nE2(p: P) {\n    var q = p;\n    q.GG = 1;\n}\n\
                E3(p: P) {\n    let a = p.EG;\n}\n\
                B1() {\n    let n = \"abc\".Length;\n}\nB2() {\n    let s = 1.ToString();\n}\n\
                B3(p: P) {\n    let s = p.X.ToString();\n}\n\
                O1(p: P) {\n    let x = p?.X;\n}\nO2(p: P) {\n    let x = p.X ?? 1;\n}\n\
                O3() {\n    var x = 1;\n    x ??= 2;\n}\nO4() {\n    let x = none;\n}\n\
                I1(p: P) {\n    let x = p.X[0];\n}\nI2() {\n    let x = (1, 2)[0];\n}\n\
                D1() {\n    var a = 1;\n    var b = 2;\n    (a, b) = (b, a);\n}\n\
                R1(): string => Console.ReadLine();\n\
                R2() {\n    L(): string => Console.ReadLine();\n}\n\
                W1() => Console.WriteLine(\"a\");\n\
                W2() {\n    L() => Console.WriteLine(\"a\");\n    L();\n}\n";
    for (name, what, milestone) in [
        ("F1", "a function used as a value", "M2.11"),
        ("F2", "a function used as a value", "M2.11"),
        ("F3", "a function used as a value", "M2.11"),
        ("F4", "a function used as a value", "M2.11"),
        // With the standard library loaded, `Console.WriteLine` is its
        // overloads, and a function used as a value.
        ("F5", "a function used as a value", "M2.11"),
        // A member of a generic block is not looked up.
        ("E1", "a generic extension member", "M3.9"),
        ("E2", "a generic extension member", "M3.9"),
        ("O1", "`?.`", "M3.5"),
        ("O2", "`??`", "M3.5"),
        ("O3", "`??`", "M3.5"),
        ("O4", "`none`", "M3.5"),
        ("I1", "an index", "M3.6"),
        ("I2", "an index", "M3.6"),
        ("D1", "a deconstruction", "M3.12"),
        // `Console.ReadLine` comes with console input.
        ("R1", "a call of the standard library", "M5.8"),
        ("R2", "a call of the standard library", "M5.8"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: {what} is not lowered until {milestone}"
            )
        );
    }
    // A call of a function the library declares is lowered, and so is the
    // read of a getter found in an extension block, the library's own
    // included.
    let lowered = lowered(text);
    for name in ["W1", "W2", "E3", "B1", "B2", "B3"] {
        assert!(!lowered.code(name).is_empty(), "{name}");
    }
}

#[test]
fn values_by_where_they_are_declared_come_with_their_milestone() {
    let text = "public const C1: int = 1;\npublic static mut G1: int = 1;\n\
                public enum Color { Red, Green }\n\
                public union Shape {\n    Circle(r: double),\n    Dot;\n}\n\
                struct Q {\n    public Y: int;\n}\n\
                struct P {\n    public X: int;\n    public static S3(q: Q): int => 1;\n    \
                public S3(x: int): int => X;\n    public static S4(x: int): int => 1;\n    \
                public S4(s: string): int => X;\n}\n\
                TakeC(c: Color) {}\n\
                A(): int => C1;\nB() {\n    G1 = 2;\n    G1++;\n}\nC(): int => G1;\n\
                D() {\n    let z = Color.Red;\n}\nE() {\n    TakeC(Color.Red);\n}\n\
                G() {\n    let s = Shape.Circle(1.0);\n}\nH() {\n    let z = Shape.Dot;\n}\n\
                I(p: P) {\n    p.S3(new { Y = 1 });\n}\n\
                J(p: P) {\n    p.S4(Ok(1));\n}\n";
    for (name, what, milestone) in [
        ("B", "a static", "M3.13"),
        ("C", "a static", "M3.13"),
        ("D", "an enum member", "M3.2"),
        ("E", "an enum member", "M3.2"),
        ("G", "a union case", "M3.1"),
        ("H", "a union case", "M3.1"),
        ("I", "a static member named through a value", "M3.13"),
        // An argument without a type leaves the call to the name (D-137).
        ("J", "a static member named through a value", "M3.13"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: {what} is not lowered until {milestone}"
            )
        );
    }
}

#[test]
fn propagation_comes_with_results() {
    let text = "G(): int? => 1;\nF(): int? {\n    let a = G()?;\n    return a;\n}\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: `?` is not lowered until M3.7"
    );
}

#[test]
fn smaller_expressions_come_with_their_milestone() {
    let text = "struct P {\n    public X: int;\n}\n\
                A() {\n    Console.WriteLine([1, 2]);\n}\n\
                B() {\n    let r = 1..2;\n}\n\
                C(p: P) {\n    let a = ^p;\n}\n\
                D(p: P): string => nameof(p);\n\
                E(): int => sizeof(int);\n\
                G(): int => default;\n\
                H() {\n    let (a, b) = (1, 2);\n}\n";
    for (name, what) in [
        ("A", "a collection expression"),
        ("B", "a range"),
        ("C", "an index from the end"),
        ("D", "`nameof`"),
        ("E", "`sizeof`"),
        ("G", "`default`"),
        ("H", "a deconstruction"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what} is not lowered until M3.12")
        );
    }
}

#[test]
fn calls_left_unresolved_come_with_what_resolves_them() {
    let text = "struct P {\n    public X: int;\n}\n\
                extension<T> (q: P) {\n    E(): int => 1;\n}\n\
                Put(x: int) {}\nPut(x: string) {}\nOpt(x: int?) {}\nOpt(x: string) {}\n\
                A() {\n    Put(Console.ReadLine());\n}\n\
                B() {\n    Opt(ReferenceEquals(1, 2));\n}\n\
                C(p: P): int => p.E();\n\
                struct Q {\n    public F: (() => int);\n}\n\
                D(q: Q): int => q.F();\n\
                Many(params xs: int[]) {}\nMany(x: int?) {}\n\
                E() {\n    Many(1);\n}\n";
    for (name, what) in [
        (
            "A",
            "a call with an argument from the standard library is not lowered until M5.8",
        ),
        (
            "B",
            "a call of an overload with an option type is not lowered until M3.5",
        ),
        // A generic block is not looked up: its member waits for generic
        // code.
        (
            "C",
            "a call of a generic extension member is not lowered until M3.9",
        ),
        // A field is no extension member: its type decides.
        (
            "D",
            "a signature with a function type is not lowered until M2.11",
        ),
        // The option type comes after the spans of the `params` overload.
        (
            "E",
            "a call of an overload with an option type is not lowered until M3.5",
        ),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
}

#[test]
fn a_call_that_converts_an_argument_to_an_option_waits_for_options() {
    let what = "internal error lowering top-level: a conversion to an option type is not \
                lowered until M3.5";
    for text in [
        "F(x: int?): int => 1;\nConsole.WriteLine(F(1));\n",
        "F(x: int? = 1): int => 1;\nConsole.WriteLine(F());\n",
        "F(x: (int, int?)): int => 1;\nConsole.WriteLine(F((1, 2)));\n",
        "const S: string = \"a\";\nF(x: string? = S): int => 1;\nConsole.WriteLine(F());\n",
        "F(x: string? = \"a\" + \"b\"): int => 1;\nConsole.WriteLine(F());\n",
        "const S: string = \"a\";\nF(x: string?): int => 1;\nConsole.WriteLine(F(S));\n",
        "F(x: string?): int => 1;\nConsole.WriteLine(F(\"a\"));\n",
        "F(x: string? = \"a\"): int => 1;\nConsole.WriteLine(F());\n",
    ] {
        assert_eq!(later_error(text, |l| l.owner("top-level")), what, "{text}");
    }
}

#[test]
fn a_call_with_an_argument_already_of_the_option_type_waits_for_its_type() {
    let text = "F(x: int?): int => 1;\nO(): int? => 1;\nG(): int => F(O());\n";
    assert_eq!(
        later_error(text, |l| l.owner("G")),
        "internal error lowering UsersApi.G: an expression with an option type is not lowered \
         until M3.5"
    );
}

/// A file, the owner in it that a later milestone lowers, and the message
/// lowering it stops with, after `internal error lowering `.
type LaterCase = (&'static str, fn(&Lowered) -> BodyOwner, &'static str);

#[test]
fn every_milestone_named_is_a_deliverable_of_the_roadmap() {
    let deliverables = mora_test_support::workspace_roadmap_ids();
    // The milestones of the rows the library promises, those a body waits
    // for (what lowering, constant evaluation and codegen's entry rules
    // name), and the one `extern` functions outside `Std` wait for.
    let named = mora_hir::LIBRARY
        .iter()
        .map(|row| (row.path, row.milestone))
        .chain(super::later::MILESTONES.iter().map(|&m| ("later.rs", m)))
        .chain([("MR0452", mora_hir::FOREIGN_FUNCTIONS)]);
    let missing: Vec<String> = named
        .filter(|(_, milestone)| !deliverables.contains(&milestone.to_string()))
        .map(|(by, milestone)| format!("{by}: {milestone}"))
        .collect();
    assert_eq!(missing, Vec::<String>::new());
}

#[test]
fn every_owner_lowered_later_names_its_milestone() {
    let cases: &[LaterCase] = &[
        (
            LOWERED_LATER,
            |l| l.initializer("P", "Get"),
            "UsersApi.P.Get: a getter is not lowered until M2.1",
        ),
        (
            LOWERED_LATER,
            |l| l.initializer("P", "S"),
            "UsersApi.P.S: the initializer of a static field is not lowered until M3.13",
        ),
        (
            LOWERED_LATER,
            |l| l.member("P", 0),
            "UsersApi.P: a constructor is not lowered until M2.1",
        ),
        (
            LOWERED_LATER,
            |l| l.member("P", 1),
            "UsersApi.P.-: an operator is not lowered until M3.6",
        ),
        (
            "enum E { A = 1, B }\n",
            |l| l.initializer("E", "A"),
            "UsersApi.E.A: the value of an enum member is not lowered until M3.2",
        ),
        (
            "union U { C(x: int), D }\n",
            |l| l.initializer("U", "C"),
            "UsersApi.U.C: a union case is not lowered until M3.1",
        ),
        (
            "union U { A, B;\n    M() {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.U.M: a method of a union is not lowered until M3.1",
        ),
        (
            "interface I {\n    M() {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.I.M: a method of an interface is not lowered until M3.10",
        ),
        (
            "struct P {\n    public X: int;\n}\nextension (p: P) {\n    Twice(): int => p.X + p.X;\n}\n",
            |_| BodyOwner::Extension(0, 0),
            "UsersApi.extension(P): an extension block is not lowered until M3.12",
        ),
        (
            "struct P {\n    public X: int;\n    ~P() {}\n}\n",
            |l| l.member("P", 0),
            "UsersApi.P: a destructor is not lowered until M2.6",
        ),
        (
            "struct P {\n    public X: int;\n    public this[i: int]: int { get => X + i; }\n}\n",
            |l| l.member("P", 0),
            "UsersApi.P.this[]: an indexer is not lowered until M3.6",
        ),
        (
            "interface IShape {\n    Area(): float;\n}\n\
             struct Sq : IShape {\n    public X: float;\n    IShape.Area(): float => X;\n}\n",
            |l| l.member("Sq", 0),
            "UsersApi.Sq.IShape.Area: an explicit interface implementation is not lowered until M3.10",
        ),
        (
            "struct P {\n    public X: int;\n}\nextension<T> (p: P) {\n    Twice(): int => p.X + p.X;\n}\n",
            |_| BodyOwner::Extension(0, 1),
            "UsersApi.extension(P).Twice: an extension member of a generic block is not lowered until M3.9",
        ),
        (
            "extension (v: int) {\n    async Twice(): int => v + v;\n}\n",
            |_| BodyOwner::Extension(0, 1),
            "UsersApi.extension(int).Twice: an async function is not lowered until M6.2",
        ),
        (
            "class C {\n    const K: int = 1;\n}\n",
            |l| l.initializer("C", "K"),
            "UsersApi.C.K: the initializer of a constant of a class is not lowered until M2.1",
        ),
        (
            "const A: int = default;\nconst B: int = A;\n",
            |l| l.owner("B"),
            "UsersApi.B: a constant is not lowered until M3.12",
        ),
        (
            "static S: int = 1;\n",
            |l| l.owner("S"),
            "UsersApi.S: the initializer of a static is not lowered until M3.13",
        ),
        (
            "Id<T>(move x: T): T => x;\n",
            |l| l.owner("Id"),
            "UsersApi.Id: a generic function is not lowered until M3.9",
        ),
        (
            "async Wait() {}\n",
            |l| l.owner("Wait"),
            "UsersApi.Wait: an async function is not lowered until M6.2",
        ),
        (
            "class C {\n    M() {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.C.M: a method of a class is not lowered until M2.1",
        ),
        (
            "class C {\n    X: int = 1;\n}\n",
            |l| l.initializer("C", "X"),
            "UsersApi.C.X: the initializer of a field of a class is not lowered until M2.1",
        ),
        (
            "struct B<T> {\n    M() {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.B.M: a method of a generic type is not lowered until M3.9",
        ),
        (
            "class C<T> {\n    M() {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.C.M: a method of a generic type is not lowered until M3.9",
        ),
        (
            "union U<T> { A, B;\n    M() {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.U.M: a method of a generic type is not lowered until M3.9",
        ),
        (
            "interface I<T> {\n    M() {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.I.M: a method of an interface is not lowered until M3.10",
        ),
        (
            "class C {}\nstruct B<T> {\n    static F(c: C) {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.B.F: a signature with a class type is not lowered until M2.1",
        ),
        (
            "struct B<T> {\n    X: int = 1;\n}\n",
            |l| l.initializer("B", "X"),
            "UsersApi.B.X: the initializer of a field of a generic type is not lowered until M3.9",
        ),
        (
            "struct B<T> {\n    X: int;\n    B(x: int) { X = x; }\n}\n",
            |l| l.member("B", 0),
            "UsersApi.B: a constructor of a generic type is not lowered until M3.9",
        ),
        (
            "enum Level { Low = 1, High = 2 }\n",
            |l| l.initializer("Level", "Low"),
            "UsersApi.Level.Low: the value of an enum member is not lowered until M3.2",
        ),
        (
            "class C {}\nstruct S {\n    X: C = new C();\n}\n",
            |l| l.initializer("S", "X"),
            "UsersApi.S.X: the initializer of a field with a class type is not lowered until M2.1",
        ),
        (
            "union U { A, B;\n    Get: int => 1;\n}\n",
            |l| l.initializer("U", "Get"),
            "UsersApi.U.Get: a getter of a union is not lowered until M3.1",
        ),
        (
            "interface I {\n    Get: int => 1;\n}\n",
            |l| l.initializer("I", "Get"),
            "UsersApi.I.Get: a getter of an interface is not lowered until M3.10",
        ),
        (
            "class C {\n    Get: int => 1;\n}\n",
            |l| l.initializer("C", "Get"),
            "UsersApi.C.Get: a getter is not lowered until M2.1",
        ),
        (
            "class C {}\nF(c: C) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a class type is not lowered until M2.1",
        ),
        (
            "class C {}\nF(): C => new C();\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a class type is not lowered until M2.1",
        ),
        (
            "F(a: int[]) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
        (
            "F(t: (int, int[])) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
        (
            "F(a: int?) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an option type is not lowered until M3.5",
        ),
        (
            "F(f: (int) => int) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a function type is not lowered until M2.11",
        ),
        (
            "struct B<T> {}\nF(b: B<int>) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a generic type is not lowered until M3.9",
        ),
        (
            "enum E { A, B }\nF(e: E) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an enum type is not lowered until M3.2",
        ),
        (
            "union U { A, B }\nF(u: U) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a union type is not lowered until M3.1",
        ),
        (
            "interface I {}\nF(i: I) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an interface type is not lowered until M3.10",
        ),
        (
            "interface I {}\nF(i: any I) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an interface value type is not lowered until M3.11",
        ),
        (
            "class C {}\nF(w: weak C) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a weak reference type is not lowered until M2.10",
        ),
        (
            "struct B<T> {\n    Get: int => 1;\n}\n",
            |l| l.initializer("B", "Get"),
            "UsersApi.B.Get: a getter of a generic type is not lowered until M3.9",
        ),
        (
            "struct B<T> {\n    static S: int = 1;\n}\n",
            |l| l.initializer("B", "S"),
            "UsersApi.B.S: the initializer of a static field is not lowered until M3.13",
        ),
        // A name the standard library promises waits for the milestone of
        // its row in the library's table, however it is reached.
        (
            "F(l: List<int>) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a type of the standard library is not lowered until M5.4",
        ),
        // `Literal` comes with the interpolation handlers that take it.
        (
            "F(text: Literal) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a type of the standard library is not lowered until \
             M3.17",
        ),
        (
            "F() {\n    Math.Max(1, 2);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a call of the standard library is not lowered until M5.8",
        ),
        (
            "F() {\n    Debug.Assert(true);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a call of the standard library is not lowered until M5.12",
        ),
        (
            "F() {\n    let r: Result<int, string> = Ok(1);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the local `r` with a type of the standard library is not lowered until \
             M3.7",
        ),
        (
            "using M = Std.Math;\nF() {\n    M.Max(1, 2);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a call of the standard library is not lowered until M5.8",
        ),
        (
            "using Std.Json;\nF() {\n    JsonValue.Parse(\"1\");\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a call of the standard library is not lowered until M5.10",
        ),
        // A member §15.6 promises on `Console` comes with console input.
        (
            "F() {\n    Console.Out.Flush();\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a call of the standard library is not lowered until M5.8",
        ),
        (
            "F(): string => Console.ReadLine();\n",
            |l| l.owner("F"),
            "UsersApi.F: a call of the standard library is not lowered until M5.8",
        ),
        (
            "F() {\n    let e = Console.Error;\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a value of the standard library is not lowered until M5.8",
        ),
        // A member of a value of a built-in type that no block declares
        // waits for what declares it: a generic block, an interface of
        // §8.5, the text of §15.2 or the numbers.
        (
            "extension<T> (n: int) {\n    GN: int => 4;\n}\nF() {\n    let g = 1.GN;\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a generic extension member is not lowered until M3.9",
        ),
        (
            "F() {\n    let c = 1.CompareTo(2);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a built-in interface is not lowered until M3.10",
        ),
        (
            "F(x: long) {\n    let e = x.Equals(2);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a built-in interface is not lowered until M3.10",
        ),
        (
            "F() {\n    let t = \"a\".Trim();\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a value of a built-in type is not lowered until M5.2",
        ),
        // `CompareTo` is a member §15.2 lists on `string`.
        (
            "F() {\n    let c = \"a\".CompareTo(\"b\");\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a value of a built-in type is not lowered until M5.2",
        ),
        (
            "F() {\n    let d = 'a'.IsDigit();\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a value of a built-in type is not lowered until M5.2",
        ),
        (
            "F(x: double) {\n    let r = x.Round();\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a value of a built-in type is not lowered until M5.3",
        ),
        (
            "F(b: bool) {\n    let r = b.Negate;\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a value of a built-in type is not lowered until M5.3",
        ),
        // A member of a built-in type itself.
        (
            "F() {\n    let m = int.MaxValue;\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a built-in type is not lowered until M5.3",
        ),
        (
            "F() {\n    let s = string.Join(\",\", \"a\");\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a member of a built-in type is not lowered until M5.2",
        ),
        (
            "struct P {\n    public X: int;\n    M(c: (int) => int) {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.P.M: a signature with a function type is not lowered until M2.11",
        ),
        (
            "F() {\n    G<T>(x: T): T => x;\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the generic local function `G` is not lowered until M3.9",
        ),
        (
            "F() {\n    G<T>() {}\n    G<int>();\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the generic local function `G` is not lowered until M3.9",
        ),
        (
            "F() {\n    G() {\n        H<T>() {}\n    }\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the generic local function `H` is not lowered until M3.9",
        ),
        (
            "F() {\n    async G() {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the async local function `G` is not lowered until M6.2",
        ),
        (
            "class C {}\nF() {\n    G(c: C) {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the local function `G` with a class type in its signature is not lowered until M2.1",
        ),
        (
            "F() {\n    G(): int? => 1;\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the local function `G` with an option type in its signature is not lowered until M3.5",
        ),
        (
            "F(): int[] => Todo();\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
        (
            "class C {}\nF(a: int[], c: C) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
        (
            "class C {}\nF(c: C, a: int[]) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
        (
            "class C {}\nF(c: C, d: C) {\n    G(e: C) {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a class type is not lowered until M2.1",
        ),
        (
            "class C {}\nF(t: (int[], C)) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
        (
            "class C {}\nF(t: (C, int[])) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
        (
            "struct B<T> {}\nF(a: B<int>[]) {}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a generic type is not lowered until M3.9",
        ),
        (
            "async F<T>() {}\n",
            |l| l.owner("F"),
            "UsersApi.F: an async function is not lowered until M6.2",
        ),
        (
            "F(a: int[]) {\n    G<T>() {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the generic local function `G` is not lowered until M3.9",
        ),
        (
            "F() {\n    async G<T>() {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the async local function `G` is not lowered until M6.2",
        ),
        (
            "class C {}\nF() {\n    H(c: C) {}\n    K(d: C) {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the local function `H` with a class type in its signature is not lowered until M2.1",
        ),
        (
            "class C {}\nF() {\n    G(a: int[]) {}\n    H(c: C) {}\n    K(d: C) {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the local function `G` with an array type in its signature is not lowered until M2.3",
        ),
        (
            "class C {}\nF() {\n    H(c: C) {}\n    G(a: int[]) {}\n    K(d: C) {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the local function `G` with an array type in its signature is not lowered until M2.3",
        ),
        (
            "struct B<T> {\n    struct In {\n        public X: T;\n        M(): int {\n            let a = this;\n            return 1;\n        }\n    }\n}\n",
            |l| l.owner("M"),
            "UsersApi.B.In.M: a method of a generic type is not lowered until M3.9",
        ),
        (
            "struct B<T> {\n    struct In {\n        public X: T;\n        Y: int = 1;\n    }\n}\n",
            |l| l.initializer("In", "Y"),
            "UsersApi.B.In.Y: the initializer of a field of a generic type is not lowered until M3.9",
        ),
        (
            "struct B<T> {\n    static Get: int => 1;\n}\n",
            |l| l.initializer("B", "Get"),
            "UsersApi.B.Get: a getter is not lowered until M2.1",
        ),
        (
            "struct B<T> {}\nstruct S {\n    public X: int;\n    Get: B<int> => Todo();\n}\n",
            |l| l.initializer("S", "Get"),
            "UsersApi.S.Get: a getter with a generic type is not lowered until M3.9",
        ),
        (
            "struct S {\n    public X: int;\n    Get: int? => 1;\n}\n",
            |l| l.initializer("S", "Get"),
            "UsersApi.S.Get: a getter with an option type is not lowered until M3.5",
        ),
        (
            "interface I {}\nstruct S {\n    public X: int;\n    Get: any I => Todo();\n}\n",
            |l| l.initializer("S", "Get"),
            "UsersApi.S.Get: a getter with an interface value type is not lowered until M3.11",
        ),
        (
            "interface I {}\nunion U { A, B;\n    Get: any I => Todo();\n}\n",
            |l| l.initializer("U", "Get"),
            "UsersApi.U.Get: a getter of a union with an interface value type is not lowered until M3.11",
        ),
        (
            "struct B<T> {}\nclass C {\n    X: B<int> = Todo();\n}\n",
            |l| l.initializer("C", "X"),
            "UsersApi.C.X: the initializer of a field of a class with a generic type is not lowered until M3.9",
        ),
        (
            "struct B<T> {}\nclass S {\n    S(b: B<int>) {}\n}\n",
            |l| l.member("S", 0),
            "UsersApi.S: a constructor with a generic type is not lowered until M3.9",
        ),
        (
            "interface I {}\nclass S {\n    S(b: any I) {}\n}\n",
            |l| l.member("S", 0),
            "UsersApi.S: a constructor with an interface value type is not lowered until M3.11",
        ),
        (
            "interface I {}\nstruct V {\n    public X: int;\n    static operator +(a: V, b: any I): V => a;\n}\n",
            |l| l.member("V", 0),
            "UsersApi.V.+: an operator with an interface value type is not lowered until M3.11",
        ),
        (
            "struct B<T> {}\nstruct V {\n    public X: int;\n    static operator +(a: V, b: B<int>): V => a;\n}\n",
            |l| l.member("V", 0),
            "UsersApi.V.+: an operator with a generic type is not lowered until M3.9",
        ),
        (
            "struct B<T> {}\nstruct S {\n    public X: int;\n    public this[b: B<int>]: int { get => X; }\n}\n",
            |l| l.member("S", 0),
            "UsersApi.S.this[]: an indexer with a generic type is not lowered until M3.9",
        ),
        (
            "struct S {\n    public X: int;\n    public this[i: int]: int { get => X; }\n}\n\
             struct B<T> {}\nstruct R {\n    public X: int;\n    public this[b: B<int>]: int { get => X; set {} }\n}\n",
            |l| l.member("R", 1),
            "UsersApi.R.this[]: an indexer with a generic type is not lowered until M3.9",
        ),
        (
            "enum E { A, B }\nconst K: E = E.A;\n",
            |l| l.owner("K"),
            "UsersApi.K: the initializer of a constant with an enum type is not lowered until M3.2",
        ),
        (
            "struct S {\n    public c: int?;\n}\nF(s: S): int => 1;\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an option type is not lowered until M3.5",
        ),
        (
            "class C {}\nstruct S {\n    public c: C;\n}\nF(): S => Todo();\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with a class type is not lowered until M2.1",
        ),
        (
            "struct P {\n    public c: int?;\n    static S: int = 1;\n}\nstruct S {\n    public p: P;\n}\nF(s: S): int => 1;\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an option type is not lowered until M3.5",
        ),
        (
            "struct S {\n    public s: S[];\n}\nF(s: S): int => 1;\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
        (
            "struct S {\n    public c: int?;\n}\nF() {\n    G(s: S) {}\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the local function `G` with an option type in its signature is not lowered until M3.5",
        ),
        (
            "struct S {\n    public c: int?;\n}\nF() {\n    let s: S = Todo();\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: the local `s` with an option type is not lowered until M3.5",
        ),
        (
            "struct S {\n    public c: int?;\n}\nstruct T {\n    public X: int;\n    M(s: S) {}\n}\n",
            |l| l.owner("M"),
            "UsersApi.T.M: a signature with an option type is not lowered until M3.5",
        ),
        (
            "class C {}\nstruct S {\n    public c: C;\n    public N: int;\n    public Get(): int => N;\n}\n",
            |l| l.owner("Get"),
            "UsersApi.S.Get: a method whose `this` holds a class type is not lowered until M2.1",
        ),
        (
            "class C {}\nstruct S {\n    public c: C;\n    public N: int;\n}\n\
             Mk(): S => Todo();\nUse(): int => Mk().N;\n",
            |l| l.owner("Use"),
            "UsersApi.Use: an expression with a class type is not lowered until M2.1",
        ),
        (
            "struct G<T> {\n    public struct In {\n        public N: int;\n    }\n    \
             static F(i: In): int => i.N;\n}\n",
            |l| l.owner("F"),
            "UsersApi.G.F: a signature with a generic type is not lowered until M3.9",
        ),
        (
            "interface IF {}\nstruct G<T> {\n    public struct In {\n        public i: any IF;\n        \
             M(): int => 1;\n    }\n}\n",
            |l| l.owner("M"),
            "UsersApi.G.In.M: a method whose `this` holds an interface value type is not lowered until M3.11",
        ),
        (
            "interface IF {}\nstruct B<T> {\n    public i: any IF;\n    M(): int => 1;\n}\n",
            |l| l.owner("M"),
            "UsersApi.B.M: a method whose `this` holds an interface value type is not lowered until M3.11",
        ),
        (
            "static K: $t = 1;\n",
            |l| l.owner("K"),
            "UsersApi.K: the initializer of a static with a spliced type is not lowered until M4.4",
        ),
        (
            "let d = \"a\" < \"b\";\n",
            |l| l.owner("top-level"),
            "top-level: an ordering of strings is not lowered until M5.2",
        ),
        (
            "F(a: string): bool => Todo() >= a;\n",
            |l| l.owner("F"),
            "UsersApi.F: an ordering of strings is not lowered until M5.2",
        ),
        (
            "struct P {\n    public X: int;\n}\nF(p: P, q: P): bool => p < q;\n",
            |l| l.owner("F"),
            "UsersApi.F: an ordering of structs is not lowered until M3.10",
        ),
        (
            "struct P : IEquatable<P> {\n    public X: int;\n    \
             public Equals(in other: P): bool => X == other.X;\n}\n\
             F(p: P, q: P): bool => p != q;\n",
            |l| l.owner("F"),
            "UsersApi.F: a comparison that calls a declared `Equals` is not lowered until M3.10",
        ),
        // The tuples differ in type, which comes later than the `Equals`.
        (
            "struct P : IEquatable<P> {\n    public X: int;\n    \
             public Equals(in other: P): bool => X == other.X;\n}\n\
             let t: (P, byte) = (new P { X = 1 }, 1);\nlet a = t == (new P { X = 1 }, 1);\n",
            |l| l.owner("top-level"),
            "top-level: a comparison of tuples of different types is not lowered until M3.12",
        ),
        // Options come later than the parameter modes.
        (
            "const K: int = 1;\nG(ref x: int, y: int? = 1): int => 1;\nF(): int => G(ref K);\n",
            |l| l.owner("F"),
            "UsersApi.F: a conversion to an option type is not lowered until M3.5",
        ),
        (
            "struct P : IEquatable<P> {\n    public X: int;\n    \
             public Equals(in other: P): bool => X == other.X;\n}\n\
             struct Q {\n    public p: P;\n}\nF(a: (Q, int), b: (Q, int)): bool => a == b;\n",
            |l| l.owner("F"),
            "UsersApi.F: a comparison that calls a declared `Equals` is not lowered until M3.10",
        ),
        (
            "let t: (byte, byte) = (1, 2);\nlet a = t == (1, 2);\n",
            |l| l.owner("top-level"),
            "top-level: a comparison of tuples of different types is not lowered until M3.12",
        ),
        (
            "F(t: (byte, byte)): bool => (1L, 2) != t;\n",
            |l| l.owner("F"),
            "UsersApi.F: a comparison of tuples of different types is not lowered until M3.12",
        ),
        (
            "Bump(ref x: int) {}\nBump(ref 1);\n",
            |l| l.owner("top-level"),
            "top-level: a `ref` argument that is not a place is not lowered until M2.4",
        ),
        (
            "Bump(ref x: int) {}\nF(n: int) {\n    L(): int => n;\n    Bump(ref L());\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a `ref` argument that is not a place is not lowered until M2.4",
        ),
        (
            "struct P {\n    public mut X: int;\n}\nBump(ref x: int) {}\nMk(): P => Todo();\n\
             F() {\n    Bump(ref Mk().X);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a `ref` argument that is not a place is not lowered until M2.4",
        ),
        (
            "struct P {\n    public mut X: int;\n    public mut Inc() { X += 1; }\n}\n\
             Mk(): P => Todo();\nF() {\n    Mk().Inc();\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a `mut` method called on a value that is not a place is not lowered until M2.4",
        ),
        // An element is a place, but MIR has none for it until indexers
        // come: borrowing one or a field of one by `ref` waits for them,
        // after the arrays of the signature. Inference resolves no method
        // on an element yet, so no `mut` receiver here is one.
        (
            "Bump(ref x: int) {}\nF(xs: int[]) {\n    Bump(ref xs[0]);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a `ref` argument or a `mut` receiver that is an element is not lowered \
             until M3.6",
        ),
        (
            "struct P {\n    public mut X: int;\n}\nBump(ref x: int) {}\n\
             F(ps: P[]) {\n    Bump(ref ps[0].X);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a `ref` argument or a `mut` receiver that is an element is not lowered \
             until M3.6",
        ),
        // With a `ref` argument that is not a place too, the element
        // still decides: indexers come after parameter modes.
        (
            "Two(ref x: int, ref y: int) {}\nF(xs: int[]) {\n    Two(ref xs[0], ref 1);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a `ref` argument or a `mut` receiver that is an element is not lowered \
             until M3.6",
        ),
        // Read, not borrowed, an element waits for the arrays alone.
        (
            "struct P {\n    public X: int;\n    public Show(): int => X;\n}\n\
             Look(in x: int) {}\nF(ps: P[], xs: int[]) {\n    ps[0].Show();\n    \
             Look(in xs[0]);\n}\n",
            |l| l.owner("F"),
            "UsersApi.F: a signature with an array type is not lowered until M2.3",
        ),
    ];
    for &(text, owner, message) in cases {
        assert_eq!(
            later_error(text, owner),
            format!("internal error lowering {message}"),
            "{text}"
        );
    }
}

#[test]
fn waiting_names_what_waits_its_milestone_and_its_place() {
    let text = "F(xs: int[]): int => 1;\nOne(): int => 1;\n";
    let l = lowered(text);
    let Some(waiting) = crate::waiting(&l.db, l.project, l.file, l.owner("F")) else {
        panic!("`F` waits for arrays");
    };
    assert_eq!(waiting.milestone, later::SHARED_OBJECTS);
    assert_eq!(
        format!(
            "{} is not lowered until {}",
            waiting.what, waiting.milestone
        ),
        "a signature with an array type is not lowered until M2.3"
    );
    // A declared function is shown at its name.
    let start = text.find('F').unwrap_or_default();
    assert_eq!(waiting.span, l.span_of(start, "F".len()));
    assert_eq!(
        crate::waiting(&l.db, l.project, l.file, l.owner("One")),
        &None
    );
}

#[test]
fn a_waiting_member_is_shown_at_its_code() {
    let l = lowered(LOWERED_LATER);
    let owner = l.initializer("P", "Get");
    let Some(waiting) = crate::waiting(&l.db, l.project, l.file, owner) else {
        panic!("a getter waits for classes");
    };
    assert_eq!(waiting.milestone.to_string(), "M2.1");
    let start = LOWERED_LATER.find("=> X").unwrap_or_default() + "=> ".len();
    assert_eq!(waiting.span, l.span_of(start, "X".len()));
}
