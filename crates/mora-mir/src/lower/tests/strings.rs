//! Lowering of string concatenation and interpolated strings.

use super::*;

#[test]
fn compound_assignment_on_a_string_appends() {
    let lowered = lowered("var s = \"a\";\ns += \"b\";\nlet t = s + \"c\";\n");
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "s#0 = concat(copy s#0, \"b\");",
            "t#1 = concat(copy s#0, \"c\");",
        ],
    );
}

/// The `concat(...)` statements of the body `name`, with their text.
fn concats(lowered: &Lowered, name: &str) -> Vec<String> {
    lowered
        .code(name)
        .into_iter()
        .filter(|line| line.contains("concat("))
        .collect()
}

#[test]
fn a_chain_of_string_additions_is_one_concatenation() {
    let lowered = lowered(
        "F(a: string, b: string, c: string, d: string): string => a + b + c + d;\n\
         G(a: string, b: string, c: string): string => a + b + c;\n\
         H(a: string, b: string): string => a + b;\n",
    );
    assert_eq!(
        concats(&lowered, "F"),
        ["_0 = concat(copy (*a#0), copy (*b#1), copy (*c#2), copy (*d#3));"]
    );
    assert_eq!(
        concats(&lowered, "G"),
        ["_0 = concat(copy (*a#0), copy (*b#1), copy (*c#2));"]
    );
    assert_eq!(
        concats(&lowered, "H"),
        ["_0 = concat(copy (*a#0), copy (*b#1));"]
    );
}

#[test]
fn parentheses_do_not_split_a_concatenation() {
    let lowered = lowered(
        "F(a: string, b: string, c: string, d: string): string => (a + b) + (c + d);\n\
         G(a: string, b: string, c: string): string => a + (b + c);\n",
    );
    assert_eq!(
        concats(&lowered, "F"),
        ["_0 = concat(copy (*a#0), copy (*b#1), copy (*c#2), copy (*d#3));"]
    );
    assert_eq!(
        concats(&lowered, "G"),
        ["_0 = concat(copy (*a#0), copy (*b#1), copy (*c#2));"]
    );
}

#[test]
fn literals_in_a_chain_are_parts_of_their_own() {
    // Nothing folds `"x" + "y"` outside constant evaluation: each literal
    // is a part of the one concatenation.
    let lowered = lowered("F(a: string): string => a + (\"x\" + \"y\");\n");
    assert_eq!(
        concats(&lowered, "F"),
        ["_0 = concat(copy (*a#0), \"x\", \"y\");"]
    );
}

#[test]
fn a_call_in_a_chain_runs_before_the_concatenation_in_order() {
    let lowered = lowered(
        "Id(s: string): string => s;\n\
         F(a: string, b: string, c: string): string => a + b + Id(c) + a;\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_4 = copy (*a#0);",
            "_5 = copy (*b#1);",
            "_7 = call UsersApi.Id{fn UsersApi.Id}(copy _6) -> bb1;",
            "_0 = concat(copy _4, copy _5, copy _7, copy (*a#0));",
        ],
    );
    assert_eq!(concats(&lowered, "F").len(), 1);
}

#[test]
fn a_branch_in_a_chain_runs_before_the_concatenation() {
    let lowered = lowered(
        "F(a: string, b: string, x: string, y: string, c: bool): string => a + b + (c ? x : y);\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_6 = copy (*a#0);",
            "_7 = copy (*b#1);",
            "_8 = copy (*x#2);",
            "_8 = copy (*y#3);",
            "_0 = concat(copy _6, copy _7, copy _8);",
        ],
    );
    assert_eq!(concats(&lowered, "F").len(), 1);
}

#[test]
fn a_place_a_later_part_changes_is_read_first() {
    let lowered = lowered(
        "Change(ref s: string): string { s = \"z\"; return \"b\"; }\n\
         F(ref s: string): string => s + Change(ref s) + s;\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_2 = copy (*s#0);",
            "_4 = call UsersApi.Change{fn UsersApi.Change}(copy _3) -> bb1;",
            "_0 = concat(copy _2, copy _4, copy (*s#0));",
        ],
    );
}

#[test]
fn a_compound_addition_joins_the_whole_right_side() {
    let lowered = lowered("var s = \"a\";\ns += \"b\" + s + \"c\";\n");
    assert_eq!(
        concats(&lowered, "top-level"),
        ["s#0 = concat(copy s#0, \"b\", copy s#0, \"c\");"]
    );
}

#[test]
fn other_additions_stay_binary() {
    let lowered = lowered(
        "F(a: int, b: int, c: int): int => a + b + c;\n\
         G(a: double, b: double): double => a + b;\n",
    );
    assert_eq!(concats(&lowered, "F"), Vec::<String>::new());
    assert_eq!(concats(&lowered, "G"), Vec::<String>::new());
    assert!(
        lowered
            .code("F")
            .iter()
            .any(|line| line.ends_with("+ copy (*c#2);")),
        "{:?}",
        lowered.code("F")
    );
}

#[test]
fn a_raw_interpolation_writes_its_text_as_written() {
    let lowered = lowered(
        "let s = $`n = {1}`;\nlet t = $`\\q {1}`;\nlet u = $`\n    a {2}\n      b\n    `;\n",
    );
    let body = &lowered.mir("top-level").bodies[0];
    let texts: Vec<Const> = call_sites(&lowered.db, body)
        .into_iter()
        .filter(|call| call.callee == "Write(string)")
        .filter_map(|call| call.constants.get(1).cloned().flatten())
        .collect();
    assert_eq!(
        texts,
        [
            Const::String("n = ".into()),
            Const::String("\\q ".into()),
            Const::String("a ".into()),
            Const::String("\n  b".into()),
        ],
        "{}",
        lowered.dump("top-level")
    );
}

#[test]
fn a_formatter_call_that_does_not_fit_its_member_is_an_internal_error() {
    // `Begin` takes a receiver here, which the call the compiler adds for an
    // interpolated string does not pass; its two counts fit.
    let std = "public struct Formatter {\n    public Begin(a: int, b: int): Formatter => this;\n    \
               public mut Write(value: string) {}\n    public Finish(): string => \"\";\n}\n";
    let lowered = lowered_with_std(std, "F(): string => $\"a\";\n");
    assert!(
        lowered
            .internal_error("F")
            .contains("a generated call does not match its callee"),
        "{}",
        lowered.internal_error("F")
    );
}

/// A call of the body `body`, in the order of its blocks: what it calls, as
/// its name and parameter types (`Write(int)`) for a function, and the
/// constant each argument passes, when it passes one through a borrow.
struct CallSite {
    callee: String,
    constants: Vec<Option<Const>>,
    block: usize,
}

fn call_sites(db: &TestDb, body: &crate::Body) -> Vec<CallSite> {
    // The constant a borrowed temporary holds: `_t = &in _c` after
    // `_c = <constant>`.
    let assigned = |local: crate::LocalId| {
        body.blocks
            .iter()
            .flat_map(|block| &block.statements)
            .find_map(|statement| match &statement.kind {
                StatementKind::Assign(place, rvalue) if place.local == local => Some(rvalue),
                _ => None,
            })
    };
    let constant = |operand: &Operand| {
        let Operand::Copy(place) = operand else {
            return None;
        };
        let Some(Rvalue::Borrow(_, borrowed)) = assigned(place.local) else {
            return None;
        };
        match assigned(borrowed.local) {
            Some(Rvalue::Use(Operand::Const(value))) => Some(value.clone()),
            _ => None,
        }
    };
    body.blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match &block.terminator.kind {
            TerminatorKind::Call { callee, args, .. } => Some(CallSite {
                callee: match callee {
                    Callee::Item(item) => {
                        let function = mora_hir::signature(db, *item).as_function().unwrap();
                        let params: Vec<String> = function
                            .params
                            .iter()
                            .map(|param| mora_hir::ty_name(db, &param.ty))
                            .collect();
                        let name = &item_tree(db, item.file).item(item.item).name;
                        format!("{name}({})", params.join(", "))
                    }
                    other => format!("{other:?}"),
                },
                constants: args.iter().map(constant).collect(),
                block: index,
            }),
            _ => None,
        })
        .collect()
}

#[test]
fn an_interpolation_writes_each_part_through_the_formatter() {
    let lowered =
        lowered("F(n: int, d: double, c: char, s: string): string => $\"ab{n}{d}c{c}{s}\";\n");
    let body = &lowered.mir("F").bodies[0];
    let calls = call_sites(&lowered.db, body);
    let callees: Vec<&str> = calls.iter().map(|call| call.callee.as_str()).collect();
    assert_eq!(
        callees,
        [
            "Begin(int, int)",
            "Write(string)",
            "Write(int)",
            "Write(double)",
            "Write(string)",
            "Write(char)",
            "Write(string)",
            "Finish()",
        ],
        "{}",
        lowered.dump("F")
    );
    // `Begin` takes the length of the literal parts and the number of
    // holes; each literal part is a constant `Write` takes after the
    // formatter.
    assert_eq!(
        calls[0].constants,
        [
            Some(Const::Int(3, mora_hir::Primitive::Int)),
            Some(Const::Int(4, mora_hir::Primitive::Int))
        ]
    );
    assert_eq!(calls[1].constants[1], Some(Const::String("ab".into())));
    assert_eq!(calls[4].constants[1], Some(Const::String("c".into())));
}

#[test]
fn holes_are_evaluated_before_begin() {
    let lowered = lowered(
        "F(): int => 1;\nG(): int => 2;\nH(x: int): string {\n    var y = x;\n    \
         return $\"a{F() + y}b{G()}{y}\";\n}\n",
    );
    let body = &lowered.mir("H").bodies[0];
    let calls = call_sites(&lowered.db, body);
    let callees: Vec<&str> = calls.iter().map(|call| call.callee.as_str()).collect();
    assert_eq!(
        callees,
        [
            "F()",
            "G()",
            "Begin(int, int)",
            "Write(string)",
            "Write(int)",
            "Write(string)",
            "Write(int)",
            "Write(int)",
            "Finish()",
        ],
        "{}",
        lowered.dump("H")
    );
    // From `Begin` to `Finish` the blocks only borrow the formatter and
    // the values already computed, and pass constants: no part of a hole
    // is computed there.
    let begin = calls[2].block;
    let finish = calls[8].block;
    for block in &body.blocks[begin + 1..=finish] {
        for statement in &block.statements {
            assert!(
                matches!(
                    &statement.kind,
                    StatementKind::Assign(_, Rvalue::Borrow(..) | Rvalue::Use(Operand::Const(_)))
                        | StatementKind::StorageLive(_)
                        | StatementKind::StorageDead(_)
                ),
                "{statement:?} in\n{}",
                lowered.dump("H")
            );
        }
    }
}

#[test]
fn a_local_hole_is_copied_before_a_later_hole_changes_it() {
    let lowered = lowered("F(): string {\n    var x = 1;\n    return $\"{x} {x++} {x}\";\n}\n");
    let body = &lowered.mir("F").bodies[0];
    let dump = lowered.dump("F");
    let begin = call_sites(&lowered.db, body)
        .iter()
        .find(|call| call.callee == "Begin(int, int)")
        .unwrap()
        .block;
    // The block after `Begin` writes the first hole.
    let TerminatorKind::Call { args, .. } = &body.blocks[begin + 1].terminator.kind else {
        panic!("no `Write` after `Begin` in\n{dump}");
    };
    let Operand::Copy(borrow) = &args[1] else {
        panic!("the hole is not passed by a borrow in\n{dump}");
    };
    let assigned = |local: crate::LocalId| {
        body.blocks
            .iter()
            .flat_map(|block| &block.statements)
            .find_map(|statement| match &statement.kind {
                StatementKind::Assign(place, rvalue) if place.local == local => Some(rvalue),
                _ => None,
            })
    };
    let Some(Rvalue::Borrow(_, written)) = assigned(borrow.local) else {
        panic!("the hole is not passed by a borrow in\n{dump}");
    };
    // It writes a temporary that holds `x` as it was before `x++` ran, not
    // `x` itself.
    assert!(
        body.locals[written.local.index()].source.is_none(),
        "the first hole writes a named local in\n{dump}"
    );
    let Some(Rvalue::Use(Operand::Copy(read))) = assigned(written.local) else {
        panic!("the first hole's temporary is not a copy in\n{dump}");
    };
    let x = &body.locals[read.local.index()].source;
    assert_eq!(x.as_ref().map(|x| x.name.as_str()), Some("x"), "{dump}");
}

#[test]
fn the_finished_text_goes_where_the_string_goes() {
    let lowered = lowered(
        "G(s: string) {}\nF(n: int): string {\n    G($\"{n}\");\n    let s = $\"{n}!\";\n    \
         G(s);\n    return $\"<{n}>\";\n}\n",
    );
    let body = &lowered.mir("F").bodies[0];
    let finished: Vec<&Place> = body
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call {
                callee: Callee::Item(item),
                dest: Some(dest),
                ..
            } if item_tree(&lowered.db, item.file).item(item.item).name == "Finish" => Some(dest),
            _ => None,
        })
        .collect();
    assert_eq!(finished.len(), 3, "{}", lowered.dump("F"));
    // `Finish` writes the text into the argument, the local or the return
    // place itself: nothing copies it on.
    for block in &body.blocks {
        for statement in &block.statements {
            if let StatementKind::Assign(_, Rvalue::Use(Operand::Copy(from))) = &statement.kind {
                assert!(
                    !finished.contains(&from),
                    "{statement:?} copies a finished text in\n{}",
                    lowered.dump("F")
                );
            }
        }
    }
}

#[test]
fn an_empty_interpolation_writes_no_part() {
    let lowered = lowered("F(): string => $\"\";\n");
    let body = &lowered.mir("F").bodies[0];
    let callees: Vec<String> = call_sites(&lowered.db, body)
        .into_iter()
        .map(|call| call.callee)
        .collect();
    assert_eq!(
        callees,
        ["Begin(int, int)", "Finish()"],
        "{}",
        lowered.dump("F")
    );
}

#[test]
fn a_literal_part_left_empty_writes_nothing() {
    // The raw string's first and last lines and its indentation are not
    // text, so the parts around the hole are empty.
    let lowered = lowered("F(n: int): string => $`\n    {n}\n    `;\n");
    let body = &lowered.mir("F").bodies[0];
    let callees: Vec<String> = call_sites(&lowered.db, body)
        .into_iter()
        .map(|call| call.callee)
        .collect();
    assert_eq!(
        callees,
        ["Begin(int, int)", "Write(int)", "Finish()"],
        "{}",
        lowered.dump("F")
    );
}

#[test]
fn a_nested_interpolation_is_a_hole() {
    let lowered = lowered("F(n: int): string => $\"<{$\"{n}!\"}>\";\n");
    let body = &lowered.mir("F").bodies[0];
    let calls = call_sites(&lowered.db, body);
    let callees: Vec<&str> = calls.iter().map(|call| call.callee.as_str()).collect();
    // The inner string is done before the outer one begins.
    assert_eq!(
        callees,
        [
            "Begin(int, int)",
            "Write(int)",
            "Write(string)",
            "Finish()",
            "Begin(int, int)",
            "Write(string)",
            "Write(string)",
            "Write(string)",
            "Finish()",
        ],
        "{}",
        lowered.dump("F")
    );
}

#[test]
fn a_diverging_hole_takes_no_buffer() {
    let lowered = lowered("F(): string => $\"a{Todo()}\";\n");
    let body = &lowered.mir("F").bodies[0];
    let callees: Vec<String> = call_sites(&lowered.db, body)
        .into_iter()
        .map(|call| call.callee)
        .collect();
    assert_eq!(callees.len(), 1, "{}", lowered.dump("F"));
    assert!(callees[0].starts_with("Todo("), "{}", lowered.dump("F"));
}

#[test]
fn a_hole_with_a_format_waits_for_strings() {
    for text in [
        "let x = 1;\nlet s = $\"{x:F2}\";\n",
        "let x = 1;\nlet s = $\"{x,5}\";\n",
    ] {
        let lowered = lowered(text);
        assert_eq!(
            lowered.internal_error("top-level"),
            "internal error lowering top-level: a hole with an alignment or a format is not \
             lowered until M5.2",
            "{text}"
        );
    }
}

#[test]
fn a_struct_hole_waits_for_interfaces() {
    let lowered =
        lowered("struct P {\n    X: int;\n}\nlet p = new P { X = 1 };\nlet s = $\"{p}\";\n");
    assert_eq!(
        lowered.internal_error("top-level"),
        "internal error lowering top-level: a hole of a type no `Formatter.Write` takes is not \
         lowered until M3.10"
    );
}

#[test]
fn an_interpolation_with_no_standard_library_is_an_internal_error() {
    // Without `Formatter` inference records no calls for the string, and
    // nothing else lowers it. Only a test builds a project with no
    // dependency `Std`.
    let db = TestDb::new();
    let text = "let s = $\"{1}\";\n";
    let project = db.project(
        "users-api",
        ProjectKind::App,
        &[("src/Program.mr", text)],
        Vec::new(),
    );
    let lowered = in_project(db, project);
    assert_eq!(
        lowered.internal_error("top-level"),
        "internal error lowering top-level: the interpolated string has no `Formatter` calls: \
         `$\"{1}\"` at 1:9"
    );
}
