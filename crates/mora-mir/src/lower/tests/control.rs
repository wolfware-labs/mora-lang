//! Lowering of control flow, conditionals and the numbering of blocks.

use super::*;

// Control flow.

#[test]
fn short_circuit_evaluates_right_operand_only_when_needed() {
    let lowered = lowered(
        "F(): bool => true;\nG(a: bool): bool {\n    return a && F();\n}\nH(a: bool, b: bool, c: bool): bool => a || b && c;\n",
    );
    // `F` is called only in the block reached when `a` is true.
    assert_eq!(
        lowered.code("G"),
        [
            "storage_live(_2);",
            "switch copy (*a#0) [false -> bb2] otherwise bb1;",
            "_2 = call UsersApi.F{fn UsersApi.F}() -> bb3;",
            "_2 = false;",
            "goto bb4;",
            "goto bb4;",
            "_0 = copy _2;",
            "storage_dead(_2);",
            "return;",
        ]
    );
    // `b && c` runs only where `a` is false, and `c` only where `b` is
    // true; the temporary of `b && c` ends in its own branch.
    assert_eq!(
        lowered.code("H"),
        [
            "storage_live(_4);",
            "switch copy (*a#0) [false -> bb2] otherwise bb1;",
            "_4 = true;",
            "goto bb3;",
            "storage_live(_5);",
            "switch copy (*b#1) [false -> bb5] otherwise bb4;",
            "_0 = copy _4;",
            "storage_dead(_4);",
            "return;",
            "_5 = copy (*c#2);",
            "goto bb6;",
            "_5 = false;",
            "goto bb6;",
            "_4 = copy _5;",
            "storage_dead(_5);",
            "goto bb3;",
        ]
    );
}

#[test]
fn break_out_of_nested_scope_kills_inner_locals() {
    let lowered = lowered(
        "F() {\n    var i = 0;\n    while (i < 3) {\n        let x = i;\n        {\n            let y = x;\n            if (y == 2) {\n                break;\n            }\n        }\n        i++;\n    }\n}\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(i#0);",
            "i#0 = 0;",
            "goto bb1;",
            // bb1: the condition.
            "storage_live(_4);",
            "_4 = copy i#0 < 3;",
            "switch copy _4 [false -> bb3] otherwise bb2;",
            // bb2: the body.
            "storage_dead(_4);",
            "storage_live(x#1);",
            "x#1 = copy i#0;",
            "storage_live(y#2);",
            "y#2 = copy x#1;",
            "storage_live(_5);",
            "_5 = copy y#2 == 2;",
            "switch copy _5 [false -> bb6] otherwise bb5;",
            // bb3: the condition is false.
            "storage_dead(_4);",
            "goto bb4;",
            // bb4: after the loop.
            "_0 = ();",
            "storage_dead(i#0);",
            "return;",
            // bb5: `break`, innermost first.
            "storage_dead(_5);",
            "storage_dead(y#2);",
            "storage_dead(x#1);",
            "goto bb4;",
            // bb6: no `break`; the scopes are still open.
            "storage_dead(_5);",
            "goto bb7;",
            "storage_dead(y#2);",
            "i#0 = copy i#0 + 1;",
            "storage_dead(x#1);",
            "goto bb1;",
        ]
    );
}

#[test]
fn continue_in_for_runs_the_update() {
    let lowered = lowered(
        "F() {\n    var n = 0;\n    for (var i = 0; i < 3; i++) {\n        if (i == 1) {\n            continue;\n        }\n        n += i;\n    }\n}\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(n#0);",
            "n#0 = 0;",
            "storage_live(i#1);",
            "i#1 = 0;",
            "goto bb1;",
            "storage_live(_3);",
            "_3 = copy i#1 < 3;",
            "switch copy _3 [false -> bb3] otherwise bb2;",
            "storage_dead(_3);",
            "storage_live(_4);",
            "_4 = copy i#1 == 1;",
            "switch copy _4 [false -> bb7] otherwise bb6;",
            "storage_dead(_3);",
            "goto bb4;",
            // bb4: after the loop, where `i` ends.
            "storage_dead(i#1);",
            "_0 = ();",
            "storage_dead(n#0);",
            "return;",
            // bb5: the update.
            "i#1 = copy i#1 + 1;",
            "goto bb1;",
            // bb6: `continue` goes to the update.
            "storage_dead(_4);",
            "goto bb5;",
            "storage_dead(_4);",
            "goto bb8;",
            "n#0 = copy n#0 + copy i#1;",
            "goto bb5;",
        ]
    );
}

#[test]
fn return_from_nested_scope_kills_locals() {
    let lowered = lowered(
        "F(n: int): int {\n    let a = n;\n    while (a > 0) {\n        let b = a;\n        if (b > 1) {\n            let c = b;\n            return c;\n        }\n    }\n    return 0;\n}\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(a#1);",
            "a#1 = copy (*n#0);",
            "goto bb1;",
            "storage_live(_5);",
            "_5 = copy a#1 > 0;",
            "switch copy _5 [false -> bb3] otherwise bb2;",
            "storage_dead(_5);",
            "storage_live(b#2);",
            "b#2 = copy a#1;",
            "storage_live(_6);",
            "_6 = copy b#2 > 1;",
            "switch copy _6 [false -> bb6] otherwise bb5;",
            "storage_dead(_5);",
            "goto bb4;",
            "_0 = 0;",
            "storage_dead(a#1);",
            "return;",
            // bb5: `return c;` ends every local, innermost first.
            "storage_dead(_6);",
            "storage_live(c#3);",
            "c#3 = copy b#2;",
            "_0 = copy c#3;",
            "storage_dead(c#3);",
            "storage_dead(b#2);",
            "storage_dead(a#1);",
            "return;",
            "storage_dead(_6);",
            "goto bb7;",
            "storage_dead(b#2);",
            "goto bb1;",
        ]
    );
}

#[test]
fn statements_after_return_are_not_lowered() {
    let lowered = lowered(
        "F(): int {\n    return 1;\n    let x = 2;\n}\nG(): int {\n    Todo();\n    let y = 3;\n}\n",
    );
    // The block after the jump stays empty and ends in `unreachable`, and a
    // local declared only after it is not declared.
    assert_eq!(
        lowered.dump("F"),
        "\
fn UsersApi.F() -> int {
    let _0: int;

    bb0: {
        _0 = 1; // 2:12
        return; // 2:5
    }
}
"
    );
    let body = &lowered.mir("F").bodies[0];
    assert_eq!(body.blocks.len(), 1);
    assert_eq!(lowered.code("G"), ["call Std.Todo{fn Std.Todo}() -> !;"]);
    assert_eq!(lowered.mir("G").bodies[0].locals.len(), 1);
}

#[test]
fn dead_branches_and_loops_leave_no_blocks() {
    let lowered = lowered(
        "F(c: bool) {\n    return;\n    if (c) {\n        let a = 1;\n    }\n    while (c) {\n        let d = 3;\n    }\n}\n\
         G(c: bool) {\n    do {\n        return;\n    } while (c);\n}\n",
    );
    assert_eq!(
        lowered.dump("F"),
        "\
fn UsersApi.F(c#0: in bool) -> () {
    let _0: ();
    let c#0: in bool;

    bb0: {
        _0 = (); // 2:5
        return; // 2:5
    }
}
"
    );
    // The condition of a `do` whose body always returns is not lowered.
    assert_eq!(lowered.code("G"), ["goto bb1;", "_0 = ();", "return;"]);
}

#[test]
fn a_jump_in_unreachable_code_adds_no_terminator() {
    let lowered = lowered(
        "F() {\n    while (true) {\n        break;\n        continue;\n    }\n    return;\n    return;\n}\n",
    );
    assert_eq!(
        lowered.code("F"),
        ["goto bb1;", "goto bb2;", "_0 = ();", "return;",]
    );
}

#[test]
fn do_while_false_runs_once_shape() {
    let lowered =
        lowered("F() {\n    var once = 0;\n    do {\n        once++;\n    } while (false);\n}\n");
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(once#0);",
            "once#0 = 0;",
            "goto bb1;",
            "once#0 = copy once#0 + 1;",
            "goto bb2;",
            "goto bb3;",
            "_0 = ();",
            "storage_dead(once#0);",
            "return;",
        ]
    );
}

#[test]
fn do_while_tests_its_condition_after_the_body() {
    let lowered =
        lowered("F() {\n    var s = 0;\n    do {\n        s++;\n    } while (s < 3);\n}\n");
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(s#0);",
            "s#0 = 0;",
            "goto bb1;",
            "s#0 = copy s#0 + 1;",
            "goto bb2;",
            "storage_live(_2);",
            "_2 = copy s#0 < 3;",
            "switch copy _2 [false -> bb5] otherwise bb4;",
            "_0 = ();",
            "storage_dead(s#0);",
            "return;",
            "storage_dead(_2);",
            "goto bb1;",
            "storage_dead(_2);",
            "goto bb3;",
        ]
    );
}

#[test]
fn a_loop_whose_condition_is_true_ends_only_by_break() {
    let lowered = lowered(
        "F(): int {\n    var i = 0;\n    while (true) {\n        i++;\n    }\n}\nG(): int {\n    var i = 0;\n    do {\n        i++;\n    } while (true);\n}\nH() {\n    for (;;) {\n        break;\n    }\n}\nK(): int {\n    for (var i = 0; true; i++) {\n    }\n}\n",
    );
    // No `return` follows a loop that never ends.
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(i#0);",
            "i#0 = 0;",
            "goto bb1;",
            "i#0 = copy i#0 + 1;",
            "goto bb1;"
        ]
    );
    assert_eq!(
        lowered.code("G"),
        [
            "storage_live(i#0);",
            "i#0 = 0;",
            "goto bb1;",
            "i#0 = copy i#0 + 1;",
            "goto bb2;",
            "goto bb1;"
        ]
    );
    assert_eq!(
        lowered.code("H"),
        ["goto bb1;", "goto bb2;", "_0 = ();", "return;"]
    );
    assert_eq!(
        lowered.code("K"),
        [
            "storage_live(i#0);",
            "i#0 = 0;",
            "goto bb1;",
            "goto bb2;",
            "i#0 = copy i#0 + 1;",
            "goto bb1;"
        ]
    );
}

#[test]
fn a_body_whose_every_path_returns_needs_no_return() {
    let lowered = lowered(
        "F(c: bool): int {\n    if (c) {\n        return 1;\n    } else {\n        return 2;\n    }\n}\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "switch copy (*c#0) [false -> bb2] otherwise bb1;",
            "_0 = 1;",
            "return;",
            "_0 = 2;",
            "return;"
        ]
    );
}

#[test]
fn if_without_else_joins_after_the_branch() {
    let lowered = lowered(
        "F(c: bool) {\n    var n = 0;\n    if (c) {\n        n = 1;\n    }\n    n = 2;\n}\n",
    );
    let body = &lowered.mir("F").bodies[0];
    let TerminatorKind::Switch {
        discr,
        targets,
        otherwise,
    } = &body.blocks[0].terminator.kind
    else {
        panic!("not a switch: {:?}", body.blocks[0].terminator);
    };
    assert!(matches!(discr, Operand::Copy(_)), "{discr:?}");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].0, Const::Bool(false));
    assert_eq!((otherwise.0, targets[0].1.0), (1, 2));
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(n#1);",
            "n#1 = 0;",
            "switch copy (*c#0) [false -> bb2] otherwise bb1;",
            "n#1 = 1;",
            "goto bb3;",
            "goto bb3;",
            "n#1 = 2;",
            "_0 = ();",
            "storage_dead(n#1);",
            "return;",
        ]
    );
}

#[test]
fn conditional_expression_writes_one_temp() {
    let lowered = lowered("F(c: bool): int {\n    let x = c ? 1 : 2;\n    return x;\n}\n");
    assert_eq!(lowered.mir("F").bodies[0].locals.len(), 4);
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(x#1);",
            "storage_live(_3);",
            "switch copy (*c#0) [false -> bb2] otherwise bb1;",
            "_3 = 1;",
            "goto bb3;",
            "_3 = 2;",
            "goto bb3;",
            "x#1 = copy _3;",
            "storage_dead(_3);",
            "_0 = copy x#1;",
            "storage_dead(x#1);",
            "return;",
        ]
    );
}

#[test]
fn the_branches_of_a_conditional_end_their_own_temporaries() {
    let lowered =
        lowered("G(x: int): int => x;\nF(c: bool, n: int): int => n + (c ? G(n) + 1 : 0);\n");
    let code = lowered.code("F");
    // The temporaries open before the branch (`n` copied, the value of
    // `?:`) end once, after the sum; those of `G(n) + 1` end in its
    // branch.
    assert_in_order(
        &code,
        &[
            "storage_live(_3);",
            "storage_live(_4);",
            "switch copy (*c#0) [false -> bb2] otherwise bb1;",
            "_4 = 0;",
            "goto bb4;",
            "storage_dead(_5);",
            "goto bb4;",
            "_0 = copy _3 + copy _4;",
            "storage_dead(_4);",
            "storage_dead(_3);",
            "return;",
        ],
    );
    for temp in ["storage_dead(_3);", "storage_dead(_4);"] {
        assert_eq!(
            code.iter().filter(|line| *line == temp).count(),
            1,
            "{}",
            code.join("\n")
        );
    }
}

#[test]
fn a_condition_with_temporaries_ends_them_in_both_branches() {
    let lowered =
        lowered("F(n: int) {\n    var m = n;\n    if (m + 1 > 2) {\n        m = 0;\n    }\n}\n");
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(m#1);",
            "m#1 = copy (*n#0);",
            "storage_live(_3);",
            "_3 = copy m#1 + 1;",
            "storage_live(_4);",
            "_4 = copy _3 > 2;",
            "switch copy _4 [false -> bb2] otherwise bb1;",
            "storage_dead(_4);",
            "storage_dead(_3);",
            "m#1 = 0;",
            "goto bb3;",
            "storage_dead(_4);",
            "storage_dead(_3);",
            "goto bb3;",
            "_0 = ();",
            "storage_dead(m#1);",
            "return;",
        ]
    );
}

#[test]
fn locals_inside_control_flow_are_declared() {
    let lowered = lowered(
        "var n = 0;\nif (n > 0) { let a = 1; } else { let b = 2; }\nwhile (n < 1) { let c = 3; n++; }\ndo { let d = 4; } while (false);\nfor (var i = 0; i < 1; i++) { let e = 5; }\nunsafe { let f = 6; }\n",
    );
    let body = &lowered.mir("top-level").bodies[0];
    let names: Vec<&str> = body
        .locals
        .iter()
        .filter_map(|decl| decl.source.as_ref())
        .map(|source| source.name.as_str())
        .collect();
    assert_eq!(names, ["n", "a", "b", "c", "d", "i", "e", "f"]);
}

#[test]
fn diverging_calls_in_value_positions_do_not_return() {
    let lowered = lowered(
        "A(): int => Todo();\nB(): int {\n    return Todo();\n}\nC() {\n    let x: int = Todo();\n}\nD() => Todo();\n",
    );
    for name in ["A", "B", "D"] {
        assert_eq!(
            lowered.code(name),
            ["call Std.Todo{fn Std.Todo}() -> !;"],
            "{name}"
        );
    }
    assert_eq!(
        lowered.code("C"),
        ["storage_live(x#0);", "call Std.Todo{fn Std.Todo}() -> !;"]
    );
}

#[test]
fn a_short_circuit_in_a_loop_condition() {
    let lowered = lowered("H(): bool => true;\nF(a: bool) {\n    while (a && H()) {\n    }\n}\n");
    // `H` is called only in bb2, which the switch reaches when `a` is true;
    // the condition's temporary ends at the start of both successors.
    assert_eq!(
        lowered.code("F"),
        [
            "goto bb1;",
            "storage_live(_2);",
            "switch copy (*a#0) [false -> bb3] otherwise bb2;",
            "_2 = call UsersApi.H{fn UsersApi.H}() -> bb4;",
            "_2 = false;",
            "goto bb5;",
            "goto bb5;",
            "switch copy _2 [false -> bb7] otherwise bb6;",
            "storage_dead(_2);",
            "goto bb1;",
            "storage_dead(_2);",
            "goto bb8;",
            "_0 = ();",
            "return;",
        ]
    );
}

#[test]
fn break_from_an_inner_loop_ends_only_its_locals() {
    let lowered = lowered(
        "F() {\n    while (true) {\n        let x = 1;\n        while (true) {\n            let y = 2;\n            break;\n        }\n        return;\n    }\n}\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "goto bb1;",
            "storage_live(x#0);",
            "x#0 = 1;",
            "goto bb2;",
            "storage_live(y#1);",
            "y#1 = 2;",
            "storage_dead(y#1);",
            "goto bb3;",
            "_0 = ();",
            "storage_dead(x#0);",
            "return;",
        ]
    );
}

#[test]
fn return_from_a_for_body_ends_the_init_local() {
    let lowered = lowered("F() {\n    for (var i = 0; i < 3; i++) {\n        return;\n    }\n}\n");
    // The update, which nothing reaches, is not lowered.
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(i#0);",
            "i#0 = 0;",
            "goto bb1;",
            "storage_live(_2);",
            "_2 = copy i#0 < 3;",
            "switch copy _2 [false -> bb3] otherwise bb2;",
            "storage_dead(_2);",
            "_0 = ();",
            "storage_dead(i#0);",
            "return;",
            "storage_dead(_2);",
            "goto bb4;",
            "storage_dead(i#0);",
            "_0 = ();",
            "return;",
        ]
    );
}

#[test]
fn a_diverging_call_as_an_operand_ends_its_expression() {
    let lowered = lowered(
        "G(x: int): int => x;\nA(): int => G(Todo());\nB(): int => 1 + Todo();\n\
         C() {\n    Console.WriteLine(Todo());\n}\nD() {\n    if (Todo()) {\n    }\n}\n\
         E() {\n    while (Todo()) {\n    }\n}\nF(a: bool): bool => a && Todo();\n\
         H(a: bool): bool => Todo() && a;\nK() {\n    let x = Todo();\n}\n",
    );
    for name in ["A", "B", "C", "D"] {
        assert_eq!(
            lowered.code(name),
            ["call Std.Todo{fn Std.Todo}() -> !;"],
            "{name}"
        );
    }
    assert_eq!(
        lowered.code("E"),
        ["goto bb1;", "call Std.Todo{fn Std.Todo}() -> !;"]
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_2);",
            "switch copy (*a#0) [false -> bb2] otherwise bb1;",
            "call Std.Todo{fn Std.Todo}() -> !;",
            "_2 = false;",
            "goto bb3;",
            "_0 = copy _2;",
            "storage_dead(_2);",
            "return;",
        ]
    );
    assert_eq!(
        lowered.code("H"),
        ["storage_live(_2);", "call Std.Todo{fn Std.Todo}() -> !;"]
    );
    assert_eq!(
        lowered.dump("K"),
        "\
fn UsersApi.K() -> () {
    let _0: ();
    let x#0: !;

    bb0: {
        storage_live(x#0); // 18:9
        call Std.Todo{fn Std.Todo}() -> !; // 18:13
    }
}
"
    );
}

#[test]
fn blocks_are_numbered_without_gaps() {
    // The join of the `if` is never reached, as both arms return, so
    // lowering drops it and the blocks after it move down.
    let lowered = lowered(
        "F(n: int): int {\n    if (n < 2) {\n        return 1;\n    } else {\n        return 2;\n    }\n}\n\
         G(n: int): int {\n    if (n < 2) {\n        return 1;\n    }\n    return 2;\n}\n",
    );
    for name in ["F", "G"] {
        let dump = lowered.dump(name);
        let body = &lowered.mir(name).bodies[0];
        for index in 0..body.blocks.len() {
            assert!(dump.contains(&format!("bb{index}: {{")), "{dump}");
        }
        assert!(
            !dump.contains(&format!("bb{}", body.blocks.len())),
            "{dump}"
        );
        assert!(body.blocks.iter().all(|block| {
            block
                .terminator
                .kind
                .successors()
                .iter()
                .all(|target| target.index() < body.blocks.len())
        }));
    }
    assert_eq!(lowered.mir("F").bodies[0].blocks.len(), 3);
}

mod numbering {
    use mora_span::{FileId, Span, TextRange, TextSize};

    use crate::lower::number_densely;
    use crate::{
        Block, BlockId, Body, Const, Operand, Statement, StatementKind, Terminator, TerminatorKind,
    };

    fn span() -> Span {
        Span::new(FileId::new(0), TextRange::empty(TextSize::new(0)))
    }

    fn block(statements: usize, kind: TerminatorKind) -> Block {
        Block {
            statements: (0..statements)
                .map(|_| Statement {
                    kind: StatementKind::Nop,
                    span: span(),
                })
                .collect(),
            terminator: Terminator { kind, span: span() },
        }
    }

    fn body(blocks: Vec<Block>) -> Body {
        Body {
            name: "F".to_owned(),
            params: 0,
            locals: Vec::new(),
            blocks,
            span: span(),
        }
    }

    fn kinds(body: &Body) -> Vec<&TerminatorKind> {
        body.blocks.iter().map(|b| &b.terminator.kind).collect()
    }

    #[test]
    fn only_empty_unreachable_blocks_nothing_jumps_to_are_dropped() {
        let switch = TerminatorKind::Switch {
            discr: Operand::Const(Const::Bool(true)),
            targets: vec![(Const::Bool(true), BlockId(2))],
            otherwise: BlockId(4),
        };
        let mut body = body(vec![
            block(0, switch),
            // Holds a statement: stays.
            block(1, TerminatorKind::Unreachable),
            block(0, TerminatorKind::Goto(BlockId(5))),
            // Empty, ends in `unreachable`, nothing jumps to it: dropped.
            block(0, TerminatorKind::Unreachable),
            // Empty and ends in `unreachable`, but a switch jumps to it.
            block(0, TerminatorKind::Unreachable),
            // Empty, ends in something else: stays.
            block(0, TerminatorKind::Return),
        ]);
        number_densely(&mut body);
        assert_eq!(
            kinds(&body),
            [
                &TerminatorKind::Switch {
                    discr: Operand::Const(Const::Bool(true)),
                    targets: vec![(Const::Bool(true), BlockId(2))],
                    otherwise: BlockId(3),
                },
                &TerminatorKind::Unreachable,
                &TerminatorKind::Goto(BlockId(4)),
                &TerminatorKind::Unreachable,
                &TerminatorKind::Return,
            ]
        );
        assert_eq!(body.blocks[1].statements.len(), 1);
    }

    #[test]
    fn the_entry_block_stays_even_when_it_is_empty_and_unreachable() {
        let mut body = body(vec![
            block(0, TerminatorKind::Unreachable),
            block(0, TerminatorKind::Return),
        ]);
        number_densely(&mut body);
        assert_eq!(
            kinds(&body),
            [&TerminatorKind::Unreachable, &TerminatorKind::Return]
        );
    }
}

#[test]
fn a_conditional_of_assignments_is_a_statement() {
    let lowered = lowered("F(c: bool) {\n    var x = 0;\n    c ? x = 1 : x = 2;\n}\n");
    assert_in_order(
        &lowered.code("F"),
        &[
            "switch copy (*c#0) [false -> bb2] otherwise bb1;",
            "x#1 = 1;",
            "goto bb3;",
            "x#1 = 2;",
            "goto bb3;",
        ],
    );
}

#[test]
fn a_conditional_of_conditionals_of_assignments_is_a_statement() {
    let lowered = lowered(
        "F(c: bool, d: bool) {\n    var x = 0;\n    \
         c ? (d ? x = 1 : x = 2) : (d ? x = 3 : x = 4);\n}\n",
    );
    // Each inner conditional joins on its own, then goes to the outer join.
    assert_in_order(
        &lowered.code("F"),
        &[
            "switch copy (*c#0) [false -> bb2] otherwise bb1;",
            "switch copy (*d#1) [false -> bb4] otherwise bb3;",
            "switch copy (*d#1) [false -> bb8] otherwise bb7;",
            "x#2 = 1;",
            "goto bb5;",
            "x#2 = 2;",
            "goto bb5;",
            "goto bb6;",
            "return;",
            "x#2 = 3;",
            "goto bb9;",
            "x#2 = 4;",
            "goto bb9;",
            "goto bb6;",
        ],
    );
}

#[test]
fn a_conditional_of_assignments_in_a_local_function_is_a_statement() {
    let lowered = lowered(
        "F(c: bool) {\n    var x = 0;\n    var y = 0;\n    G() => c ? x = 1 : y = 2;\n    G();\n}\n",
    );
    assert_eq!(lowered.bodies("F").len(), 2);
    let code = body_code(&lowered, "F", 1);
    assert!(code.iter().any(|l| l.contains("= 1;")), "{code:?}");
    assert!(code.iter().any(|l| l.contains("= 2;")), "{code:?}");
}

#[test]
fn a_conditional_of_writes_is_a_statement() {
    let lowered =
        lowered("F(c: bool) {\n    c ? Console.WriteLine(\"a\") : Console.WriteLine(\"b\");\n}\n");
    assert_in_order(
        &lowered.code("F"),
        &[
            "call Std.Console.WriteLine{fn Std.Console.WriteLine}(copy _3) -> bb3;",
            "call Std.Console.WriteLine{fn Std.Console.WriteLine}(copy _5) -> bb5;",
        ],
    );
}

#[test]
fn a_conditional_statement_ends_the_temporaries_of_each_branch() {
    let lowered = lowered(
        "F(c: bool) {\n    c ? A(G() + 1) : B();\n}\nA(x: int) {}\nB() {}\nG(): int => 1;\n",
    );
    // The `then` branch ends its own temporaries before the join; the
    // `else` branch made none, and the validator accepts the join.
    assert_in_order(
        &lowered.code("F"),
        &[
            "storage_live(_2);",
            "call UsersApi.A{fn UsersApi.A}(copy _4) -> bb4;",
            "storage_dead(_4);",
            "storage_dead(_3);",
            "storage_dead(_2);",
            "goto bb5;",
        ],
    );
}

#[test]
fn a_conditional_of_calls_is_a_statement() {
    let lowered = lowered("F(c: bool) {\n    c ? A() : B();\n}\nA() {}\nB() {}\n");
    let code = lowered.code("F");
    assert!(code.iter().any(|l| l.contains("UsersApi.A")), "{code:?}");
    assert!(code.iter().any(|l| l.contains("UsersApi.B")), "{code:?}");
}

#[test]
fn a_break_gets_past_a_do_condition_that_does_not_return() {
    let lowered = lowered(
        "F(c: bool) {\n    do {\n        if (c) {\n            break;\n        }\n    } while (Todo());\n}\n",
    );
    // The condition in bb2 does not return, and the `break` in bb4 goes
    // to the end of the loop all the same.
    assert_eq!(
        lowered.code("F"),
        [
            "goto bb1;",
            "switch copy (*c#0) [false -> bb5] otherwise bb4;",
            "call Std.Todo{fn Std.Todo}() -> !;",
            "_0 = ();",
            "return;",
            "goto bb3;",
            "goto bb6;",
            "goto bb2;",
        ]
    );
}

#[test]
fn a_for_whose_body_is_one_statement_ends_its_locals_after_it() {
    let lowered =
        lowered("F() {\n    var n = 0;\n    for (var i = 0; i < 3; i++)\n        n += i;\n}\n");
    let dump = lowered.dump("F");
    // Without a closing brace, `i` ends where the body's statement does.
    assert!(dump.contains("storage_dead(i#1); // 4:16"), "{dump}");
    assert_in_order(
        &lowered.code("F"),
        &[
            "n#0 = copy n#0 + copy i#1;",
            "storage_dead(i#1);",
            "i#1 = copy i#1 + 1;",
        ],
    );
}

#[test]
fn a_conditional_whose_branches_do_not_return_has_no_value() {
    let lowered = lowered("F(c: bool): int => c ? Todo() : Todo();\n");
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_2);",
            "switch copy (*c#0) [false -> bb2] otherwise bb1;",
            "call Std.Todo{fn Std.Todo}() -> !;",
            "call Std.Todo{fn Std.Todo}() -> !;",
        ]
    );
}
