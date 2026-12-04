//! Members read or called through a value, and hidden members.

use super::*;

#[test]
fn members_and_extension_functions_return_their_own_type() {
    let mismatches = |text: &str| {
        codes(&diagnostics_of(text))
            .into_iter()
            .filter(|code| code == "MR0203")
            .count()
    };
    let member = "interface I {\n    M(): int;\n    N(): int;\n}\nclass C : I {\n    \
                  I.M(): int {\n        return \"x\";\n    }\n    \
                  async I.N(): int {\n        return \"x\";\n    }\n}\n";
    assert_eq!(mismatches(member), 2);
    let extension = "struct S {\n    X: int;\n}\nextension (s: S) {\n    \
                     F(): int => \"x\";\n    G() {\n        return 1;\n    }\n    \
                     H(): int {\n        return 1;\n    }\n    \
                     async K(): int {\n        return \"x\";\n    }\n}\n";
    assert_eq!(mismatches(extension), 3);
}

/// The locals of the function `F` of `program`, as [`types_of_locals`]
/// shows them, and the codes the app reports, with `store` beside it as
/// `src/Store/S.mr`, whose types `program` names as `UsersApi.Store`.
fn locals_beside_store(program: &str, store: &str) -> (Vec<String>, Vec<String>) {
    let db = TestDb::new();
    let project = app(
        &db,
        &[("src/Program.mr", program), ("src/Store/S.mr", store)],
    );
    let file = file_named(&db, project, "src/Program.mr");
    let f = item_tree(&db, file)
        .items()
        .find(|(_, data)| data.name == "F")
        .map(|(item, _)| item)
        .unwrap();
    (
        types_of_locals(&db, project, file, BodyOwner::Item(f)),
        codes(diagnostics(&db, project)),
    )
}

#[test]
fn a_call_of_hidden_methods_keeps_the_type_they_return() {
    let store = "public struct S {\n    public X: int;\n    private Secret(): int => 1;\n    \
                 private Secret(a: int): int => a;\n    private Mixed(): int => 1;\n    \
                 private Mixed(a: int): string => \"\";\n}\n";
    let program = "F(s: UsersApi.Store.S) {\n    let a = s.Secret();\n    let b = s.Mixed();\n    \
                   let c: bool = a;\n    let d: bool = b;\n}\n";
    let (locals, found) = locals_beside_store(program, store);
    assert_eq!(
        locals,
        ["s: S", "a: int", "b: {error}", "c: bool", "d: bool"]
    );
    assert_eq!(found, ["MR0129", "MR0129", "MR0203"]);
}

#[test]
fn a_call_of_hidden_methods_not_checked_yet_keeps_no_type() {
    // An `async` or a generic method's call gives what its declared
    // return type does not say (D-137), so the call keeps no type, and
    // nothing is reported that making the methods visible would drop.
    let store = "public struct S {\n    public X: int;\n    \
                 private async Load(): int => 1;\n    private Id<T>(x: T): T => x;\n}\n";
    let program = "F(s: UsersApi.Store.S) {\n    let a = s.Load();\n    let b = s.Id(1);\n    \
                   let c: string = a;\n    let d: string = b;\n}\n";
    let (locals, found) = locals_beside_store(program, store);
    assert_eq!(
        locals,
        ["s: S", "a: {error}", "b: {error}", "c: string", "d: string"]
    );
    assert_eq!(found, ["MR0129", "MR0129"]);
}

#[test]
fn a_call_through_a_value_with_a_static_overload_keeps_no_type() {
    // A static method of the name may be what the call calls, which is
    // not checked before statics (D-137, D-152): the instance methods'
    // return type is not the call's, so nothing is reported through it.
    let store = "public struct S {\n    public X: int;\n    \
                 public M(a: int, b: int): int => a;\n    \
                 public static M(a: string, b: int): string => a;\n    \
                 private N(): int => 1;\n    \
                 public static N(t: string = \"\"): string => t;\n}\n";
    for (line, local, expected) in [
        ("let p = s.M(b: 1, \"x\");", "p: {error}", vec!["MR0207"]),
        ("let p = s.N();", "p: {error}", vec!["MR0129"]),
        // The parser reports the missing argument itself.
        ("let p = s.M(, 1);", "p: {error}", vec![]),
    ] {
        let program =
            format!("F(s: UsersApi.Store.S) {{\n    {line}\n    let q: string = p;\n}}\n");
        let (locals, found) = locals_beside_store(&program, store);
        assert_eq!(locals[1], local, "{line}");
        assert_eq!(found, expected, "{line}");
    }
}

#[test]
fn an_unresolved_call_through_a_value_with_a_static_overload_has_no_type() {
    // An argument of a type not known yet leaves the instance overloads
    // unresolved (D-137), and a static overload may take it too
    // (D-152): the return type the instance overloads share is not the
    // call's.
    let store = "public struct S {\n    public X: int;\n    \
                 public M(a: int, b: int): int => a;\n    \
                 public M(a: bool, b: int): int => b;\n    \
                 public static M(a: string, b: int): string => a;\n}\n";
    let program = "F(s: UsersApi.Store.S) {\n    let p = s.M(Console.ReadLine(), 1);\n    \
                   let q: string = p;\n}\n";
    let (locals, found) = locals_beside_store(program, store);
    assert_eq!(locals[1], "p: ?");
    assert_eq!(found, Vec::<String>::new());
    // One instance method that takes the call only because an
    // argument's type is not known yet leaves it to statics as well;
    // with every argument's type known, the instance method is called.
    let store = "public struct S {\n    public X: int;\n    \
                 public M(a: int, b: int): int => a;\n    \
                 public static M(a: string, b: int): string => a;\n}\n";
    for (call, local, expected) in [
        ("s.M(Console.ReadLine(), 1)", "p: ?", vec![]),
        ("s.M(1, 1)", "p: int", vec!["MR0203"]),
    ] {
        let program =
            format!("F(s: UsersApi.Store.S) {{\n    let p = {call};\n    let q: string = p;\n}}\n");
        let (locals, found) = locals_beside_store(&program, store);
        assert_eq!(locals[1], local, "{call}");
        assert_eq!(found, expected, "{call}");
    }
}

#[test]
fn a_call_through_a_value_waits_for_a_static_one_on_an_unknown_parameter() {
    // A parameter of a type not known yet, as an option today, fits any
    // argument (D-137): an instance overload that takes the call only
    // through one leaves it to a static overload too (D-152).
    let statics = "    public static M(a: string, b: int): string => a;\n}\n";
    for (methods, local) in [
        // Both overloads take the call, and are not ranked.
        (
            "    public M(a: int?, b: int): int => b;\n    \
             public M(a: string?, b: int): int => b;\n",
            "p: ?",
        ),
        // The second argument leaves one, which takes the first through
        // its option parameter.
        (
            "    public M(a: int?, b: int): int => b;\n    \
             public M(a: int?, b: bool): int => 1;\n",
            "p: ?",
        ),
    ] {
        let store = format!("public struct S {{\n    public X: int;\n{methods}{statics}");
        let program = "F(s: UsersApi.Store.S) {\n    let p = s.M(1, 1);\n    \
                       let q: string = p;\n}\n";
        let (locals, found) = locals_beside_store(program, &store);
        assert_eq!(locals[1], local, "{methods}");
        assert_eq!(found, Vec::<String>::new(), "{methods}");
    }
}

/// Each local of `F` in `program` beside `store` (as
/// [`locals_beside_store`]), whether each call in `F` has a callee, and
/// the codes the project reports.
fn calls_beside_store(program: &str, store: &str) -> (Vec<String>, Vec<bool>, Vec<String>) {
    let db = TestDb::new();
    let project = app(
        &db,
        &[("src/Program.mr", program), ("src/Store/S.mr", store)],
    );
    let file = file_named(&db, project, "src/Program.mr");
    let f = item_tree(&db, file)
        .items()
        .find(|(_, data)| data.name == "F")
        .map(|(item, _)| item)
        .unwrap();
    let owner = BodyOwner::Item(f);
    let body = body(&db, file, owner);
    let inference = infer(&db, project, file, owner);
    let calls = body
        .exprs
        .iter()
        .filter(|(_, expr)| matches!(expr, Expr::Call { .. }))
        .map(|(call, _)| inference.callee(call).is_some())
        .collect();
    (
        types_of_locals(&db, project, file, owner),
        calls,
        codes(diagnostics(&db, project)),
    )
}

#[test]
fn a_chosen_overload_through_a_value_waits_for_a_static_one_on_an_unknown_argument() {
    // An argument of the error type rules no overload out: the one
    // instance overload the other argument leaves is not called while a
    // static overload may take the call (D-152).
    let store = "public struct S {\n    public X: int;\n    \
                 public K(x: int, y: string): int => x;\n    \
                 public K(x: int, y: bool): int => x;\n    \
                 public static K(x: string, y: string): string => x;\n}\n";
    for (call, local, called, expected) in [
        ("s.K(cout, \"a\")", "a: ?", false, vec!["MR0127"]),
        ("s.K(1, \"a\")", "a: int", true, vec!["MR0203"]),
    ] {
        let program =
            format!("F(s: UsersApi.Store.S) {{\n    let a = {call};\n    let b: string = a;\n}}\n");
        let (locals, calls, found) = calls_beside_store(&program, store);
        assert_eq!(locals[1], local, "{call}");
        assert_eq!(calls, [called], "{call}");
        assert_eq!(found, expected, "{call}");
    }
}

#[test]
fn an_instance_method_that_does_not_take_a_known_argument_leaves_it_to_statics() {
    // Every type is known and the instance method is chosen, but its
    // parameter does not take the argument: the static overload may, so
    // the mistake is the static member named through a value, reported
    // with statics (D-152), and the call calls nothing.
    let store = "public struct S {\n    public X: int;\n    \
                 public M(a: int): int => a;\n    \
                 public static M(a: string): string => a;\n}\n";
    let program = "F(s: UsersApi.Store.S) {\n    let p = s.M(\"x\");\n    \
                   let q: string = p;\n}\n";
    let (locals, calls, found) = calls_beside_store(program, store);
    assert_eq!(locals[1], "p: ?");
    assert_eq!(calls, [false]);
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_literal_operation_of_a_call_left_to_statics_is_checked_once() {
    // An operation made only of literals whose parts the instance
    // parameter converts, in a call a static overload may take: the
    // call calls nothing and has no type, and what the instance check
    // recorded on the operation's parts is not recorded twice.
    let int_m = "public M(x: int): int => x;\n    \
                 public static M(x: string): string => x;";
    let k = "public K(x: int, y: string): int => x;\n    \
             public K(x: int, y: bool): int => x;\n    \
             public static K(x: string, y: string): string => x;";
    let string_m = "public M(a: string): int => 1;\n    \
                    public static M(a: bool): string => \"\";";
    let cases = [
        (int_m, "s.M(1 + 2.5)"),
        (k, "s.K(1 + 2.5, true)"),
        (k, "s.K(1 + 2.5, cout)"),
        (string_m, "s.M(1 + 1.5)"),
        (string_m, "s.M(3000000000 + 1)"),
    ];
    let found: Vec<_> = cases
        .iter()
        .map(|(methods, call)| {
            let store = format!("public struct S {{\n    public X: int;\n    {methods}\n}}\n");
            let program = format!("F(s: UsersApi.Store.S) {{\n    let a = {call};\n}}\n");
            let (locals, calls, codes) = calls_beside_store(&program, &store);
            format!("{call}: {} {calls:?} {codes:?}", locals[1])
        })
        .collect();
    assert_eq!(
        found,
        [
            "s.M(1 + 2.5): a: ? [false] []",
            "s.K(1 + 2.5, true): a: ? [false] []",
            "s.K(1 + 2.5, cout): a: ? [false] [\"MR0127\"]",
            "s.M(1 + 1.5): a: ? [false] []",
            "s.M(3000000000 + 1): a: ? [false] []",
        ]
    );
}

#[test]
fn members_after_a_value_and_optional_members() {
    let text = "struct P {\n    X: int;\n}\nstatic Origin: P = new P { X = 1 };\n\
                let p = Origin;\nlet v = p?.X;\nlet x = Origin.X;\n";
    assert_eq!(local_types(text), ["p: P", "v: ?", "x: int"]);
    assert_eq!(
        reported(&format!("{text}let s: string = Origin.X;\n")),
        ["MR0203"]
    );
}

#[test]
fn a_call_of_extension_methods_left_unchecked_names_them() {
    // A `params` method is checked with collections; a plain function
    // left so names no extension member.
    let text = "extension (v: int) {\n    public Sum(params xs: int[]): int => v;\n}\n\
                Many(params xs: int[]) {}\nlet s = 1.Sum(2);\nMany(3);\n";
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    let file = file_named(&db, project, "src/Program.mr");
    let hir = body(&db, file, BodyOwner::TopLevel);
    let inference = infer(&db, project, file, BodyOwner::TopLevel);
    let unchecked: Vec<usize> = hir
        .exprs
        .iter()
        .filter(|(_, expr)| matches!(expr, Expr::Call { .. }))
        .map(|(call, _)| inference.unchecked_extensions(call).len())
        .collect();
    assert_eq!(unchecked, [1, 0]);
}

#[test]
fn a_misspelled_member_suggests_a_visible_instance_member() {
    let suggested = |members: &str| {
        let text = format!(
            "struct P {{\n    public X: int;\n{members}}}\n\
             let p = new P {{ X = 1 }};\nlet n = p.Coutn;\n"
        );
        let found = diagnostics_of(&text);
        assert_eq!(found.len(), 1, "{text}: {found:#?}");
        found[0].fixes.first().map(|fix| fix.message.clone())
    };
    let count = Some("did you mean `Count`?".to_owned());
    assert_eq!(suggested("    public Count: int = 0;\n"), count);
    assert_eq!(suggested("    public Count(): int => 1;\n"), count);
    // A static member is named through the type.
    assert_eq!(suggested("    public static Count: int = 1;\n"), None);
    assert_eq!(suggested("    public static Count(): int => 1;\n"), None);
}

#[test]
fn a_method_must_be_visible_from_the_call() {
    let store = "public struct S {\n    public X: int;\n    private Secret(): int => 1;\n    \
                 Folder(): int => 2;\n    public Open(): int => 3;\n    \
                 Peek(other: S): int => other.Secret();\n}\n";
    let program = "F(s: UsersApi.Store.S) {\n    let a: string = s.Secret();\n    \
                   let b: string = s.Folder();\n    let c: string = s.Open();\n}\n";
    let db = TestDb::new();
    let project = app(
        &db,
        &[("src/Program.mr", program), ("src/Store/S.mr", store)],
    );
    let found = diagnostics(&db, project);
    // A hidden method's call keeps its return type (D-158), so the
    // `int` it gives a `string` is reported too.
    assert_eq!(
        codes(found),
        ["MR0203", "MR0129", "MR0203", "MR0129", "MR0203"]
    );
    assert_eq!(
        found[1].message,
        "`Secret` is private to the type that declares it"
    );
    assert_eq!(&program[found[1].primary.span.range], "Secret");
    // Inside its type, a private method is visible.
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", store)]);
    assert_eq!(codes(diagnostics(&db, project)), Vec::<String>::new());
}

#[test]
fn a_hidden_field_without_an_initializer_says_why_it_is_hidden() {
    for (modifier, why) in [
        ("private ", "is private to `S`"),
        ("", "is visible only in the folder that declares `S`"),
        ("file ", "is visible only in the file that declares `S`"),
    ] {
        let store = format!("public struct S {{\n    {modifier}X: int;\n}}\n");
        let program = "let s = new UsersApi.Store.S {};\n";
        let db = TestDb::new();
        let project = app(
            &db,
            &[("src/Program.mr", program), ("src/Store/S.mr", &store)],
        );
        let found = diagnostics(&db, project);
        assert_eq!(codes(found), ["MR0144"], "{store}");
        assert_eq!(found[0].message, "`S` cannot be created memberwise here");
        assert_eq!(
            found[0].primary.message,
            Some(format!("`X` has no initializer and {why}"))
        );
    }
}
