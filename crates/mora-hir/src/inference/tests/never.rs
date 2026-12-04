//! The never type, and calls that do not return.

use super::*;

#[test]
fn the_never_type_converts_to_every_type_and_nothing_to_it() {
    let int = Ty::Primitive(Primitive::Int);
    for to in [int.clone(), Ty::String, Ty::UNIT, Ty::Never] {
        assert!(super::converts(&Ty::Never, &to), "{to:?}");
    }
    assert!(!super::converts(&int, &Ty::Never));
    assert!(!super::converts(&Ty::String, &Ty::Never));
    assert!(super::is_known(&Ty::Never));
}

#[test]
fn a_diverging_call_has_the_never_type() {
    let text = "let c = 1 < 2;\nlet x = Todo();\nlet y: int = panic(\"no\");\n\
                let a = c && Todo();\nlet b = Unreachable() || c;\nlet n = 1 + Todo();\n\
                let k = c ? 1 : Todo();\nlet j = c ? Todo() : 2L;\nlet m = !Todo();\n\
                let s = Std.Todo();\nlet t = -Todo();\nlet u = Todo() << 1;\n\
                let w = Todo() == 1;\nlet v = K.Todo();\n\
                let p = Todo() == Todo();\nlet q = Todo() + Todo();\n\
                struct K {\n    static Todo(): int => 1;\n}\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(
        local_types(text),
        [
            "c: bool", "x: !", "y: int", "a: bool", "b: bool", "n: int", "k: int", "j: long",
            "m: bool", "s: !", "t: !", "u: !", "w: bool", "v: int", "p: bool", "q: !",
        ]
    );
    // A value that never exists is never converted.
    assert_eq!(conversions(text), Vec::<String>::new());
}

#[test]
fn only_the_panics_of_std_diverge() {
    // A function of the project named as one of Std's comes first and
    // returns; the one of Std still diverges by its declaration.
    let text = "let x = Todo();\nlet y = Std.Todo();\nlet z = panic(\"a\");\n\
                let u = Unreachable();\nTodo(): int => 1;\npanic(s: string): long => 2L;\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(local_types(text), ["x: int", "y: !", "z: long", "u: !"]);
    // Without the standard library the name is not found.
    let db = TestDb::new();
    let text = "let x = Todo();\n";
    let project = db.project(
        "users-api",
        mora_span::ProjectKind::App,
        &[("src/Program.mr", text)],
        Vec::new(),
    );
    assert_eq!(codes(diagnostics(&db, project)), ["MR0127"]);
    let file = file_named(&db, project, "src/Program.mr");
    assert_eq!(
        types_of_locals(&db, project, file, BodyOwner::TopLevel),
        ["x: {error}"]
    );
}

/// The codes `text` reports and the types of its locals, in an app whose
/// standard library is `std`, built by hand.
fn with_std(std: &str, text: &str) -> (Vec<String>, Vec<String>) {
    let db = TestDb::new();
    let std = db.std_project(&[("src/Lib.mr", std)]);
    let dependency = mora_span::Dependency {
        name: STD.into(),
        project: std,
    };
    let project = db.project(
        "users-api",
        mora_span::ProjectKind::App,
        &[("src/Program.mr", text)],
        vec![dependency],
    );
    let file = file_named(&db, project, "src/Program.mr");
    (
        codes(diagnostics(&db, project)),
        types_of_locals(&db, project, file, BodyOwner::TopLevel),
    )
}

#[test]
fn a_call_of_a_no_return_function_has_the_never_type() {
    let std = "@NoReturn @Import(Lib = \"mora_rt\", Name = \"stop\")\n\
               public extern Stop();\npublic Go(): int => 1;\n\
               @NoReturn public Halt(n: int): int => n;\n\
               @NoReturn public Halt(s: string): int => 0;\n\
               @NoReturn public Mixed(n: int): int => n;\npublic Mixed(s: string): int => 0;\n";
    let text = "let c = 1 < 2;\nlet x: int = c ? 1 : Std.Stop();\nlet y = Stop();\n\
                let z = Go();\nlet h = Halt(1);\nlet m = Mixed(1);\nlet n = Mixed(\"a\");\n";
    let (reported, types) = with_std(std, text);
    assert_eq!(reported, Vec::<String>::new());
    assert_eq!(
        types,
        [
            "c: bool", "x: int", "y: !", "z: int", "h: !", "m: !", "n: int"
        ]
    );
    // A call with the wrong arguments says so, and still never returns.
    let (reported, types) = with_std(std, "let c = 1 < 2;\nlet k: int = c ? 1 : Stop(2);\n");
    assert_eq!(reported, ["MR0205"]);
    assert_eq!(types, ["c: bool", "k: int"]);
}

#[test]
fn a_call_of_a_no_return_extension_method_has_the_never_type() {
    // `@NoReturn` is for functions (§6.11): a getter that carries it
    // still gives its type.
    let std = "public extension (v: int) {\n    @NoReturn public Fail(): int => v;\n    \
               public Keep(): int => v;\n    @NoReturn public Got: int => v;\n}\n";
    let text = "let i = 1;\nlet a = i.Fail();\nlet b = i.Keep();\nlet g = i.Got;\n";
    let (reported, types) = with_std(std, text);
    assert_eq!(reported, Vec::<String>::new());
    assert_eq!(types, ["i: int", "a: !", "b: int", "g: int"]);
}

#[test]
fn a_getter_or_a_value_marked_no_return_keeps_its_type() {
    // `@NoReturn` is for functions (§6.11): on a getter or a constant
    // it changes no type, whatever inference gives without it.
    let std = "public struct P {\n    public X: int;\n    @NoReturn public G: int => 1;\n    \
               @NoReturn public static S: int => 2;\n}\n\
               public interface I {\n    @NoReturn K: int => 1;\n}\n\
               @NoReturn public const C: int = 3;\n";
    let text = "let p = new P { X = 1 };\nlet g = p.G;\nlet s = P.S;\nlet c = C;\n\
                F(i: I): int => i.K;\n";
    let (reported, types) = with_std(std, text);
    assert_eq!(reported, Vec::<String>::new());
    assert!(!types.iter().any(|ty| ty.ends_with(": !")), "{types:?}");
    assert_eq!(
        (reported, types),
        with_std(&std.replace("@NoReturn ", ""), text)
    );
}

#[test]
fn a_call_of_a_no_return_local_function_has_the_never_type() {
    // The standard library alone may write `@NoReturn`.
    let text = "public F() {\n    @NoReturn L(): int => 1;\n    K(): int => 1;\n    \
                let a = L();\n    let b = K();\n}\n";
    let db = TestDb::new();
    let std = db.std_project(&[("src/Lib.mr", text)]);
    assert_eq!(codes(diagnostics(&db, std)), Vec::<String>::new());
    let file = file_named(&db, std, "src/Lib.mr");
    let f = crate::test_db::item_named(&db, std, file, "F");
    let types = types_of_locals(&db, std, file, BodyOwner::Item(f.item));
    assert_eq!(types, ["L: ?", "K: ?", "a: !", "b: int"]);
}

#[test]
fn a_member_index_or_method_of_the_never_type_has_the_never_type() {
    let text = "let a = Todo().Length;\nlet b = Todo()[0];\nlet c = Todo().Foo(1);\n\
                let d: int = Todo().X.Y;\nlet e = panic(\"no\")[Todo()];\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(
        local_types(text),
        ["a: !", "b: !", "c: !", "d: int", "e: !"]
    );
    assert_eq!(conversions(text), Vec::<String>::new());
}
