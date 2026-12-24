//! Creating structs: `new`, field initializers and constructors.

use super::*;

#[test]
fn the_initializer_of_a_struct_field_has_the_field_type() {
    assert_eq!(
        reported("struct P {\n    X: long = 7;\n    static S: int = 1;\n}\n"),
        Vec::<String>::new()
    );
    assert_eq!(reported("struct P {\n    X: string = 7;\n}\n"), ["MR0203"]);
    assert_eq!(
        reported("struct P {\n    static S: bool = 1;\n}\n"),
        ["MR0203"]
    );
}

const POINT: &str = "struct Point {\n    public X: int;\n    public Y: int;\n    \
                     Scaled(factor: int): Point => new Point { X = X * factor, Y = Y * factor };\n}\n";

#[test]
fn new_struct_has_the_struct_type() {
    let text = format!(
        "{POINT}let p = new Point {{ X = 3, Y = 4 }};\nlet x = p.X;\nlet q = p.Scaled(2);\n"
    );
    assert_eq!(local_types(&text), ["p: Point", "x: int", "q: Point"]);
    assert_eq!(reported(&text), Vec::<String>::new());
}

#[test]
fn initializer_converts_to_field_type() {
    let text = "struct S {\n    public L: long;\n}\nlet s = new S { L = 1 };\n";
    assert_eq!(local_types(text), ["s: S"]);
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn initializer_of_the_wrong_type_is_a_mismatch() {
    let text = "struct S {\n    public L: int;\n}\nlet s = new S { L = \"a\" };\n";
    assert_eq!(reported(text), ["MR0203"]);
}

#[test]
fn unknown_initializer_name_is_still_inferred() {
    let text = "struct S {\n    public L: int;\n}\nlet s = new S { L = 1, M = 2 };\n";
    assert_eq!(local_types(text), ["s: S"]);
}

/// A struct with an instance field of each kind of initializer, a
/// getter, a static field and a constant.
const SHAPE: &str = "struct Shape {\n    public Width: int;\n    public Height: int = 1;\n    \
                     public Area: int => Width * Height;\n    public static Count: int = 0;\n    \
                     public const Sides: int = 4;\n}\n";

/// The diagnostics of `new Shape { inits }` after [`SHAPE`].
fn shape_new(inits: &str) -> (String, Vec<mora_diag::Diagnostic>) {
    let text = format!("{SHAPE}let s = new Shape {{ {inits} }};\n");
    let found = diagnostics_of(&text);
    (text, found)
}

#[test]
fn a_name_that_is_not_an_instance_field_is_mr0147() {
    for (inits, name, message, label) in [
        (
            "Width = 1, Depth = 2",
            "Depth",
            "`Shape` has no field named `Depth`",
            "not a field of `Shape`",
        ),
        (
            "Width = 1, Area = 2",
            "Area",
            "`Area` is a getter of `Shape` and cannot be assigned",
            "a getter computes its value",
        ),
        (
            "Width = 1, Count = 2",
            "Count",
            "`Count` is a static field of `Shape`, not a field of its values",
            "belongs to the type",
        ),
        (
            "Width = 1, Sides = 2",
            "Sides",
            "`Sides` is a constant of `Shape`, not a field of its values",
            "belongs to the type",
        ),
    ] {
        let (text, found) = shape_new(inits);
        assert_eq!(codes(&found), ["MR0147"], "{inits}");
        let d = &found[0];
        assert_eq!(d.message, message);
        assert_eq!(d.primary.message.as_deref(), Some(label));
        assert_eq!(&text[d.primary.span.range], name);
        assert_eq!(
            d.note.as_deref(),
            Some("memberwise creation of `Shape` assigns the fields that each value holds")
        );
        assert!(d.fixes.is_empty(), "{inits}: {d:#?}");
    }
    // The value is still checked against nothing and inferred.
    let text = format!("{SHAPE}let s = new Shape {{ Width = 1, Depth = \"a\" }};\n");
    assert_eq!(reported(&text), ["MR0147"]);
}

#[test]
fn a_misspelled_field_suggests_an_unassigned_field() {
    let (text, found) = shape_new("Width = 1, Heigth = 2");
    assert_eq!(codes(&found), ["MR0147"]);
    assert_eq!(found[0].fixes.len(), 1);
    assert_eq!(found[0].fixes[0].message, "did you mean `Height`?");
    assert_eq!(
        found[0].fixes[0].applicability,
        mora_diag::Applicability::Review
    );
    let fixed = apply_fixes(&text);
    assert_eq!(fixed.remaining, Vec::<String>::new());
    assert!(fixed.text.contains("new Shape { Width = 1, Height = 2 }"));
    // A field already assigned is not suggested.
    let (_, found) = shape_new("Widht = 1, Width = 2");
    assert_eq!(codes(&found), ["MR0147"]);
    assert!(found[0].fixes.is_empty(), "{found:#?}");
}

#[test]
fn a_field_assigned_twice_is_mr0148() {
    let (text, found) = shape_new("Height = 1, Width = 2, Height = 3");
    assert_eq!(codes(&found), ["MR0148"]);
    let d = &found[0];
    assert_eq!(
        d.message,
        "memberwise creation of `Shape` assigns `Height` twice"
    );
    assert_eq!(d.primary.message.as_deref(), Some("assigned again here"));
    let at = text.rfind("Height").expect("the second name");
    assert_eq!(usize::from(d.primary.span.range.start()), at);
    assert_eq!(d.secondary.len(), 1);
    assert_eq!(
        d.secondary[0].message.as_deref(),
        Some("first assigned here")
    );
    assert_eq!(&text[d.secondary[0].span.range], "Height");
    assert!(d.secondary[0].span.range.start() < d.primary.span.range.start());
    assert_eq!(d.fixes.len(), 1);
    assert_eq!(d.fixes[0].message, "remove the repeated assignment");
    assert_eq!(d.fixes[0].applicability, mora_diag::Applicability::Review);
    let fixed = apply_fixes(&text);
    assert_eq!(fixed.remaining, Vec::<String>::new());
    assert!(fixed.text.contains("new Shape { Height = 1, Width = 2 }"));
    // Each repetition is reported, and its value still checked.
    let (_, found) = shape_new("Width = 1, Width = 2, Width = \"a\"");
    assert_eq!(codes(&found), ["MR0148", "MR0148", "MR0203"]);
}

#[test]
fn names_after_a_constructor_call_are_visible_instance_fields() {
    // The assignments are plain ones: a field may be assigned twice,
    // but a name must be an instance field the body sees.
    let text = "struct S {\n    public mut N: int;\n    public S(n: int) { N = n; }\n}\n\
                let s = new S(1) { N = 1, N = 2, M = 3 };\nlet t = new S(1) { Nn = 3 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0147", "MR0147"]);
    let d = &found[0];
    assert_eq!(d.message, "`S` has no field named `M`");
    assert_eq!(
        d.note.as_deref(),
        Some(
            "the assignments after a constructor call name the fields that each value of `S` holds"
        )
    );
    assert_eq!(found[1].fixes.len(), 1);
    assert_eq!(found[1].fixes[0].message, "did you mean `N`?");
    let text = "struct S {\n    public mut N: int;\n    private mut H: int;\n    \
                public S(n: int) { N = n; H = n; }\n}\n\
                let s = new S(1) { H = 2, N = \"a\" };\n";
    assert_eq!(reported(text), ["MR0129", "MR0203"]);
}

#[test]
fn a_hidden_field_assigned_twice_after_a_constructor_is_fixed_once() {
    // Both assignments are reported, and only the first carries the
    // fix, so applying every fix widens the field once.
    let text = "struct S {\n    private mut H: int;\n    public S(h: int) { H = h; }\n}\n\
                let s = new S(1) { H = 1, H = 2 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0129", "MR0129"]);
    assert_eq!(found[0].fixes.len(), 1, "{found:#?}");
    assert!(found[1].fixes.is_empty(), "{found:#?}");
    let fixed = apply_fixes(text);
    assert!(
        fixed.text.contains("    internal mut H: int;\n"),
        "{}",
        fixed.text
    );
    assert_eq!(reported(&fixed.text), Vec::<String>::new());
}

#[test]
fn after_a_constructor_an_assigned_field_is_still_suggested() {
    // A field may be assigned again after a constructor, so one already
    // assigned is still the closest field.
    let text = "struct P {\n    public mut X: int;\n    public P(x: int) { X = x; }\n}\n\
                let p = new P(1) { X = 1, Xx = 2 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0147"]);
    assert_eq!(found[0].fixes.len(), 1, "{found:#?}");
    assert_eq!(found[0].fixes[0].message, "did you mean `X`?");
}

#[test]
fn after_a_constructor_only_a_writable_field_is_suggested() {
    // The assignments after a constructor call may write only a field
    // declared `mut` without a write scope, so a read-only field, or one
    // with a write scope, is no fix for a misspelled name.
    for (field, suggested) in [
        ("public N: int;", false),
        ("public mut(private) N: int;", false),
        ("public mut N: int;", true),
    ] {
        let head = format!("struct S {{\n    {field}\n    public S() {{ N = 1; }}\n}}\n");
        let text = format!("{head}let s = new S() {{ Nn = 2 }};\n");
        let found = diagnostics_of(&text);
        assert_eq!(codes(&found), ["MR0147"], "{text}");
        if suggested {
            assert_eq!(found[0].fixes.len(), 1, "{found:#?}");
            assert_eq!(found[0].fixes[0].message, "did you mean `N`?");
        } else {
            assert!(found[0].fixes.is_empty(), "{found:#?}");
        }
        // The names in braces alone are checked as after the call.
        let text = format!("{head}let s = new S {{ Nn = 2 }};\n");
        let found = diagnostics_of(&text);
        assert_eq!(codes(&found), ["MR0153", "MR0147"], "{text}");
        assert_eq!(found[1].fixes.len(), usize::from(suggested), "{found:#?}");
    }
    // Memberwise creation sets a read-only field, so it suggests one.
    let text = "struct P {\n    public N: int;\n}\nlet p = new P { Nn = 2 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0143", "MR0147"]);
    assert_eq!(found[1].fixes.len(), 1, "{found:#?}");
}

#[test]
fn a_hidden_field_not_writable_after_a_constructor_has_no_fix() {
    // Widening a field the assignment may not write still leaves an
    // invalid program, so there is no fix.
    for field in ["private H: int;", "private mut(private) H: int;"] {
        let text = format!(
            "struct S {{\n    {field}\n    public S(h: int) {{ H = h; }}\n}}\n\
             let s = new S(1) {{ H = 2 }};\n"
        );
        let found = diagnostics_of(&text);
        assert_eq!(codes(&found), ["MR0129"], "{text}");
        assert!(found[0].fixes.is_empty(), "{found:#?}");
    }
    // Under `MR0153` the braces stay an error whatever the field's
    // visibility, so widening it is no fix either.
    let text = "struct S {\n    private mut H: int;\n    public S() { H = 1; }\n}\n\
                let s = new S { H = 2 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0153", "MR0129"]);
    assert!(found.iter().all(|d| d.fixes.is_empty()), "{found:#?}");
}

#[test]
fn names_after_a_positional_constructor_are_not_checked_yet() {
    // Its positional fields are not instance fields until M2.2.
    let text = "struct U(Id: int);\nlet u = new U(1) { Id = 2 };\n";
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn missing_field_without_initializer_is_mr0143() {
    let text = format!("{POINT}let p = new Point {{ X = 3 }};\n");
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", &text)]);
    let found = diagnostics(&db, project);
    assert_eq!(codes(found), ["MR0143"]);
    assert_eq!(
        found[0].message,
        "memberwise creation of `Point` does not assign `Y`"
    );
    assert_eq!(&text[found[0].primary.span.range], "new Point { X = 3 }");
    // The first missing field in declaration order is named.
    let text = format!("{POINT}let p = new Point {{}};\n");
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", &text)]);
    let found = diagnostics(&db, project);
    assert_eq!(codes(found), ["MR0143"]);
    assert_eq!(
        found[0].message,
        "memberwise creation of `Point` does not assign `X`"
    );
}

#[test]
fn omitted_field_with_initializer_is_accepted() {
    let text = "struct S {\n    public N: int = 5;\n    public static C: int;\n    \
                public const K: int = 1;\n    public M: int;\n}\n\
                let a = new S { M = 1 };\nlet b = new S { N = 2, M = 1 };\n";
    assert_eq!(local_types(text), ["a: S", "b: S"]);
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn a_constructor_call_assigns_the_fields_itself() {
    let text = "struct S {\n    public mut N: int;\n    public S(n: int) { N = n; }\n}\n\
                let s = new S(1);\n";
    assert_eq!(local_types(text), ["s: S"]);
    assert_eq!(reported(text), Vec::<String>::new());
}

#[test]
fn arguments_to_a_struct_without_a_constructor_are_mr0205() {
    let text = "struct S {\n    public N: int;\n}\nlet s = new S(1) { N = \"a\" };\n";
    assert_eq!(local_types(text), ["s: S"]);
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0205", "MR0203"]);
    let d = &found[0];
    assert_eq!(
        d.message,
        "`S` declares no constructor, so `new S(...)` takes no arguments"
    );
    assert_eq!(&text[d.primary.span.range], "new S(1) { N = \"a\" }");
}

#[test]
fn new_with_empty_parentheses_on_a_struct_without_a_constructor_is_memberwise() {
    // `new T()` names no fields (§6.9), so a required field is missing.
    let text = "struct S {\n    public N: int;\n}\nlet s = new S();\n";
    assert_eq!(local_types(text), ["s: S"]);
    assert_eq!(reported(text), ["MR0143"]);
    let text = "struct S {\n    public N: int;\n}\nlet s = new S() { N = 1 };\n";
    assert_eq!(reported(text), Vec::<String>::new());
    let text = "struct S {\n    public N: int;\n}\nlet s = new S() { N = 1, N = 2, M = 3 };\n";
    assert_eq!(reported(text), ["MR0148", "MR0147"]);
}

#[test]
fn new_with_empty_parentheses_calls_a_declared_constructor() {
    let text = "struct S {\n    public mut N: int;\n    public S() { N = 1; }\n}\n\
                let s = new S() { N = 1, N = 2, M = 3 };\nlet t = new S();\n";
    assert_eq!(local_types(text), ["s: S", "t: S"]);
    // No field is missing, and `N` may be assigned again; `M` is no field.
    assert_eq!(reported(text), ["MR0147"]);
}

#[test]
fn braces_alone_on_a_struct_with_a_constructor_are_mr0153() {
    let text = "struct S {\n    public mut N: int;\n    public S() { N = 1; }\n}\n\
                let s = new S { N = 2 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0153"]);
    assert_eq!(
        found[0].fixes[0].applicability,
        mora_diag::Applicability::Review
    );
    let d = &found[0];
    assert_eq!(
        d.message,
        "`S` declares a constructor, so it is not created memberwise"
    );
    assert_eq!(&text[d.primary.span.range], "new S { N = 2 }");
    assert_eq!(
        d.primary.message.as_deref(),
        Some("memberwise creation of `S`")
    );
    assert_eq!(d.fixes.len(), 1);
    assert_eq!(
        d.fixes[0].message,
        "call the constructor that takes no arguments"
    );
    let fixed = apply_fixes(text);
    assert_eq!(fixed.remaining, Vec::<String>::new());
    assert!(fixed.text.contains("new S() { N = 2 }"), "{}", fixed.text);
    // No field is reported missing, and the values and names are still
    // checked.
    let text = "struct S {\n    public N: int;\n    public S(n: int) { N = n; }\n}\n\
                struct T {\n    public N: int;\n    public T() { N = 1; }\n}\n\
                let s = new S { };\nlet t = new S { N = \"a\", M = 1 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0153", "MR0153", "MR0203", "MR0147"]);
    // Without a constructor that takes no arguments there is no fix,
    // whatever the constructors of other types take.
    assert!(found[0].fixes.is_empty(), "{found:#?}");
}

#[test]
fn braces_alone_on_a_struct_with_a_constructor_still_check_the_names() {
    // The names are checked as after the constructor that the fix
    // calls, and a name that is no field leaves no fix to offer.
    let text = "struct S {\n    public mut N: int;\n    private mut H: int;\n    \
                public S() { N = 1; H = 1; }\n}\n\
                let s = new S { M = 1 };\nlet t = new S { N = 1, H = 2 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0153", "MR0147", "MR0153", "MR0129"]);
    assert!(found[0].fixes.is_empty(), "{found:#?}");
    assert!(found[2].fixes.is_empty(), "{found:#?}");
    // A positional struct's names are not checked until M2.2.
    let text = "struct U(Id: int);\nlet u = new U { Id = 2 };\n";
    assert_eq!(reported(text), ["MR0153"]);
}

#[test]
fn the_mr0153_fix_calls_a_visible_constructor_callable_without_arguments() {
    // Parameters that all have defaults take no arguments.
    let text = "struct S {\n    public mut N: int;\n    public S(n: int = 1, m: int = 2) { N = n + m; }\n}\n\
                let s = new S { N = 2 };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0153"]);
    assert_eq!(found[0].fixes.len(), 1, "{found:#?}");
    let fixed = apply_fixes(text);
    assert_eq!(fixed.remaining, Vec::<String>::new());
    assert!(fixed.text.contains("new S() { N = 2 }"), "{}", fixed.text);
    // One parameter without a default needs an argument.
    let text = "struct S {\n    public mut N: int;\n    public S(n: int, m: int = 2) { N = n + m; }\n}\n\
                let s = new S { N = 2 };\n";
    assert!(diagnostics_of(text)[0].fixes.is_empty());
    // A private constructor is called only inside its type.
    let head = "struct S {\n    public mut N: int;\n    private S() { N = 1; }\n";
    let text = format!("{head}}}\nlet s = new S {{ N = 2 }};\n");
    let found = diagnostics_of(&text);
    assert_eq!(codes(&found), ["MR0153"]);
    assert!(found[0].fixes.is_empty(), "{found:#?}");
    let text = format!("{head}    static Make(): S => new S {{ N = 2 }};\n}}\n");
    let found = diagnostics_of(&text);
    assert_eq!(codes(&found), ["MR0153"]);
    assert_eq!(found[0].fixes.len(), 1, "{found:#?}");
}

#[test]
fn braces_alone_naming_a_field_not_writable_after_a_constructor_have_no_fix() {
    // A read-only field, or one whose write scope may not allow the
    // write, cannot be assigned after the constructor that `()` calls.
    // A `mut` written twice is `MR0111`, and a write scope on either
    // still keeps the fix away, whatever their order.
    for (field, repeated) in [
        ("public N: int;", false),
        ("public mut(private) N: int;", false),
        ("public mut(private) mut N: int;", true),
        ("public mut mut(private) N: int;", true),
    ] {
        let text = format!(
            "struct S {{\n    {field}\n    public S() {{ N = 1; }}\n}}\n\
             let s = new S {{ N = 2 }};\n"
        );
        let mut found = diagnostics_of(&text);
        if repeated {
            assert_eq!(codes(&found), ["MR0111", "MR0153"], "{text}");
            found.remove(0);
        }
        assert_eq!(codes(&found), ["MR0153"], "{text}");
        assert!(found[0].fixes.is_empty(), "{found:#?}");
    }
}

#[test]
fn braces_alone_on_a_positional_struct_are_mr0153() {
    let text = "struct U(Id: int);\nlet u = new U { };\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0153"]);
    let d = &found[0];
    assert_eq!(
        d.message,
        "`U` is a positional struct, so it is not created memberwise"
    );
    assert_eq!(
        d.note.as_deref(),
        Some("create it from its positional parameters: `new U(...)`")
    );
    assert!(d.fixes.is_empty(), "{d:#?}");
}

#[test]
fn initializers_are_inferred_when_the_name_is_unknown() {
    let text = "struct S {\n    public L: int;\n}\nlet s = new S { L = 1, M = 1 + \"a\" };\n";
    assert_eq!(reported(text), ["MR0147", "MR0204"]);
}

#[test]
fn initializers_are_inferred_when_the_target_is_not_a_struct() {
    let text = "class C {\n    public N: int;\n}\nlet c = new C { N = 1 + \"a\" };\n";
    assert_eq!(reported(text), ["MR0204"]);
}

#[test]
fn target_typed_new_of_a_struct_follows_the_same_rules() {
    // `new() { .. }` does what `new T() { .. }` does where the target
    // type is known (§6.9).
    let s = "struct S {\n    public mut N: int;\n    public S() { N = 1; }\n}\n";
    let p = "struct P {\n    public X: int;\n}\n";
    let text = format!("{s}let s: S = new {{ N = 2 }};\n");
    let found = diagnostics_of(&text);
    assert_eq!(codes(&found), ["MR0153"]);
    assert_eq!(&text[found[0].primary.span.range], "new { N = 2 }");
    assert_eq!(found[0].fixes.len(), 1, "{found:#?}");
    let fixed = apply_fixes(&text);
    assert_eq!(fixed.remaining, Vec::<String>::new());
    assert!(
        fixed.text.contains("let s: S = new() { N = 2 };"),
        "{}",
        fixed.text
    );
    let text = "struct U(Id: int);\nlet u: U = new { };\n";
    assert_eq!(reported(text), ["MR0153"]);
    let text = format!("{s}let s: S = new() {{ N = 1, M = 2 }};\n");
    assert_eq!(reported(&text), ["MR0147"]);
    let text = format!("{p}let p: P = new {{ }};\nlet q: P = new() {{ X = 1, X = 2 }};\n");
    assert_eq!(reported(&text), ["MR0143", "MR0148"]);
    let text = format!("{p}let p: P = new(1) {{ X = 1 }};\n");
    assert_eq!(reported(&text), ["MR0205"]);
    // An argument takes the type of its parameter when there is one
    // function to call.
    let text = format!("{p}let p: P = new {{ X = 1 }};\nTake(p: P) {{}}\nTake(new {{ X = 2 }});\n");
    assert_eq!(reported(&text), Vec::<String>::new());
    let types = expr_types(&text);
    assert!(types.iter().any(|ty| ty == "new { X = 1 }: P"), "{types:?}");
    assert!(types.iter().any(|ty| ty == "new { X = 2 }: P"), "{types:?}");
    let text = format!("{p}Take(p: P) {{}}\nTake(new {{ X = \"a\" }});\nTake(new {{ }});\n");
    assert_eq!(reported(&text), ["MR0203", "MR0143"]);
}

#[test]
fn target_typed_new_takes_the_type_that_every_overload_agrees_on() {
    let p = "struct P {\n    public X: int;\n}\nstruct Q {\n    public Y: int;\n}\n";
    // Each overload the argument count allows has `P` there; the one
    // with three parameters does not count.
    let text = format!(
        "{p}Take(p: P, n: int) {{}}\nTake(p: P, s: string) {{}}\n\
         Take(q: Q, n: int, m: int) {{}}\nTake(new {{ X = 1 }}, 2);\n\
         Take(s: \"a\", p: new {{ X = 3 }});\n"
    );
    assert_eq!(reported(&text), Vec::<String>::new());
    let types = expr_types(&text);
    assert!(types.iter().any(|ty| ty == "new { X = 1 }: P"), "{types:?}");
    assert!(types.iter().any(|ty| ty == "new { X = 3 }: P"), "{types:?}");
    // The fields are checked against the type.
    let text = format!(
        "{p}Take(p: P, n: int) {{}}\nTake(p: P, s: string) {{}}\nTake(new {{ Y = 1 }}, 2);\n"
    );
    assert_eq!(reported(&text), ["MR0143", "MR0147"]);
    // Overloads that differ there give no target type.
    let text = format!("{p}Take(p: P) {{}}\nTake(q: Q) {{}}\nTake(new {{ X = 1 }});\n");
    let found = diagnostics_of(&text);
    assert_eq!(codes(&found), ["MR0154"]);
    assert_eq!(&text[found[0].primary.span.range], "new { X = 1 }");
    assert_eq!(
        found[0].primary.message.as_deref(),
        Some("the overloads of `Take` take different types here")
    );
    // The other arguments, typed without a target, rule out the
    // overloads they cannot go to first.
    let pick = format!("{p}Pick(p: P, n: int) {{}}\nPick(q: Q, s: string) {{}}\n");
    let text = format!("{pick}Pick(new {{ X = 1 }}, 1);\nPick(new {{ Y = 2 }}, \"a\");\n");
    assert_eq!(reported(&text), Vec::<String>::new());
    let types = expr_types(&text);
    assert!(types.iter().any(|ty| ty == "new { X = 1 }: P"), "{types:?}");
    assert!(types.iter().any(|ty| ty == "new { Y = 2 }: Q"), "{types:?}");
    let text = format!("{pick}Pick(new {{ X = 1 }}, true);\n");
    assert_eq!(reported(&text), ["MR0205"]);
    // A call that is an error already says so alone.
    let text = format!("{p}Take(p: P) {{}}\nTake(q: Q) {{}}\nTake(new {{ X = 1 }}, 2);\n");
    assert_eq!(reported(&text), ["MR0205"]);
    // A lambda takes the function type they agree on, too, so its
    // body is checked against the result type.
    let run = "Run(f: () => int, n: int): int => 1;\nRun(f: () => int, s: string): int => 2;\n";
    assert_eq!(
        reported(&format!("{run}let r = Run(() => 3, 2);\n")),
        Vec::<String>::new()
    );
    assert_eq!(
        reported(&format!("{run}let r = Run(() => \"a\", 2);\n")),
        ["MR0203"]
    );
}

#[test]
fn new_of_a_class_or_a_generic_struct_has_its_type() {
    // Classes and generic code come later, so nothing more is checked.
    let text = "class C {\n    public N: int;\n}\nstruct B<T> {\n    public V: T;\n}\n\
                let c = new C { N = 1 };\nlet d = new C();\nlet e: C = new();\n\
                let f: C = new { N = 2 };\nlet g = new B<int> { V = 1 };\n\
                let h: B<int> = new { V = 1 };\n";
    assert_eq!(reported(text), Vec::<String>::new());
    assert_eq!(
        local_types(text),
        ["c: _", "d: _", "e: _", "f: _", "g: _", "h: _"]
    );
}

#[test]
fn target_typed_new_needs_a_type_it_can_create() {
    let text = "F(): int => new { X = 1 };\nlet a: int = new();\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0154", "MR0154"]);
    assert_eq!(&text[found[0].primary.span.range], "new { X = 1 }");
    assert_eq!(
        found[0].message,
        "`new` cannot create the type expected here"
    );
    assert_eq!(&text[found[1].primary.span.range], "new()");
    // Each target that is no struct and no class.
    let types = "union U {\n    A,\n    B;\n}\nenum E { X }\ninterface I {}\n";
    for target in [
        "string",
        "(int, int)",
        "int?",
        "int[]",
        "U",
        "E",
        "I",
        "() => int",
    ] {
        let text = format!("{types}let x: {target} = new();\n");
        assert_eq!(reported(&text), ["MR0154"], "{target}");
    }
    let text = "Id<T>(x: T): T {\n    let t: T = new();\n    return x;\n}\n";
    assert_eq!(reported(text), ["MR0154"]);
    // The values inside are still checked.
    let text = "let a: bool = new { X = Missing };\n";
    assert_eq!(reported(text), ["MR0154", "MR0127"]);
    // A target that is an error was reported already.
    let text = "let a: Missing = new();\n";
    assert_eq!(reported(text), ["MR0127"]);
}

#[test]
fn new_without_a_type_or_a_target_is_mr0154() {
    let text = "var x = new { X = 1 };\nlet y = new();\nnew();\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0154", "MR0154", "MR0154"]);
    assert_eq!(&text[found[0].primary.span.range], "new { X = 1 }");
    assert_eq!(
        found[0].message,
        "`new` without a type needs a target type to create"
    );
    assert_eq!(local_types(text), ["x: {error}", "y: {error}"]);
}

#[test]
fn new_without_a_target_is_mr0154_wherever_it_is() {
    let p = "struct P {\n    public X: int;\n}\n";
    // A receiver, and an argument of a function of the standard
    // library, written as a path or through a member of one.
    for text in [
        "let a = new { X = 1 }.X;\n",
        "Console.WriteLine(new { X = 1 });\n",
        "Console.Out.WriteLine(new { X = 1 });\n",
        "ReferenceEquals(new { X = 1 }, 1);\n",
    ] {
        let text = format!("{p}{text}");
        let found = diagnostics_of(&text);
        assert_eq!(codes(&found), ["MR0154"], "{text}");
        assert_eq!(&text[found[0].primary.span.range], "new { X = 1 }");
    }
    // An argument of a call checked later is checked with that call,
    // and what is inside it now.
    let later = "class C {\n    public Take(p: P) {}\n}\nMake<T>(p: P, t: T) {}\n";
    for (text, expected) in [
        ("F(c: C) {\n    c.Take(new { X = 1 });\n}\n", vec![]),
        ("F() {\n    Make(new { X = 1 }, 1);\n}\n", vec![]),
        ("F() {\n    Make(new { X = 1 }.X, 1);\n}\n", vec!["MR0154"]),
        // The name that is not found is the one mistake.
        ("F() {\n    Missing(new { X = 1 });\n}\n", vec!["MR0127"]),
    ] {
        assert_eq!(reported(&format!("{p}{later}{text}")), expected, "{text}");
    }
}

#[test]
fn a_new_inside_a_value_with_a_target_has_one() {
    let head = "public struct Q {\n    public Y: int;\n}\npublic struct P {\n    public X: int;\n}\n\
                public struct R {\n    public Q: Q;\n}\n\
                public class C {\n    public Take(p: P) {}\n    public TakeT(t: (P, int)) {}\n    \
                public Run(f: () => P) {}\n    public TakeR(r: R) {}\n}\n\
                Make<T>(t: T, p: P) {}\nG(p: P) {}\nF(xs: P[]) {}\nT(t: (P, int)) {}\n\
                public struct T2 {\n    public A: P;\n}\n";
    let quiet = [
        "let q: P = match (x) { _ => new { X = 1 } };",
        "let xs: P[] = [new { X = 1 }];",
        "let ls: List<P> = [new { X = 1 }];",
        "F([new { X = 1 }]);",
        "G(match (x) { _ => new { X = 1 } });",
        "G(b ? new { X = 1 } : p);",
        "c.Take(b ? new { X = 1 } : p);",
        "c.TakeT((new { X = 1 }, 1));",
        "T((new { X = 1 }, 1));",
        "Make(1, b ? new { X = 1 } : p);",
        "c.Run(() => b ? new { X = 1 } : p);",
        "c.Run(() => {\n        return b ? new { X = 1 } : p;\n    });",
        "c.Run(() => {\n        return new { X = 1 };\n    });",
        "c.Take(match (x) { _ => new { X = 1 } });",
        "c.TakeR(new { Q = new { Y = 1 } });",
        "Make(new { Q = new { Y = 1 } }, p);",
    ];
    for line in quiet {
        let text = format!("{head}H(x: int, b: bool, p: P, c: C) {{\n    {line}\n}}\n");
        assert_eq!(reported(&text), Vec::<String>::new(), "{line}");
    }
    // Without a target, one missing type is one error.
    for (line, errors) in [
        ("let a = new { Q = new { Y = 1 } };", 1),
        ("let ys = [new { X = 1 }];", 1),
        ("let f = () => {\n    return new { X = 1 };\n};", 1),
        ("panic(new { X = 1 });", 1),
        ("Console.ReadLine(new());", 1),
        ("let t = b ? (new { X = 1 }, 1) : (new { X = 2 }, 2);", 2),
        // A target the value does not fit gives its parts none, or one
        // that `new` cannot create.
        ("let t: (P, int, int) = (new { X = 1 }, 1);", 1),
        ("let t: int = (new { X = 1 }, 1);", 1),
        ("let t: P = (new { X = 1 }, 1);", 1),
        ("let t: (P, int) = ((new { X = 1 }, 1), 1);", 1),
        ("G((new { X = 1 }, 1));", 1),
        ("T(((new { X = 1 }, 1), 2));", 1),
        ("let t2 = new T2 { A = (new { X = 1 }, 1) };", 1),
        (
            "var t = (new P { X = 0 }, 1);\nt = (new { X = 1 }, 1, 2);",
            1,
        ),
        ("let n: int = match (1) { _ => new { X = 1 } };", 1),
        ("let n: int[] = [new()];", 1),
        ("let f: int = () => new { X = 1 };", 1),
    ] {
        let text = format!("{head}let b = true;\n{line}\n");
        assert_eq!(reported(&text), vec!["MR0154"; errors], "{line}");
    }
}

#[test]
fn a_new_passed_to_a_static_overload_through_a_value_waits_for_its_target() {
    // The call is not checked before statics (D-152), so a `new` passed
    // to it waits for its target; what is inside it is checked now.
    let head = "public struct Q {\n    public Y: int;\n}\npublic struct P {\n    \
                public X: int;\n    public static S3(q: Q): int => 1;\n    \
                public S3(x: int): int => X;\n}\n";
    for (line, expected) in [
        ("p.S3(new { Y = 1 });", vec![]),
        ("p.S3(new { Y = Undefined });", vec!["MR0127"]),
    ] {
        let text = format!("{head}F(p: P) {{\n    {line}\n}}\n");
        assert_eq!(reported(&text), expected, "{line}");
    }
}

#[test]
fn a_returned_tuple_that_does_not_fit_reports_its_new() {
    let p = "struct P {\n    public X: int;\n}\n";
    for text in [
        "H(): int => (new { X = 1 }, 1);\n",
        "H(): int {\n    return (new { X = 1 }, 1);\n}\n",
        "H(): P {\n    return (new { X = 1 }, 1);\n}\n",
    ] {
        assert_eq!(reported(&format!("{p}{text}")), ["MR0154"], "{text}");
    }
}

#[test]
fn overloads_leave_a_new_to_an_unresolved_or_wrong_call() {
    let head = "struct P {\n    public X: int;\n}\nstruct Q {\n    public Y: int;\n}\n\
                class Box {}\n";
    for (decls, call, expected) in [
        // A parameter of a type not known yet: the call is not
        // resolved (D-137).
        (
            "Put(p: P, b: Box) {}\nPut(q: Q, s: string) {}\n",
            "F(b: Box) {\n    Put(new { X = 1 }, b);\n}\n",
            vec![],
        ),
        // An argument that is an error already.
        (
            "Put(p: P, n: int) {}\nPut(q: Q, s: string) {}\n",
            "Put(new { X = 1 }, Missing);\n",
            vec!["MR0127"],
        ),
        // Every type known and different: the `new` is the mistake.
        (
            "Put(p: P, n: int) {}\nPut(q: Q, n: int) {}\n",
            "Put(new { X = 1 }, 1);\n",
            vec!["MR0154"],
        ),
    ] {
        assert_eq!(
            reported(&format!("{head}{decls}{call}")),
            expected,
            "{call}"
        );
    }
    // A lambda the overloads give different types is checked without
    // a target type: the `new` it returns is the error, not the lambda.
    let text = format!("{head}Run(p: P) {{}}\nRun(q: Q) {{}}\nRun(() => new {{ X = 1 }});\n");
    let found = diagnostics_of(&text);
    assert_eq!(codes(&found), ["MR0154"]);
    assert_eq!(&text[found[0].primary.span.range], "new { X = 1 }");
}

#[test]
fn new_of_a_written_type_it_cannot_create_is_mr0154() {
    let text = "let a = new int();\n";
    let found = diagnostics_of(text);
    assert_eq!(codes(&found), ["MR0154"]);
    assert_eq!(&text[found[0].primary.span.range], "new int()");
    assert_eq!(found[0].message, "`new` cannot create a value of `int`");
    assert_eq!(local_types(text), ["a: {error}"]);
    // A type with no item of its own is named by its kind.
    let found = diagnostics_of("let a = new int?();\n");
    assert_eq!(
        found[0].message,
        "`new` cannot create a value of an option type"
    );
    let types = "union U {\n    A,\n    B;\n}\nenum E { X }\ninterface I {}\n";
    for ty in ["string", "int?", "U", "E", "I"] {
        let text = format!("{types}let x = new {ty}();\nlet y = new {ty} {{ }};\n");
        assert_eq!(reported(&text), ["MR0154", "MR0154"], "{ty}");
    }
    let text = "Id<T>(x: T): T {\n    let t = new T();\n    return x;\n}\n";
    assert_eq!(reported(text), ["MR0154"]);
    // The arguments and values inside are still checked, and a type
    // that is an error was reported already.
    let text = "let a = new int(Missing) { X = Other };\nlet b = new Missing();\n";
    assert_eq!(reported(text), ["MR0154", "MR0127", "MR0127", "MR0127"]);
}
