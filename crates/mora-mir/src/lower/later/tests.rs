use mora_hir::test_support::{TestDb, app, codes, file_named, item_named};
use mora_hir::{Ty, diagnostics};

use super::{CLASSES, MONOMORPHIZATION, OPTIONS, TypeWalk, calls_declared_equals};

fn structs(db: &TestDb, text: &str) -> impl Fn(&str) -> Ty {
    let project = app(db, &[("src/Program.mr", text)]);
    assert_eq!(
        codes(diagnostics(db, project)),
        Vec::<String>::new(),
        "{text}"
    );
    let file = file_named(db, project, "src/Program.mr");
    move |name| Ty::Struct(item_named(db, project, file, name))
}

#[test]
fn a_dependency_contributes_its_own_summary() {
    use mora_span::{Dependency, ProjectKind};

    let db = TestDb::isolated();
    let util = db.project("util", ProjectKind::Lib, &[("src/Lib.mr",
        "public struct S {\n    public X: int?;\n    public Equals(in other: S): bool => true;\n}\n")], Vec::new());
    let project = db.project(
        "app",
        ProjectKind::App,
        &[(
            "src/Program.mr",
            "struct P {\n    public X: Util.S;\n}\nstruct Q {\n    public X: Util.S[];\n}\n",
        )],
        vec![Dependency {
            name: "Util".to_owned(),
            project: util,
        }],
    );
    let file = file_named(&db, project, "src/Program.mr");
    for (name, equality) in [("P", true), ("Q", false)] {
        let ty = Ty::Struct(item_named(&db, project, file, name));
        let kind = TypeWalk::new(&db).later(&ty).expect("a later type");
        assert_eq!(kind.milestone, OPTIONS);
        assert_eq!(calls_declared_equals(&db, &ty), equality);
    }
}

#[test]
#[should_panic(expected = "internal error: no type summary for struct `F`")]
fn a_missing_struct_summary_names_the_item() {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", "F() {}\n")]);
    let file = file_named(&db, project, "src/Program.mr");
    super::struct_summary(&db, item_named(&db, project, file, "F"));
}

#[test]
fn equality_follows_struct_fields_and_tuples_only() {
    let db = TestDb::new();
    let ty = structs(
        &db,
        "struct S : IEquatable<S> {\n    public Equals(in other: S): bool => true;\n}\n\
        struct ArrayField {\n    public X: S[];\n}\n\
        struct OptionField {\n    public X: S?;\n}\n\
        struct Direct {\n    public X: S;\n}\n\
        struct Pair {\n    public X: (int, S);\n}\n\
        struct Repeated {\n    public X: (S, S);\n}\n\
        struct A {\n    public X: B[];\n}\n\
        struct B : IEquatable<B> {\n    public X: A;\n    public Equals(in other: B): bool => true;\n}\n\
        struct C {\n    public X: D;\n}\n\
        struct D : IEquatable<D> {\n    public X: C[];\n    public Equals(in other: D): bool => true;\n}\n\
        struct X { public Y: Y; }\n\
        struct Y { public Z: Z; }\n\
        struct Z : IEquatable<Z> { public X: X[]; public Equals(in other: Z): bool => true; }\n",
    );
    for (name, expected) in [
        ("S", true),
        ("ArrayField", false),
        ("OptionField", false),
        ("Direct", true),
        ("Pair", true),
        ("Repeated", true),
        ("A", false),
        ("B", true),
        ("C", true),
        ("D", true),
        ("X", true),
        ("Y", true),
        ("Z", true),
    ] {
        assert_eq!(calls_declared_equals(&db, &ty(name)), expected, "{name}");
    }
}

#[test]
fn a_chain_and_a_diamond_take_the_latest_kind() {
    let db = TestDb::new();
    let ty = structs(
        &db,
        "class C {}\nstruct Leaf {\n    public X: C;\n}\n\
        struct Left {\n    public X: Leaf;\n}\n\
        struct Right {\n    public X: (Leaf, int?);\n}\n\
        struct Diamond {\n    public X: Left;\n    public Y: Right;\n}\n\
        struct B<T> {}\nstruct ArrayField {\n    public X: B<int>[];\n}\n",
    );
    for (name, what, milestone) in [
        ("Left", "a class type", CLASSES),
        ("Diamond", "an option type", OPTIONS),
        ("B", "a generic type", MONOMORPHIZATION),
        ("ArrayField", "a generic type", MONOMORPHIZATION),
    ] {
        let kind = TypeWalk::new(&db).later(&ty(name)).expect("a later type");
        assert_eq!((kind.what, kind.milestone), (what, milestone), "{name}");
    }
}

#[test]
fn a_ring_names_the_first_declaration_even_when_the_walk_enters_elsewhere() {
    let db = TestDb::new();
    let ty = structs(
        &db,
        "struct Entry {\n    public X: B;\n}\n\
        struct A {\n    public X: int?;\n    public Y: B[];\n}\n\
        struct B {\n    public X: Option<int>;\n    public Y: A;\n}\n",
    );
    for name in ["A", "B", "Entry"] {
        let kind = TypeWalk::new(&db).later(&ty(name)).expect("a later type");
        assert_eq!(
            (kind.what, kind.milestone),
            ("an option type", OPTIONS),
            "{name}"
        );
    }

    for entry in ["", "struct Entry { public X: C; }\n"] {
        let text = format!(
            "{entry}struct A {{ public Y: B[]; }}\n\
             struct B {{ public X: Option<int>; public Y: C; }}\n\
             struct C {{ public X: int?; public Y: A; }}\n"
        );
        let ty = structs(&db, &text);
        for name in ["A", "B", "C"] {
            let kind = TypeWalk::new(&db).later(&ty(name)).expect("a later type");
            assert_eq!(
                (kind.what, kind.milestone),
                ("a type of the standard library", OPTIONS),
                "{name} with entry {entry:?}"
            );
        }
    }
}
