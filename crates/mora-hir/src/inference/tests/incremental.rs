//! What inference checks again after an edit.

use super::*;

#[test]
fn an_edit_inside_one_body_infers_only_that_body_again() {
    let mut db = TestDb::isolated();
    let text = |n: u32| format!("A(): int {{\n    return {n};\n}}\nB(): int => 2;\n");
    let project = app(&db, &[("src/Program.mr", &text(1))]);
    let file = file_named(&db, project, "src/Program.mr");
    let infer_all = |db: &TestDb| {
        for owner in body_owners(db, file) {
            infer(db, project, file, owner);
        }
    };
    infer_all(&db);
    db.take_executed();
    file.set_text(&mut db).to(source_text(text(12345)));
    infer_all(&db);
    let inferred = db
        .take_executed()
        .iter()
        .filter(|key| key.starts_with("infer("))
        .count();
    assert_eq!(inferred, 1);
}

#[test]
fn diagnostics_check_the_bodies_of_an_edited_file_only() {
    let mut db = TestDb::isolated();
    let text = |n: u32| format!("A(): int {{\n    return {n};\n}}\nB(): int => \"b\";\n");
    let project = app(
        &db,
        &[
            ("src/Program.mr", &text(1)),
            ("src/Other.mr", "C(): int => \"c\";\n"),
        ],
    );
    let file = file_named(&db, project, "src/Program.mr");
    assert_eq!(codes(diagnostics(&db, project)), ["MR0203", "MR0203"]);
    db.take_executed();
    file.set_text(&mut db).to(source_text(text(12345)));
    assert_eq!(codes(diagnostics(&db, project)), ["MR0203", "MR0203"]);
    let executed = db.take_executed();
    // No memo of `infer` is made for the diagnostics, and only the
    // edited file's are built again.
    assert!(
        !executed.iter().any(|key| key.starts_with("infer(")),
        "{executed:?}"
    );
    let rebuilt = executed
        .iter()
        .filter(|key| key.starts_with("body_diagnostics("))
        .count();
    assert_eq!(rebuilt, 1);
}

#[test]
fn structs_at_one_index_of_two_files_keep_their_members_apart() {
    // `P` and `Q` are each the first item of their file, so their ids
    // differ only in the file: a body that reads members of both, in
    // turn, gets each one's own fields and diagnostics.
    let program = "struct P {\n    public X: int;\n}\n\
                   F(p: P, q: Q) {\n    let a = p.X;\n    let b = q.X;\n    let c = p.X;\n    \
                   let d = new P { X = 1, Y = true };\n    let e = new Q { X = \"q\", Y = true };\n}\n";
    let other = "struct Q {\n    public X: string;\n    public Y: bool;\n    private H: int;\n}\n";
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", program), ("src/Other.mr", other)]);
    let file = file_named(&db, project, "src/Program.mr");
    let other_file = file_named(&db, project, "src/Other.mr");
    let first = |file| {
        item_tree(&db, file)
            .items()
            .next()
            .map(|(_, item)| item.name.clone())
    };
    assert_eq!(first(file).as_deref(), Some("P"));
    assert_eq!(first(other_file).as_deref(), Some("Q"));
    let tree = item_tree(&db, file);
    let (f, _) = tree.items().find(|(_, item)| item.name == "F").expect("F");
    assert_eq!(
        types_of_locals(&db, project, file, BodyOwner::Item(f)),
        [
            "p: P",
            "q: Q",
            "a: int",
            "b: string",
            "c: int",
            "d: P",
            "e: Q"
        ]
    );
    let found = diagnostics(&db, project);
    assert_eq!(codes(found), ["MR0147", "MR0144"]);
    assert_eq!(found[0].message, "`P` has no field named `Y`");
    assert_eq!(&program[found[0].primary.span.range], "Y");
    assert_eq!(found[1].message, "`Q` cannot be created memberwise here");
    assert_eq!(
        found[1].primary.message.as_deref(),
        Some("`H` has no initializer and is private to `Q`")
    );
}

#[test]
fn reinferring_one_owner_drops_its_removed_subexpressions() {
    let mut db = TestDb::isolated();
    let project = app(
        &db,
        &[("src/Program.mr", "A(): int => 1 + 2; B(): bool => true;")],
    );
    let file = file_named(&db, project, "src/Program.mr");
    let owners = body_owners(&db, file);
    let (edited, other) = (owners[0], owners[1]);
    let previous_root = body(&db, file, edited).root.unwrap();
    assert_eq!(
        infer(&db, project, file, edited).expr(previous_root),
        Some(&Ty::Primitive(Primitive::Int))
    );
    let untouched = infer(&db, project, file, other).clone();

    file.set_text(&mut db)
        .to(source_text("A(): int => 7; B(): bool => true;"));
    let current_root = body(&db, file, edited).root.unwrap();
    assert_ne!(current_root, previous_root);
    let inference = infer(&db, project, file, edited);
    assert_eq!(inference.expr(previous_root), None);
    assert_eq!(
        inference.expr(current_root),
        Some(&Ty::Primitive(Primitive::Int))
    );
    assert_eq!(infer(&db, project, file, other), &untouched);
}
