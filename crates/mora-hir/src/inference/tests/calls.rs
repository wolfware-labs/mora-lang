//! Calls: overloads, arguments, modes and defaults.

use super::*;

#[test]
fn a_call_of_a_local_function_with_params_is_not_checked() {
    // Its arguments are collected into a span later (D-137), so any
    // count of them is left to that check.
    let text = "F() {\n    Sum(params xs: int[]) {}\n    Sum(1, 2);\n    Sum();\n}\n";
    assert_eq!(reported(text), Vec::<String>::new());
    // Without `params`, the count is checked.
    let text = "F() {\n    Sum(xs: int[]) {}\n    Sum(1, 2);\n}\n";
    assert_eq!(reported(text), ["MR0205"]);
}

#[test]
fn a_call_has_the_return_type_of_what_it_calls() {
    let text = "Add(a: int, b: int): long => a + b;\nstruct P {\n    X: int;\n    \
                Get(): int => X;\n    static Make(): string => \"\";\n}\n\
                class C {\n    static Make(n: int): string => \"\";\n}\n\
                static Origin: P = new P { X = 1 };\nasync Later(): int => 1;\n\
                Id<T>(x: T): T => x;\nSum(params xs: int[]): int => 0;\n\
                let s = Add(1, 2);\nlet p = Origin;\nlet g = p.Get();\nlet h = Origin.Get();\n\
                let c = C.Make(1);\nlet l = Later();\nlet i = Id(1);\nlet m = Sum(1, 2);\n\
                let w = p.Make();\nlet o = Console.ReadLine();\n";
    assert_eq!(
        local_types(text),
        [
            "s: long",
            "p: P",
            "g: int",
            "h: int",
            "c: string",
            // Async, generic, `params`, static through a value, and the
            // standard library are not checked yet.
            "l: ?",
            "i: ?",
            "m: ?",
            "w: ?",
            "o: ?",
        ]
    );
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn arguments_are_checked_against_the_one_declaration() {
    let decls = "F(a: int, b: int = 2): int => a;\nB(x: byte) {}\n\
                 struct P {\n    X: int;\n    Set(v: int) {}\n}\n\
                 Local() {\n    G(x: byte): long => x;\n    let y: int = G(1);\n}\n";
    assert_eq!(reported(decls), ["MR0203"]);
    for (call, expected) in [
        ("let x = F(1);\nlet y = F(b: 3, a: 1);\nB(1);\n", vec![]),
        ("F(\"s\");\n", vec!["MR0203"]),
        ("B(300);\n", vec!["MR0010"]),
        ("F();\n", vec!["MR0205"]),
        ("F(1, 2, 3);\n", vec!["MR0205"]),
        ("F(c: 1);\n", vec!["MR0207"]),
        ("F(1, a: 2);\n", vec!["MR0207"]),
        ("F(a: 1, 2);\n", vec!["MR0207"]),
        ("F(a: 1, a: 2);\n", vec!["MR0207"]),
        ("F(p: 1, q: 2);\n", vec!["MR0207"]),
        ("UseP(p: P) {\n    p.Set(\"s\");\n}\n", vec!["MR0203"]),
    ] {
        let mut expected = expected;
        expected.insert(0, "MR0203");
        assert_eq!(reported(&format!("{decls}{call}")), expected, "{call}");
    }
    let messages = messages(&diagnostics_of(&format!("{decls}F();\nF(1, 2, 3);\nF(c: 1);\n"))[1..]);
    assert_eq!(
        messages,
        [
            "missing an argument for `a` in this call of `F(a: int, b: int = ...): int`",
            "too many arguments in this call of `F(a: int, b: int = ...): int`",
            "`F` has no parameter named `c`",
        ]
    );
}

#[test]
fn overload_resolution_picks_the_best_applicable_overload() {
    let decls = "O(x: int): int => 1;\nO(x: string): string => \"\";\n\
                 P(x: int): int => 1;\nP(x: long): string => \"\";\n\
                 Q(x: int, y: long) {}\nQ(x: long, y: int) {}\n\
                 D(x: int): int => 1;\nD(x: int, y: int = 0): string => \"\";\n";
    let text = format!(
        "{decls}let a = O(1);\nlet b = O(\"s\");\nlet c = P(1);\nlet d = P(1L);\n\
         let e = D(1);\nlet f = D(1, 2);\nlet u = O(Console.ReadLine());\n"
    );
    assert_eq!(
        local_types(&text),
        [
            "a: int",
            "b: string",
            "c: int",
            "d: string",
            "e: int",
            "f: string",
            "u: ?"
        ]
    );
    assert_eq!(reported(&text), Vec::<String>::new());
    let n = "let n = 1;\n";
    for (call, code) in [
        ("O(true);\n", "MR0205"),
        ("Q(1, 1);\n", "MR0206"),
        ("Q(n, n);\n", "MR0206"),
    ] {
        assert_eq!(reported(&format!("{decls}{n}{call}")), [code], "{call}");
    }
    let reported = diagnostics_of(&format!("{decls}O(true);\nQ(1, 1);\n"));
    assert_eq!(
        reported[0].message,
        "no overload of `O` takes these arguments"
    );
    assert_eq!(reported[0].secondary.len(), 2);
    assert_eq!(reported[1].message, "the call of `Q` is ambiguous");
    assert_eq!(reported[1].secondary.len(), 2);
}

#[test]
fn a_call_lists_three_candidates_and_counts_the_rest() {
    let overloads = |types: &[&str]| -> String {
        types
            .iter()
            .map(|ty| format!("W(x: {ty}) {{}}\n"))
            .collect()
    };
    let five = overloads(&["int", "long", "char", "bool", "string"]);
    let reported = diagnostics_of(&format!("{five}W(1, 2);\n"));
    assert_eq!(codes(&reported), ["MR0205"]);
    let listed: Vec<_> = reported[0]
        .secondary
        .iter()
        .map(|label| label.message.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(listed, ["`W(x: int)`", "`W(x: long)`", "`W(x: char)`"]);
    let note = reported[0].note.as_deref().unwrap_or_default();
    assert!(
        note.ends_with("; 2 more overloads of `W` are not listed"),
        "{note}"
    );
    // Three candidates are all listed, with no count.
    let three = overloads(&["int", "long", "char"]);
    let reported = diagnostics_of(&format!("{three}W(1, 2);\n"));
    assert_eq!(reported[0].secondary.len(), 3);
    let note = reported[0].note.as_deref().unwrap_or_default();
    assert!(!note.contains("not listed"), "{note}");
}

#[test]
fn an_ambiguous_call_lists_only_the_tied_overloads() {
    // An applicable overload that both tied ones beat is no candidate
    // of the ambiguity.
    let text = "Tie(x: int, f: long): int => 1;\nTie(x: long, f: int): int => 2;\n\
                Tie(x: long, f: long): string => \"\";\nlet a = Tie(2, 3);\n";
    let reported = diagnostics_of(text);
    assert_eq!(codes(&reported), ["MR0206"]);
    assert_eq!(
        reported[0].primary.message.as_deref(),
        Some("2 overloads fit equally well")
    );
    let listed: Vec<_> = reported[0]
        .secondary
        .iter()
        .filter_map(|label| label.message.as_deref())
        .collect();
    assert_eq!(
        listed,
        ["`Tie(x: int, f: long): int`", "`Tie(x: long, f: int): int`"]
    );
}

#[test]
fn an_ambiguous_call_whose_overloads_beat_each_other_in_a_cycle_lists_them_all() {
    // Each overload beats the next and loses to the one before, so none
    // is unbeaten: every applicable one is tied.
    let text = "F(a: byte, b: sbyte, c: ushort): int => 1;\n\
                F(a: ushort, b: byte, c: sbyte): int => 2;\n\
                F(a: sbyte, b: ushort, c: byte): int => 3;\n\
                let x = F(1, 1, 1);\nlet y: bool = x;\n";
    let reported = diagnostics_of(text);
    assert_eq!(codes(&reported), ["MR0206", "MR0203"]);
    assert_eq!(
        reported[0].primary.message.as_deref(),
        Some("3 overloads fit equally well")
    );
    assert_eq!(reported[0].secondary.len(), 3);
    assert_eq!(local_types(text)[0], "x: int");
}

/// Which declaration of `O`, counted from 0, the call of `O` in the
/// top-level statements of `text` calls, `None` when it is unresolved.
fn called_overload(text: &str) -> Option<usize> {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let call = body
        .exprs
        .iter()
        .find(|(_, expr)| {
            matches!(expr, Expr::Call { callee, .. }
            if matches!(&body.exprs[*callee], Expr::Path(path) if path.segments == ["O"]))
        })
        .map(|(id, _)| id)
        .unwrap();
    let Some(Callee::Item(called)) = inference.callee(call) else {
        return None;
    };
    item_tree(&db, file)
        .items()
        .filter(|(_, item)| item.name == "O")
        .position(|(idx, _)| Scope::file(project, file).item(idx) == called)
}

/// The parameter each argument of the call of `O` in the top-level
/// statements of `text` goes to.
fn bound_arguments(text: &str) -> Option<Vec<usize>> {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let body = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let call = body
        .exprs
        .iter()
        .find(|(_, expr)| {
            matches!(expr, Expr::Call { callee, .. }
            if matches!(&body.exprs[*callee], Expr::Path(path) if path.segments == ["O"]))
        })
        .map(|(id, _)| id)
        .unwrap();
    inference.arguments(call).map(<[usize]>::to_vec)
}

#[test]
fn the_parameter_of_each_argument_is_recorded() {
    let one = "O(a: int, b: int = 2, c: int = 3): int => a;\n";
    assert_eq!(
        bound_arguments(&format!("{one}let x = O(1, c: 5);\n")),
        Some(vec![0, 2])
    );
    assert_eq!(
        bound_arguments(&format!("{one}let x = O(c: 5, a: 1);\n")),
        Some(vec![2, 0])
    );
    let overloads = "O(x: int): int => 1;\nO(y: string, x: int): int => 2;\n";
    assert_eq!(
        bound_arguments(&format!("{overloads}let a = O(x: 1, y: \"s\");\n")),
        Some(vec![1, 0])
    );
    assert_eq!(bound_arguments(&format!("{one}let x = O();\n")), None);
}

#[test]
fn the_chosen_overload_is_recorded() {
    let text = "O(x: int): int => 1;\nO(x: string): string => \"\";\nlet a = O(\"s\");\n";
    assert_eq!(called_overload(text), Some(1));
}

#[test]
fn an_argument_marker_must_suit_the_parameter_mode() {
    let text = "Bump(ref x: int) {}\nRead(x: int) {}\nTake(move x: int) {}\n\
                var n = 1;\nBump(n);\nBump(in n);\nRead(ref n);\nRead(move n);\n\
                Take(n);\nTake(move n);\nRead(in n);\n";
    assert_eq!(reported(text), ["MR0205"; 4]);
    for diagnostic in diagnostics_of(text) {
        assert_eq!(
            diagnostic.fixes[0].applicability,
            mora_diag::Applicability::Review
        );
    }
    let fixed = apply_fixes(text);
    assert_eq!(fixed.edits, 4);
    assert_eq!(fixed.remaining, Vec::<String>::new());
    let expected = "Bump(ref n);\nBump(ref n);\nRead(n);\nRead(n);\n";
    assert!(fixed.text.contains(expected), "{}", fixed.text);
    // A local function's markers are checked against its modes too.
    assert_eq!(
        reported("F() {\n    G(x: int) {}\n    var n = 1;\n    G(ref n);\n}\n"),
        ["MR0205"]
    );
    assert_eq!(
        reported("F() {\n    G(ref x: int) {}\n    var n = 1;\n    G(n);\n    G(ref n);\n}\n"),
        ["MR0205"]
    );
}

#[test]
fn a_marker_fix_keeps_a_comment_and_needs_an_argument() {
    let fixed = apply_fixes("Read(x: int) {}\nvar n = 1;\nRead(move /* n */ n);\n");
    assert!(fixed.text.contains("Read(/* n */ n);"), "{}", fixed.text);
    // The parser reports the missing argument, so the call is not
    // checked and its marker reports nothing more.
    assert_eq!(
        reported("Read(x: int) {}\nRead(move );\n"),
        Vec::<String>::new()
    );
}

#[test]
fn calling_a_value_that_is_not_a_function_is_mr0208() {
    let text = "struct P {\n    X: int;\n}\nstatic Origin: P = new P { X = 1 };\n\
                const Max: int = 1;\nlet n = 1;\nn();\nlet p = Origin;\np.X();\n\
                Origin.X();\nMax();\n(1, 2)();\n";
    assert_eq!(reported(text), ["MR0208"; 5]);
    assert_eq!(
        messages(&diagnostics_of("let n = 1;\nn(2);\n")),
        ["cannot call a value of type `int`"]
    );
    // A getter has the type its body declares, and a method is called.
    // A static field, getter or constant called through a value is
    // `MR0155` once statics check it (D-152), and nothing before.
    let getters = "struct S {\n    public X: int;\n    public G: int => X;\n    \
                   public static K: int => 1;\n    public M(): int => X;\n    \
                   public static mut F: int = 1;\n    public const N: int = 2;\n}\n";
    for (call, expected) in [
        ("s.G();", vec!["MR0208"]),
        ("s.M();", vec![]),
        ("s.K();", vec![]),
        ("s.F();", vec![]),
        ("s.N();", vec![]),
        // A name neither the struct nor an extension block declares is
        // not found (§6.9).
        ("s.Nope();", vec!["MR0127"]),
    ] {
        let text = format!("{getters}H(s: S) {{\n    {call}\n}}\n");
        assert_eq!(reported(&text), expected, "{call}");
    }
    // Through the type, or by its bare name, a static member is checked
    // now: a getter or a constant of type `int` is not callable.
    // Through a value a static overload is not checked before statics,
    // and an instance overload is called as any method (D-152).
    let statics = "struct S {\n    public X: int;\n    public G: int => X;\n    \
                   public static K: int => 1;\n    public const N: int = 2;\n    \
                   public static S2(x: int): int => 1;\n    public S2(): int => X;\n}\n";
    for (call, expected) in [
        ("S.K();", vec!["MR0208"]),
        ("S.N();", vec!["MR0208"]),
        ("s.S2(1);", vec![]),
        ("s.S2();", vec![]),
        ("s.S2(1, 2);", vec![]),
    ] {
        let text = format!("{statics}H(s: S) {{\n    {call}\n}}\n");
        assert_eq!(reported(&text), expected, "{call}");
    }
    let bare = "struct S {\n    public X: int;\n    public G: int => X;\n    \
                F(): int {\n        G();\n        return 1;\n    }\n}\n";
    assert_eq!(reported(bare), ["MR0208"]);
    // Calls of unknown things, and arguments inside them, still work.
    let unknown = "let f = (x: int) => x;\nf(1);\nlet s: string = Console.ReadLine(!1);\n";
    assert_eq!(reported(unknown), ["MR0204"]);
}

#[test]
fn a_failed_call_still_types_its_literal_arguments() {
    let types = expr_types("F(a: int): int => a;\nF(1, 2);\n");
    assert!(types.contains(&"2: int".to_owned()), "{types:?}");
}

#[test]
fn named_argument_messages_say_what_is_wrong() {
    let text = "Greet(name: string, greeting: string = \"Hi\") {}\n\
                Greet(name: \"Ada\", name: \"Bo\");\nGreet(\"Ada\", name: \"Bo\");\n\
                Greet(greeting: \"Hi\", \"Ada\");\n";
    assert_eq!(
        messages(&diagnostics_of(text)),
        [
            "the argument `name` is named twice",
            "the parameter `name` is given by position and by name",
            "a positional argument after a named one",
        ]
    );
}

#[test]
fn a_local_function_default_value_is_its_own() {
    let text = "F() {\n    G(x: int, y: int = 1): int => x;\n    let z: string = G(1);\n}\n";
    assert_eq!(reported(text), ["MR0203"]);
}

#[test]
fn signatures_in_messages_show_modes_and_return_types() {
    let text = "Bump(ref x: int) {}\nTake(move x: int): int => x;\nRead(x: int) {}\n\
                var n = 1;\nBump(n);\nTake(in n);\nRead();\n";
    assert_eq!(
        messages(&diagnostics_of(text)),
        [
            "the argument for `ref x` in `Bump(ref x: int)` must be marked `ref`",
            "the parameter `x` of `Take(move x: int): int` does not take an argument marked `in`",
            "missing an argument for `x` in this call of `Read(x: int)`",
        ]
    );
}

#[test]
fn overloads_with_unknown_or_marked_arguments() {
    let decls = "O(x: int): int => 1;\nO(x: string): string => \"\";\n\
                 P(x: int): int => 1;\nP(x: long): string => \"\";\n\
                 R(x: double): int => 1;\nR(x: string): string => \"\";\n\
                 M(ref x: int): int => 1;\nM(x: string): string => \"\";\n\
                 struct S {\n    X: int;\n    Get(): int => X;\n}\n\
                 static Origin: S = new S { X = 1 };\n";
    let text = format!(
        "{decls}let g: int? = 1;\nlet a = O(g);\nlet b = P(Console.ReadLine());\nlet c = R(1.5);\n\
         var n = 1;\nlet d = M(ref n);\nlet s = Origin;\nlet e = s?.Get();\n"
    );
    assert_eq!(
        local_types(&text),
        [
            "g: _", "a: ?", "b: ?", "c: int", "n: int", "d: int", "s: S", "e: ?"
        ]
    );
    assert_eq!(reported(&text), Vec::<String>::new());
    assert_eq!(reported(&format!("{decls}var n = 1;\nM(n);\n")), ["MR0205"]);
}

#[test]
fn unknown_argument_leaves_overloads_unresolved() {
    let decls = "O(x: int, y: int): int => 1;\nO(x: long, y: string): string => \"\";\n\
                 P(x: int): int => 1;\nP(x: long): int => 2;\n";
    let text = format!(
        "{decls}let s: string = O(1, Console.ReadLine());\nlet t = O(1, Console.ReadLine());\n\
         let u = P(Console.ReadLine());\n"
    );
    assert_eq!(reported(&text), Vec::<String>::new());
    let types = local_types(&text);
    assert_eq!(types[1..], ["t: ?", "u: int"]);
}

#[test]
fn a_literal_prefers_its_natural_type() {
    let text = "A(x: int): int => 1;\nA(x: uint): string => \"\";\n\
                B(x: long): int => 1;\nB(x: float): string => \"\";\n\
                C(x: byte): string => \"\";\nC(x: int): int => 1;\n\
                D(x: float): string => \"\";\nD(x: double): int => 1;\n\
                E(x: byte): int => 1;\nE(x: short): string => \"\";\n\
                let a = A(1);\nlet b = B(1);\nlet c = C(1);\nlet d = D(0.1);\nlet e = E(1);\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(
        local_types(text),
        ["a: int", "b: int", "c: int", "d: int", "e: int"]
    );
}

#[test]
fn an_async_callee_is_not_checked() {
    let text = "async Later(ref x: int): int => 1;\nvar n = 1;\nlet a = Later(n);\n\
                let b = Later(\"s\", 2);\nF() {\n    async G(x: int): int => x;\n    G(\"s\");\n}\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(local_types(text)[1..], ["a: ?", "b: ?"]);
}

#[test]
fn named_argument_order_is_checked_for_every_call() {
    for text in [
        "Console.WriteLine(a: 1, 2);\n",
        "Id<T>(x: T): T => x;\nlet a = Id(x: 1, 2);\n",
    ] {
        assert_eq!(reported(text), ["MR0207"], "{text}");
    }
    assert_eq!(reported("let n = 1;\nn(a: 1, 2);\n"), ["MR0208", "MR0207"]);
}

#[test]
fn a_recovered_argument_list_is_not_checked() {
    for call in ["F(,1);\n", "F(1,,2);\n", "F(;\n", "F(1\n"] {
        assert_eq!(
            reported(&format!("F(a: int, b: int) {{}}\n{call}")),
            Vec::<String>::new(),
            "{call}"
        );
    }
}

#[test]
fn ref_is_offered_only_for_a_place_of_a_fitting_type() {
    let text = "Bump(ref x: int) {}\nstruct P {\n    X: int;\n}\nvar n = 1;\n\
                Bump(\"s\");\nBump(n + 1);\nBump(n);\n";
    let fixes: Vec<_> = diagnostics_of(text)
        .iter()
        .filter(|d| d.code.to_string() == "MR0205")
        .map(|d| d.fixes.len())
        .collect();
    assert_eq!(fixes, [0, 0, 1]);
    assert_eq!(
        reported("Bump(ref x: int) {}\nBump(ref 1);\n"),
        Vec::<String>::new()
    );
}

#[test]
fn a_name_every_overload_takes_by_position_is_mr0207() {
    let text = "O(x: int) {}\nO(x: string) {}\nO(1, x: 2);\nO(y: 1);\n";
    assert_eq!(reported(text), ["MR0207", "MR0205"]);
}

#[test]
fn a_callee_has_its_own_type() {
    let types = expr_types("const Max: int = 1;\nMax();\n");
    assert!(types.contains(&"Max: int".to_owned()), "{types:?}");
}

#[test]
fn ranking_does_not_depend_on_declaration_order() {
    let text = "E(x: short): string => \"\";\nE(x: byte): int => 1;\nlet e = E(1);\n\
                H(x: int): int => 1;\nH(x: long): string => \"\";\n\
                let h: int = H(18446744073709551615 * 18446744073709551615);\n";
    assert_eq!(local_types(text), ["e: int", "h: int"]);
    // The value too large to compute is still reported once the
    // overload is chosen.
    assert_eq!(reported(text), ["MR0010"]);
}

#[test]
fn overloads_that_tie_are_ambiguous() {
    // Neither takes a default, and each fits one argument better.
    let text = "S(x: byte) {}\nS(x: sbyte) {}\nS(1);\n\
                Q(x: byte, y: short) {}\nQ(x: short, y: byte) {}\nQ(1, 1);\n";
    assert_eq!(reported(text), ["MR0206", "MR0206"]);
}

#[test]
fn an_argument_that_never_exists_leaves_overloads_unresolved() {
    // Every overload takes a value of the never type and none is better,
    // but the call never happens: no ambiguity is reported (D-137).
    let text = "O(x: int): int => 1;\nO(x: string): int => 2;\nlet a = O(Todo());\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(called_overload(text), None);
    let text = "O(x: int, y: int) {}\nO(x: string, y: int) {}\nO(Todo(), \"s\");\n";
    assert_eq!(reported(text), ["MR0205"]);
}

#[test]
fn the_one_applicable_overload_is_called_whatever_the_other_arguments() {
    let text = "O(x: int, y: byte): int => 1;\nO(x: string, y: byte): string => \"\";\n\
                let a = O(Console.ReadLine(), 300);\n";
    // No overload takes `300` as its `byte`, whatever the argument of
    // unknown type is, so the call is MR0205.
    assert_eq!(reported(text), ["MR0205"]);
    let text = "O(x: int, y: byte): int => 1;\nO(x: string, y: string): string => \"\";\n\
                let a = O(Console.ReadLine(), 1);\n";
    assert_eq!(called_overload(text), Some(0));
    assert_eq!(local_types(text), ["a: int"]);
    // Two applicable overloads leave the call unresolved.
    let text = "O(x: int, y: int): int => 1;\nO(x: string, y: int): int => 2;\n\
                let a = O(Console.ReadLine(), 1);\n";
    assert_eq!(called_overload(text), None);
}

#[test]
fn an_unknown_parameter_type_leaves_overloads_unresolved() {
    let text = "F(x: long): int => 1;\nF(x: int?): string => \"\";\nvar n = 1;\n\
                let s: string = F(n);\nG(x: int): int => 1;\nG(x: List<int>): int => 2;\n\
                let g = G(1);\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(local_types(text), ["n: int", "s: string", "g: int"]);
}

#[test]
fn a_ref_argument_has_exactly_its_parameter_type() {
    let text = "Bump(ref x: long) {}\nvar n = 1;\nBump(ref n);\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0203"]);
    assert!(found[0].fixes.is_empty());
    assert_eq!(
        found[0].note.as_deref(),
        Some(
            "a `ref` argument is the caller's place itself, which the function reads and \
             writes, so it has exactly the parameter's type"
        )
    );
    // Without `ref`, the marker and the type are both wrong, and `ref`
    // alone would not fix it, so it is not offered.
    let missing = diagnostics_of("Bump(ref x: long) {}\nvar n = 1;\nBump(n);\n");
    assert_eq!(codes(&missing), ["MR0205", "MR0203"]);
    assert!(missing[0].fixes.is_empty());
    let overloads = "R(ref x: long): int => 1;\nR(ref x: int): string => \"\";\n\
                     Read(x: long): int => 1;\nvar n = 1;\nlet r = R(ref n);\n\
                     let i = Read(in n);\n";
    assert_eq!(local_types(overloads)[1..], ["r: string", "i: int"]);
    assert_eq!(reported(overloads), Vec::<String>::new());
}

#[test]
fn a_recovered_argument_list_keeps_an_agreed_type() {
    let text = "F(a: int, b: int): int => a;\nO(x: int): int => 1;\nO(x: string): string => \"\";\n\
                let a = F(,1);\nlet o = O(,1);\n";
    assert_eq!(reported(text), Vec::<String>::new());
    // The parser reported the call's mistake, so the call of overloads
    // that return different types has the error type (§14.5).
    assert_eq!(local_types(text), ["a: int", "o: {error}"]);
    // The order of named arguments and what is called are checked still.
    assert_eq!(reported("F(a: int, b: int) {}\nF(b: 1, 2,\n"), ["MR0207"]);
    assert_eq!(
        reported("F(a: int, b: int) {}\nF(a: 1,\n"),
        Vec::<String>::new()
    );
    assert_eq!(reported("let n = 1;\nn(,1);\n"), ["MR0208"]);
    // An unclosed list after a missing argument ends with only that one.
    let dumped = {
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", "F(a: int) {}\nF(1,\n")]);
        hir_dump(&db, project, file_named(&db, project, "src/Program.mr"))
    };
    assert!(dumped.contains("(1, <missing>);"), "{dumped}");
}

#[test]
fn ref_is_offered_only_for_known_types() {
    let text = "Bump(ref x: int?) {}\nTake(ref x: int) {}\nvar n: int? = 1;\nBump(n);\n\
                var u = Console.ReadLine();\nTake(u);\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0205", "MR0205"]);
    assert!(found.iter().all(|d| d.fixes.is_empty()), "{found:#?}");
}

#[test]
fn a_ref_parameter_with_a_default_is_mr0209() {
    for text in [
        "F(ref x: int = 1) {}\n",
        "struct S {\n    public M(ref x: int = 1) {}\n}\n",
        "F() {\n    G(ref x: int = 1) {}\n}\n",
        "F(a: int, ref x: int = 1, b: int = 2) {}\n",
        "F(ref x: int = 1, ref y: int = 2) {}\n",
    ] {
        let found = reported(text);
        assert!(
            found.iter().all(|code| code == "MR0209"),
            "{text}: {found:?}"
        );
        assert!(!found.is_empty(), "{text}");
    }
    assert_eq!(
        reported("F(ref x: int = 1, ref y: int = 2) {}\n"),
        ["MR0209"; 2]
    );
    // Other modes and parameters without a default are fine.
    for text in [
        "F(x: int = 1) {}\n",
        "F(in x: int = 1) {}\n",
        "F(ref x: int) {}\n",
        "F(move x: string) {}\n",
        "F() {\n    G(ref x: int, y: int = 1) {}\n}\n",
    ] {
        assert_eq!(reported(text), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn a_ref_default_message_says_what_goes_wrong() {
    let text = "F(ref x: int = 1) {}\n";
    let d = only_diagnostic(text);
    assert_eq!(
        d.message,
        "the `ref` parameter `x` cannot have a default value, because every call must pass a variable it can change"
    );
    assert_eq!(
        d.primary.message.as_deref(),
        Some("this default cannot be passed by `ref`")
    );
    let at = usize::from(d.primary.span.range.start());
    assert_eq!(&text[at..at + 1], "1");
    assert_eq!(
        d.note.as_deref(),
        Some("a `ref` argument is a variable the function changes, and a default is a fixed value")
    );
    let messages: Vec<_> = d.fixes.iter().map(|fix| fix.message.as_str()).collect();
    assert_eq!(messages, ["remove the default value", "remove `ref`"]);
    for fix in &d.fixes {
        assert_eq!(fix.applicability, mora_diag::Applicability::Review);
    }
}

#[test]
fn the_fixes_of_a_ref_default_remove_the_default_or_ref() {
    let text = "F(a: int, ref x: int = 1, b: int = 2) {}\n\
                G() {\n    H(ref  y: string  =  \"s\") {}\n}\n";
    let diagnostics = diagnostics_of(text);
    assert_eq!(diagnostics.len(), 2);
    let apply = |index: usize| {
        let mut fixed = text.to_owned();
        let mut edits: Vec<_> = diagnostics
            .iter()
            .flat_map(|d| d.fixes[index].edits.clone())
            .collect();
        edits.sort_by_key(|edit| std::cmp::Reverse(edit.span.range.start()));
        for edit in edits {
            fixed.replace_range(
                std::ops::Range::<usize>::from(edit.span.range),
                &edit.replacement,
            );
        }
        fixed
    };
    let no_default = apply(0);
    assert!(
        no_default.contains("F(a: int, ref x: int, b: int = 2) {}"),
        "{no_default}"
    );
    assert!(no_default.contains("H(ref  y: string) {}"), "{no_default}");
    let no_ref = apply(1);
    assert!(
        no_ref.contains("F(a: int, x: int = 1, b: int = 2) {}"),
        "{no_ref}"
    );
    assert!(no_ref.contains("H(y: string  =  \"s\") {}"), "{no_ref}");
    assert_eq!(reported(&no_default), Vec::<String>::new());
    assert_eq!(reported(&no_ref), Vec::<String>::new());
}
