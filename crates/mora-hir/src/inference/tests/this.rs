//! `this`, and the instance members a body without one names.

use super::*;

/// The one diagnostic `text` reports, which points at `used`, the
/// first text of the instance member or `this` it is about, and offers
/// no fix (`MR0149`, `MR0152`).
fn instance_use(text: &str, used: &str) -> mora_diag::Diagnostic {
    let d = only_diagnostic(text);
    let at = usize::from(d.primary.span.range.start());
    assert_eq!(&text[at..at + used.len()], used);
    assert_eq!(d.fixes.len(), 0);
    d
}

#[test]
fn this_is_the_struct_a_method_is_declared_in() {
    let decls = "struct P {\n    X: int;\n    Get(): int => this.X;\n    \
                 Same(): P => this;\n}\nclass C {\n    M(): int => this.Y;\n}\n";
    assert_eq!(reported(decls), Vec::<String>::new());
    assert_eq!(
        reported("struct P {\n    X: int;\n    Get(): string => this.X;\n}\n"),
        ["MR0203"]
    );
}

#[test]
fn a_static_member_has_no_this() {
    let head = "struct S {\n    public X: int;\n    public Y: int => X;\n    \
                Get(): int => X;\n";
    for member in [
        "public static Run(): int => X;",
        "public static Run(): int => this.X;",
        "public static Run(): int { return X; }",
        "static Run(): int { G(): int => X; return G(); }",
        "static Run(): int { var f = () => X; return f(); }",
        "static Run(): int => Y;",
        "static Run(): int => Get();",
        "static Run(): int => this.Get();",
        "static Run(): int => X.CompareTo(1);",
        "static T: int = X;",
    ] {
        let text = format!("{head}    {member}\n}}\n");
        assert_eq!(reported(&text), ["MR0149"], "{text}");
    }
    // A static member reads what belongs to the type, and an instance
    // member reads its own fields.
    let text = "struct S {\n    public X: int;\n    static N: int = 1;\n    \
                static Twice(k: int): int => k * 2;\n    \
                static Run(): int { G(): int => N + Twice(N); return G(); }\n    \
                Get(): int => X + N + Twice(X);\n}\n";
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn operators_and_static_implementations_have_no_this() {
    let head = "interface IMake {\n    static abstract Make(): int;\n}\n\
                interface IUnit {\n    static abstract Unit: int;\n}\n\
                struct S : IMake, IUnit {\n    public X: int;\n";
    for member in [
        "public static operator -(a: S): S => this;",
        "public static operator +(a: S, b: S): S { return this; }",
        "static IMake.Make(): int => X;",
        "static IUnit.Unit: int => X;",
    ] {
        let text = format!("{head}    {member}\n}}\n");
        assert_eq!(reported(&text), ["MR0149"], "{text}");
    }
}

#[test]
fn a_static_member_cannot_name_an_instance_method_group() {
    let head = "struct S {\n    public X: int;\n    Get(): int => X;\n    \
                static Take(f: () => int): int => 1;\n";
    for member in [
        "static Run() { var f = Get; }",
        "static Run(): int => Take(Get);",
        "static Run(): (() => int) => Get;",
        "static Run() { var f = () => Get; }",
    ] {
        let text = format!("{head}    {member}\n}}\n");
        assert_eq!(reported(&text), ["MR0149"], "{text}");
    }
    // Every overload has a receiver.
    let text =
        format!("{head}    Get(k: int): int => k;\n    static Run() {{ var f = Get; }}\n}}\n");
    assert_eq!(reported(&text), ["MR0149"], "{text}");
    // A static method group, and overloads of which one is static: no
    // pick is recorded for a method group, so it is reported only when
    // every overload needs a value.
    for member in [
        "static Twice(): int => 2;\n    static Run(): int => Take(Twice);",
        "static Get(k: int): int => k;\n    static Run() { var f = Get; }",
    ] {
        let text = format!("{head}    {member}\n}}\n");
        assert_eq!(reported(&text), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn an_initializer_cannot_name_an_instance_method_group() {
    let head = "struct S {\n    public X: int;\n    Get(): int => X;\n    \
                static Take(f: () => int): int => 1;\n    static Twice(): int => 2;\n";
    for field in ["public Z: int = Take(Get);", "public F: (() => int) = Get;"] {
        let text = format!("{head}    {field}\n}}\n");
        assert_eq!(reported(&text), ["MR0152"], "{text}");
    }
    let text = format!("{head}    public Z: int = Take(Twice);\n}}\n");
    assert_eq!(reported(&text), Vec::<String>::new(), "{text}");
}

#[test]
fn a_nested_type_has_no_value_of_the_type_around_it() {
    let head = "struct S {\n    public mut X: int;\n    public Y: int => X;\n    \
                Get(): int => X;\n    static N: int = 1;\n    \
                struct In {\n        public Z: int;\n";
    for member in [
        "R(): int => X;",
        "R(): int => Y;",
        "R(): int => Get();",
        "R() { var f = Get; }",
        "mut R() { X = 1; }",
        "public W: int => X;",
        "public W: int = X;",
        "public F: (() => int) = Get;",
        "R(): int { G(): int => X; return G(); }",
        "R(): int { var f = () => X; return f(); }",
        "static R(): int => X;",
        "static R(): int => Get();",
    ] {
        let text = format!("{head}        {member}\n    }}\n}}\n");
        assert_eq!(reported(&text), ["MR0149"], "{text}");
    }
    // The nested type's own members and `this`, the static members
    // around it, and locals and parameters that take a field's name.
    for member in [
        "R(): int => Z + this.Z + N;",
        "R(X: int): int => X;",
        "R(): int { var X = 1; return X; }",
        "R(): int => [1].Count((X) => X > 0);",
    ] {
        let text = format!("{head}        {member}\n    }}\n}}\n");
        assert_eq!(reported(&text), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn a_nested_type_that_uses_the_type_around_it_says_what_it_uses() {
    let head = "struct Outer {\n    public X: int;\n    Get(): int => X;\n    \
                struct Inner {\n";
    let [field, method, from_static] = [
        ("R(): int => X;", "X"),
        ("R(): int => Get();", "Get"),
        ("static R(): int => X;", "X"),
    ]
    .map(|(member, used)| {
        let d = instance_use(&format!("{head}        {member}\n    }}\n}}\n"), used);
        assert_eq!(
            d.note.as_deref(),
            Some(
                "a nested type is a type of its own: its members have no value of the \
                 type it is nested in"
            )
        );
        (d.message, d.primary.message.expect("label"))
    });
    assert_eq!(
        field,
        (
            "a member of `Inner` has no value of `Outer`, so it cannot use the instance \
             field `X`"
                .to_owned(),
            "needs a value of `Outer`".to_owned()
        )
    );
    assert_eq!(
        method.0,
        "a member of `Inner` has no value of `Outer`, so it cannot use the instance method `Get`"
    );
    assert_eq!(from_static, field);
}

#[test]
fn a_static_member_that_uses_this_says_what_it_uses() {
    let head = "struct S {\n    public X: int;\n    public Y: int => X;\n    \
                Get(): int => X;\n";
    let [field, getter, method, this] = [
        ("static Run(): int => X;", "X"),
        ("static Run(): int => Y;", "Y"),
        ("static Run(): int => Get();", "Get"),
        ("static Run(): S => this;", "this"),
    ]
    .map(|(member, used)| {
        let d = instance_use(&format!("{head}    {member}\n}}\n"), used);
        assert_eq!(
            d.note.as_deref(),
            Some("a `static` member belongs to the type, not to a value of it")
        );
        (d.message, d.primary.message.expect("label"))
    });
    assert_eq!(
        field,
        (
            "a static member has no `this`, so it cannot use the instance field `X`".to_owned(),
            "needs a value of the type".to_owned()
        )
    );
    assert_eq!(
        getter.0,
        "a static member has no `this`, so it cannot use the instance getter `Y`"
    );
    assert_eq!(
        method.0,
        "a static member has no `this`, so it cannot use the instance method `Get`"
    );
    assert_eq!(this.0, "a static member has no `this`");
    assert_eq!(this.1, "there is no value of the type here");
}

#[test]
fn an_initializer_has_no_this() {
    let head = "struct S {\n    public X: int;\n    public Y: int => X;\n    \
                Get(): int => X;\n    const K: int = 4;\n    static N: int = 5;\n    \
                static Twice(k: int): int => k * 2;\n";
    for field in [
        "public Z: int = X;",
        "public Z: int = Y;",
        "public Z: int = this.X;",
        "public Z: int = Get();",
        "public Z: int = this.Get();",
        "public Z: int = X + 1;",
        "public Z: int = (() => X)();",
        "public Z: int = (() => { G(): int => X; return G(); })();",
        "public Z: int = (() => { var f = () => this.X; return f(); })();",
    ] {
        let text = format!("{head}    {field}\n}}\n");
        assert_eq!(reported(&text), ["MR0152"], "{text}");
    }
    // Constants and static members belong to the type, and a field that
    // is not initialized reads nothing.
    let text = format!(
        "{head}    public Z: int = K + N + Twice(K);\n    \
         public W: int = (() => {{ G(): int => N; return G(); }})();\n    public V: int;\n}}\n"
    );
    assert_eq!(reported(&text), Vec::<String>::new(), "{text}");
}

#[test]
fn an_initializer_that_uses_this_says_what_it_uses() {
    let head = "struct S {\n    public X: int;\n    public Y: int => X;\n    \
                Get(): int => X;\n";
    let [field, getter, method, this] = [
        ("public Z: int = X;", "X"),
        ("public Z: int = Y;", "Y"),
        ("public Z: int = Get();", "Get"),
        ("public Z: int = this.X;", "this"),
    ]
    .map(|(member, used)| {
        let d = instance_use(&format!("{head}    {member}\n}}\n"), used);
        assert_eq!(
            d.note.as_deref(),
            Some(
                "an initializer runs for each field that `new T { ... }` leaves out, with \
                 no `this`; it may use constants and `static` members"
            )
        );
        (d.message, d.primary.message.expect("label"))
    });
    assert_eq!(
        field,
        (
            "the initializer of `Z` cannot use the instance member `X`: \
             initializers run before the value exists"
                .to_owned(),
            "the value does not exist yet".to_owned()
        )
    );
    assert!(getter.0.contains("the instance member `Y`"), "{getter:?}");
    assert!(method.0.contains("the instance member `Get`"), "{method:?}");
    assert_eq!(
        this,
        (
            "the initializer of `Z` cannot use `this`: initializers run before the value exists"
                .to_owned(),
            "there is no value of the type yet".to_owned()
        )
    );
}

#[test]
fn a_body_outside_every_type_has_no_this() {
    // A function in a namespace and the top-level statements (§4.2).
    let p = "struct P {\n    public X: int;\n    G(): int => this.X;\n}\n";
    for (text, expected) in [
        ("F() {\n    let a = this;\n}\n", vec!["MR0149"]),
        ("F(): int => this.X;\n", vec!["MR0149"]),
        ("let a = this;\n", vec!["MR0149"]),
        ("F() {\n    L(): int => this.X;\n}\n", vec!["MR0149"]),
        // A constant or a static declared in a namespace.
        ("const C2: int = this.X;\n", vec!["MR0149"]),
        ("static S2: int = this.X;\n", vec!["MR0149"]),
        ("", vec![]),
    ] {
        assert_eq!(reported(&format!("{p}{text}")), expected, "{text}");
    }
}
