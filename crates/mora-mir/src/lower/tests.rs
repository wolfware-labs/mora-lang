//! Tests of lowering, each from source text through the front end.

use mora_hir::test_support::{TestDb, app, codes, file_named, item_named};
use mora_hir::{BodyOwner, ItemId, body, body_owners, diagnostics, item_tree, parse};
use mora_span::{Dependency, Project, ProjectKind, SourceFile};

use crate::{
    Callee, Const, Mir, Operand, Place, Projection, Rvalue, StatementKind, TerminatorKind, mir,
    mir_dump, validate, write_mir,
};

/// A file of an app that the front end reads and checks without an error.
struct Lowered {
    db: TestDb,
    project: Project,
    file: SourceFile,
}

/// `text` as `src/Program.mr`, alone in an app.
fn lowered(text: &str) -> Lowered {
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", text)]);
    in_project(db, project)
}

fn in_project(db: TestDb, project: Project) -> Lowered {
    let file = file_named(&db, project, "src/Program.mr");
    let syntax: Vec<String> = parse(&db, file)
        .errors()
        .iter()
        .map(|error| error.code.to_string())
        .collect();
    assert_eq!(syntax, Vec::<String>::new(), "{}", file.text(&db));
    assert_eq!(
        codes(diagnostics(&db, project)),
        Vec::<String>::new(),
        "{}",
        file.text(&db)
    );
    Lowered { db, project, file }
}

impl Lowered {
    /// The owner of the function `name`, or of the top-level statements
    /// for `top-level`.
    fn owner(&self, name: &str) -> BodyOwner {
        if name == "top-level" {
            return BodyOwner::TopLevel;
        }
        BodyOwner::Item(self.item(name).item)
    }

    /// The item `name` declared in the file.
    fn item(&self, name: &str) -> ItemId {
        item_named(&self.db, self.project, self.file, name)
    }

    fn mir(&self, name: &str) -> &Mir {
        self.mir_of(self.owner(name))
    }

    /// The MIR of `owner`, validated.
    fn mir_of(&self, owner: BodyOwner) -> &Mir {
        let mir = mir(&self.db, self.project, self.file, owner);
        assert_eq!(validate(&self.db, mir), Ok(()));
        mir
    }

    /// The message of the internal error that lowering the body of `name`
    /// panics with.
    fn internal_error(&self, name: &str) -> String {
        self.internal_error_of(self.owner(name))
    }

    /// The message of the internal error that lowering the body of `owner`
    /// panics with.
    fn internal_error_of(&self, owner: BodyOwner) -> String {
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            mir(&self.db, self.project, self.file, owner);
        }))
        .expect_err("an internal error");
        panic
            .downcast_ref::<String>()
            .expect("a formatted message")
            .clone()
    }

    /// The owner of the initializer of the field `field` of the type `ty`.
    fn initializer(&self, ty: &str, field: &str) -> BodyOwner {
        let tree = item_tree(&self.db, self.file);
        let (item, data) = tree
            .items()
            .find(|(_, item)| item.name == ty)
            .expect("the type");
        let index = data
            .values
            .iter()
            .position(|value| value.name == field)
            .expect("the field");
        BodyOwner::Value(item, u32::try_from(index).expect("a small index"))
    }

    /// The owner of the member at `index` of the type `ty` that is neither
    /// an item nor a value member: a constructor, an operator and the like.
    fn member(&self, ty: &str, index: u32) -> BodyOwner {
        BodyOwner::Member(self.item(ty).item, index)
    }

    /// The names of the bodies of `name`, in order.
    fn bodies(&self, name: &str) -> Vec<String> {
        self.mir(name)
            .bodies
            .iter()
            .map(|body| body.name.clone())
            .collect()
    }

    /// The dump of the body of `name`.
    fn dump(&self, name: &str) -> String {
        let mut out = String::new();
        write_mir(&mut out, &self.db, Some(self.file), self.mir(name));
        out
    }

    /// The statements and terminators of the body of `name`, one per line,
    /// without their spans.
    fn code(&self, name: &str) -> Vec<String> {
        code(&self.dump(name))
    }
}

/// The statements and terminators of a dump, without their spans.
fn code(dump: &str) -> Vec<String> {
    dump.lines()
        .filter_map(|line| line.split_once(" // "))
        .map(|(code, _)| code.trim().to_owned())
        .collect()
}

/// Asserts that `lines` holds `expected` in order, other lines between them.
#[track_caller]
fn assert_in_order(lines: &[String], expected: &[&str]) {
    let mut rest = lines.iter();
    for want in expected {
        assert!(
            rest.any(|line| line == want),
            "`{want}` missing or out of order in:\n{}",
            lines.join("\n")
        );
    }
}

#[test]
#[should_panic(expected = "MR0016")]
fn the_helper_rejects_a_lexical_error() {
    lowered("let n = 1;\nlet s = $$\"{{n}} {n}\";\n");
}

#[test]
fn lowers_arithmetic_with_promotion() {
    let lowered = lowered("let b1: byte = 1;\nlet b2: byte = 2;\nlet s = b1 + b2;\n");
    assert_eq!(
        lowered.dump("top-level"),
        "\
fn top-level() -> () {
    let _0: ();
    let b1#0: byte;
    let b2#1: byte;
    let s#2: int;
    let _4: int;
    let _5: int;

    bb0: {
        storage_live(b1#0); // 1:5
        b1#0 = 1; // 1:16
        storage_live(b2#1); // 2:5
        b2#1 = 2; // 2:16
        storage_live(s#2); // 3:5
        storage_live(_4); // 3:9
        _4 = (implicit int)copy b1#0; // 3:9
        storage_live(_5); // 3:14
        _5 = (implicit int)copy b2#1; // 3:14
        s#2 = copy _4 + copy _5; // 3:9
        storage_dead(_5); // 3:9
        storage_dead(_4); // 3:9
        _0 = (); // 3:17
        storage_dead(s#2); // 3:17
        storage_dead(b2#1); // 3:17
        storage_dead(b1#0); // 3:17
        return; // 3:17
    }
}
"
    );
}

#[test]
fn a_top_level_return_gives_the_generated_main_its_type() {
    let lowered = lowered("Console.WriteLine(1);\nreturn 3;\n");
    assert_eq!(
        lowered.code("top-level"),
        [
            "storage_live(_1);",
            "_1 = 1;",
            "storage_live(_2);",
            "_2 = &in _1;",
            "call Std.Console.WriteLine{fn Std.Console.WriteLine}(copy _2) -> bb1;",
            "storage_dead(_2);",
            "storage_dead(_1);",
            "_0 = 3;",
            "return;",
        ]
    );
    assert!(
        lowered
            .dump("top-level")
            .starts_with("fn top-level() -> int {")
    );
}

#[test]
fn lowers_wrapping_ops() {
    let lowered =
        lowered("var a = 1;\nlet b = a +% 2;\nlet c = a -% b;\nlet d = a *% c;\nlet e = a + b;\n");
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "b#1 = copy a#0 +% 2;",
            "c#2 = copy a#0 -% copy b#1;",
            "d#3 = copy a#0 *% copy c#2;",
            "e#4 = copy a#0 + copy b#1;",
        ],
    );
}

#[test]
fn every_operator_keeps_its_meaning() {
    let lowered = lowered(
        "let a = 7;\nlet b = 2;\nlet t = true;\n\
         let r = (a - b, a * b, a / b, a % b, a << b, a >> b, a >>> b, a & b, a | b, a ^ b);\n\
         let c = (a == b, a != b, a < b, a <= b, a > b, a >= b, t & t, t | t, t ^ t);\n",
    );
    let code = lowered.code("top-level");
    assert_in_order(
        &code,
        &[
            "_6 = copy a#0 - copy b#1;",
            "_7 = copy a#0 * copy b#1;",
            "_8 = copy a#0 / copy b#1;",
            "_9 = copy a#0 % copy b#1;",
            "_10 = copy a#0 << copy b#1;",
            "_11 = copy a#0 >> copy b#1;",
            "_12 = copy a#0 >>> copy b#1;",
            "_13 = copy a#0 & copy b#1;",
            "_14 = copy a#0 | copy b#1;",
            "_15 = copy a#0 ^ copy b#1;",
            "r#3 = (copy _6, copy _7, copy _8, copy _9, copy _10, copy _11, copy _12, copy _13, copy _14, copy _15);",
            "_16 = copy a#0 == copy b#1;",
            "_17 = copy a#0 != copy b#1;",
            "_18 = copy a#0 < copy b#1;",
            "_19 = copy a#0 <= copy b#1;",
            "_20 = copy a#0 > copy b#1;",
            "_21 = copy a#0 >= copy b#1;",
            "_22 = copy t#2 & copy t#2;",
            "_23 = copy t#2 | copy t#2;",
            "_24 = copy t#2 ^ copy t#2;",
        ],
    );
}

#[test]
fn unary_operators_and_negated_literals() {
    let lowered = lowered(
        "let a = 5;\nlet t = true;\nlet u: uint = 3;\nlet s: sbyte = -128;\n\
         let n = -a;\nlet c = ~a;\nlet f = !t;\nlet p = +a;\nlet w = -u;\nlet m = -1.5;\nlet k = -1u;\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "s#3 = -128;",
            "n#4 = -copy a#0;",
            "c#5 = ~copy a#0;",
            "f#6 = !copy t#1;",
            "p#7 = copy a#0;",
            "_12 = (implicit long)copy u#2;",
            "w#8 = -copy _12;",
            "m#9 = -1.5;",
            "_13 = (implicit long)1;",
            "k#10 = -copy _13;",
        ],
    );
}

#[test]
fn a_negated_literal_is_one_constant() {
    let lowered = lowered("let b: sbyte = -128;\nlet x: long = -1;\nlet r = -2.5;\n");
    assert_in_order(
        &lowered.code("top-level"),
        &["b#0 = -128;", "x#1 = -1;", "r#2 = -2.5;"],
    );
    let body = &lowered.mir("top-level").bodies[0];
    let stored = |n: usize| match &body.blocks[0].statements[n].kind {
        crate::StatementKind::Assign(_, crate::Rvalue::Use(Operand::Const(value))) => value.clone(),
        other => panic!("not a constant: {other:?}"),
    };
    assert_eq!(stored(1), Const::Int(-128, mora_hir::Primitive::SByte));
    assert_eq!(stored(3), Const::Int(-1, mora_hir::Primitive::Long));
}

#[test]
fn literals_and_inferred_constants_are_constants() {
    let lowered = lowered(
        "let c = 'a';\nlet s = \"a\\tb\";\nlet t = false;\nlet r = 1.5;\nlet f: float = 0.1;\n\
         let d: double = 2;\nlet top: byte = 200 + 55;\nlet q: double = 1.0 / 4;\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "c#0 = 'a';",
            "s#1 = \"a\\tb\";",
            "t#2 = false;",
            "r#3 = 1.5;",
            "f#4 = 0.1;",
            "d#5 = 2.0;",
            "top#6 = 255;",
            "q#7 = 0.25;",
        ],
    );
    let body = &lowered.mir("top-level").bodies[0];
    let assigned: Vec<_> = body.blocks[0]
        .statements
        .iter()
        .filter_map(|statement| match &statement.kind {
            crate::StatementKind::Assign(_, crate::Rvalue::Use(Operand::Const(value))) => {
                Some(value.clone())
            }
            _ => None,
        })
        .collect();
    assert!(
        assigned.contains(&Const::Real(2.0f64.to_bits(), mora_hir::Primitive::Double)),
        "{assigned:?}"
    );
    assert!(
        assigned.contains(&Const::Int(255, mora_hir::Primitive::Byte)),
        "{assigned:?}"
    );
}

#[test]
fn casts_and_conversions_are_casts() {
    let lowered = lowered(
        "let l = 300;\nlet b = (byte)l;\nvar w: long = 1;\nw = l;\nlet i = (int)l;\nlet x = (long)b + 1;\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "b#1 = (byte)copy l#0;",
            "w#2 = (implicit long)copy l#0;",
            "i#3 = (int)copy l#0;",
            "_6 = (long)copy b#1;",
            "x#4 = copy _6 + 1;",
        ],
    );
}

#[test]
fn compound_assignment_casts_back() {
    let lowered = lowered("var b: byte = 1;\nb += 1;\nvar n = 2;\nn *= 3;\nb <<= 2;\n");
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "storage_live(_3);",
            "_3 = (implicit int)copy b#0;",
            "storage_live(_4);",
            "_4 = (implicit int)1;",
            "storage_live(_5);",
            "_5 = copy _3 + copy _4;",
            "b#0 = (byte)copy _5;",
            "storage_dead(_5);",
            "storage_dead(_4);",
            "storage_dead(_3);",
            "n#1 = copy n#1 * 3;",
            "_6 = (implicit int)copy b#0;",
            "_7 = copy _6 << 2;",
            "b#0 = (byte)copy _7;",
        ],
    );
}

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
fn postfix_increment_yields_old_value() {
    let lowered = lowered("var i = 1;\nlet j = i++;\ni--;\nlet k = ++i;\n--i;\n");
    assert_eq!(
        lowered.code("top-level"),
        [
            "storage_live(i#0);",
            "i#0 = 1;",
            "storage_live(j#1);",
            "storage_live(_4);",
            "_4 = copy i#0;",
            "i#0 = copy i#0 + 1;",
            "j#1 = copy _4;",
            "storage_dead(_4);",
            "i#0 = copy i#0 - 1;",
            "storage_live(k#2);",
            "i#0 = copy i#0 + 1;",
            "k#2 = copy i#0;",
            "i#0 = copy i#0 - 1;",
            "_0 = ();",
            "storage_dead(k#2);",
            "storage_dead(j#1);",
            "storage_dead(i#0);",
            "return;",
        ]
    );
}

#[test]
fn a_step_of_a_real_adds_a_real_one() {
    let lowered = lowered("var x = 1.5;\nx++;\nvar f: float = 1;\nf--;\n");
    let body = &lowered.mir("top-level").bodies[0];
    let ones: Vec<_> = body.blocks[0]
        .statements
        .iter()
        .filter_map(|statement| match &statement.kind {
            crate::StatementKind::Assign(_, crate::Rvalue::Binary(_, _, Operand::Const(one))) => {
                Some(one.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        ones,
        [
            Const::Real(1.0f64.to_bits(), mora_hir::Primitive::Double),
            Const::Real(1.0f64.to_bits(), mora_hir::Primitive::Float)
        ]
    );
}

#[test]
fn a_place_read_before_an_operand_with_effects_is_copied_first() {
    let lowered = lowered("var x = 1;\nlet y = x + x++;\nlet z = x + 1;\nlet w = x++ + x;\n");
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_5 = copy x#0;",
            "_6 = copy x#0;",
            "x#0 = copy x#0 + 1;",
            "y#1 = copy _5 + copy _6;",
            "z#2 = copy x#0 + 1;",
            "_7 = copy x#0;",
            "x#0 = copy x#0 + 1;",
            "w#3 = copy _7 + copy x#0;",
        ],
    );
}

#[test]
fn only_an_operand_that_may_change_the_place_copies_it() {
    let lowered = lowered(
        "var x = 1;\nlet a = x + -x;\nlet b = x + x * 2;\nlet c = x + (int)x;\n\
         let d = x + -x++;\nlet e = x + (1 + x++);\nlet v = x++ + x++;\n",
    );
    assert_eq!(
        lowered.code("top-level")[2..],
        [
            "storage_live(a#1);",
            "storage_live(_8);",
            "_8 = -copy x#0;",
            "a#1 = copy x#0 + copy _8;",
            "storage_dead(_8);",
            "storage_live(b#2);",
            "storage_live(_9);",
            "_9 = copy x#0 * 2;",
            "b#2 = copy x#0 + copy _9;",
            "storage_dead(_9);",
            "storage_live(c#3);",
            "storage_live(_10);",
            "_10 = (int)copy x#0;",
            "c#3 = copy x#0 + copy _10;",
            "storage_dead(_10);",
            "storage_live(d#4);",
            "storage_live(_11);",
            "_11 = copy x#0;",
            "storage_live(_12);",
            "_12 = copy x#0;",
            "x#0 = copy x#0 + 1;",
            "storage_live(_13);",
            "_13 = -copy _12;",
            "d#4 = copy _11 + copy _13;",
            "storage_dead(_13);",
            "storage_dead(_12);",
            "storage_dead(_11);",
            "storage_live(e#5);",
            "storage_live(_14);",
            "_14 = copy x#0;",
            "storage_live(_15);",
            "_15 = copy x#0;",
            "x#0 = copy x#0 + 1;",
            "storage_live(_16);",
            "_16 = 1 + copy _15;",
            "e#5 = copy _14 + copy _16;",
            "storage_dead(_16);",
            "storage_dead(_15);",
            "storage_dead(_14);",
            "storage_live(v#6);",
            "storage_live(_17);",
            "_17 = copy x#0;",
            "x#0 = copy x#0 + 1;",
            "storage_live(_18);",
            "_18 = copy x#0;",
            "x#0 = copy x#0 + 1;",
            "v#6 = copy _17 + copy _18;",
            "storage_dead(_18);",
            "storage_dead(_17);",
            "_0 = ();",
            "storage_dead(v#6);",
            "storage_dead(e#5);",
            "storage_dead(d#4);",
            "storage_dead(c#3);",
            "storage_dead(b#2);",
            "storage_dead(a#1);",
            "storage_dead(x#0);",
            "return;",
        ]
    );
}

#[test]
fn a_step_whose_value_is_used_last_is_not_copied() {
    let lowered = lowered("var x = 1;\nlet p = 1 + ++x;\nlet t = (1, ++x);\n");
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "x#0 = copy x#0 + 1;",
            "p#1 = 1 + copy x#0;",
            "x#0 = copy x#0 + 1;",
            "t#2 = (1, copy x#0);",
        ],
    );
}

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
#[should_panic(expected = "the signature has 1 parameters but the body 0")]
fn a_parameter_without_a_local_is_an_internal_error() {
    // The parser recovers from the missing name, and the body declares no
    // local for the parameter; lowering never sees such a body from the
    // driver, which stops at the syntax error.
    let db = TestDb::new();
    let project = app(&db, &[("src/Program.mr", "F(: int) {}\n")]);
    let file = file_named(&db, project, "src/Program.mr");
    let tree = item_tree(&db, file);
    let (item, _) = tree
        .items()
        .find(|(_, item)| item.name == "F")
        .expect("the function");
    mir(&db, project, file, BodyOwner::Item(item));
}

#[test]
fn a_var_is_a_mutable_local() {
    let dump = lowered("var i = 1;\nlet j = 2;\n").dump("top-level");
    assert!(dump.contains("    let mut i#0: int;\n"), "{dump}");
    assert!(dump.contains("    let j#1: int;\n"), "{dump}");
}

#[test]
fn assignment_stores_the_converted_value() {
    let lowered = lowered("var x = 1;\nx = 2;\nvar t = (1, true);\nt = (x, false);\n");
    assert_in_order(
        &lowered.code("top-level"),
        &["x#0 = 2;", "t#1 = (1, true);", "t#1 = (copy x#0, false);"],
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
fn the_message_names_the_body_and_the_expression() {
    // The driver never lowers a body after an error; this one calls a name
    // that is not found (MR0127), so its call has no callee.
    let db = TestDb::new();
    let project = app(
        &db,
        &[("src/Program.mr", "F(): int {\n    return Missing();\n}\n")],
    );
    let file = file_named(&db, project, "src/Program.mr");
    assert_eq!(codes(diagnostics(&db, project)), ["MR0127"]);
    let lowered = Lowered { db, project, file };
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: the call has no callee: `Missing()` at 2:12"
    );
}

#[test]
fn a_broken_invariant_is_an_internal_error() {
    // The end of a body that returns a value is reachable only in a body
    // the control-flow checks report (MR0184), which the driver never
    // lowers; lowering it anyway breaks the invariant.
    let lowered = lowered("F(): int {\n}\n");
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: the end of a body that returns a value is reachable: `{\n}` at 1:10"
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
fn a_diverging_call_does_not_return() {
    let lowered = lowered("F(): int {\n    Todo();\n}\n");
    assert_eq!(
        lowered.code("F"),
        ["call Std.Todo{fn Std.Todo}() -> !;"],
        "{}",
        lowered.dump("F")
    );
}

/// `text` as `src/Program.mr` of an app whose standard library is the file
/// `std`, built by hand.
fn lowered_with_std(std: &str, text: &str) -> Lowered {
    let db = TestDb::new();
    let std = db.std_project(&[("src/Lib.mr", std)]);
    let project = db.project(
        "users-api",
        ProjectKind::App,
        &[("src/Program.mr", text)],
        vec![Dependency {
            name: "Std".to_owned(),
            project: std,
        }],
    );
    in_project(db, project)
}

#[test]
fn a_call_of_a_no_return_import_ends_its_block() {
    let lowered = lowered_with_std(
        "@NoReturn @Import(Lib = \"mora_rt\", Name = \"stop\")\npublic extern Stop(code: int);\n",
        "F(): int {\n    Stop(3);\n    let x = 1;\n}\n",
    );
    // The call has no block to go on in, and the code after it, which
    // nothing reaches, is gone with its local.
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = 3;",
            "storage_live(_2);",
            "_2 = &in _1;",
            "call Std.Stop{fn Std.Stop}(copy _2) -> !;"
        ],
        "{}",
        lowered.dump("F")
    );
    assert!(!lowered.dump("F").contains("x#"), "{}", lowered.dump("F"));
}

#[test]
fn a_read_of_a_getter_marked_no_return_goes_on_after_it() {
    // `@NoReturn` is for functions (§6.11): the read of an extension
    // getter is a call that returns, and the code after it is lowered, as
    // is a constant's. A type's getter is not lowered until M2.1.
    let lowered = lowered_with_std(
        "public extension (v: int) {\n    @NoReturn public G: int => v;\n}\n\
         @NoReturn public const C: int = 3;\n",
        "F(i: int): int {\n    let g = i.G;\n    return g + C;\n}\n",
    );
    let code = lowered.code("F");
    assert!(
        !code.iter().any(|line| line.ends_with("-> !;")),
        "{}",
        lowered.dump("F")
    );
    assert_eq!(
        code.last().map(String::as_str),
        Some("return;"),
        "{}",
        lowered.dump("F")
    );
}

#[test]
fn a_call_of_a_no_return_extension_method_ends_its_block() {
    let lowered = lowered_with_std(
        "public extension (v: int) {\n    @NoReturn public Fail(): int => v;\n}\n",
        "F(i: int): int {\n    i.Fail();\n    let x = 1;\n}\n",
    );
    let code = lowered.code("F");
    assert!(
        code.last().is_some_and(|last| last.ends_with("-> !;")),
        "{}",
        lowered.dump("F")
    );
    assert!(!lowered.dump("F").contains("x#"), "{}", lowered.dump("F"));
}

#[test]
fn a_call_of_a_no_return_local_function_ends_its_block() {
    // The standard library alone may write `@NoReturn`.
    let db = TestDb::new();
    let std = db.std_project(&[(
        "src/Program.mr",
        "public F(): int {\n    @NoReturn G() {}\n    G();\n    let x = 1;\n}\n",
    )]);
    let lowered = in_project(db, std);
    // `F` ends at the call, and `G`, its local function, follows it.
    assert_eq!(
        lowered.code("F"),
        ["call Std.F.G() -> !;", "_0 = ();", "return;"],
        "{}",
        lowered.dump("F")
    );
    assert!(!lowered.dump("F").contains("x#"), "{}", lowered.dump("F"));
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
fn literal_bytes_saturate() {
    use super::expr::saturated_int;
    assert_eq!(saturated_int(0), Const::Int(0, mora_hir::Primitive::Int));
    assert_eq!(
        saturated_int(2_147_483_647),
        Const::Int(2_147_483_647, mora_hir::Primitive::Int)
    );
    assert_eq!(
        saturated_int(2_147_483_648),
        Const::Int(2_147_483_647, mora_hir::Primitive::Int)
    );
    assert_eq!(
        saturated_int(usize::MAX),
        Const::Int(2_147_483_647, mora_hir::Primitive::Int)
    );
}

#[test]
fn unit_body_returns_unit() {
    let lowered = lowered("F() {\n    let x = 1;\n}\n");
    assert_eq!(
        lowered.dump("F"),
        "\
fn UsersApi.F() -> () {
    let _0: ();
    let x#0: int;

    bb0: {
        storage_live(x#0); // 2:9
        x#0 = 1; // 2:13
        _0 = (); // 3:1
        storage_dead(x#0); // 3:1
        return; // 3:1
    }
}
"
    );
}

#[test]
fn a_block_ends_the_storage_of_its_locals() {
    let lowered = lowered("{\n    let x = 1;\n}\nlet y = 2;\n");
    let dump = lowered.dump("top-level");
    assert_in_order(
        &code(&dump),
        &[
            "storage_live(x#0);",
            "x#0 = 1;",
            "storage_dead(x#0);",
            "storage_live(y#1);",
            "storage_dead(y#1);",
        ],
    );
    assert!(dump.contains("storage_dead(x#0); // 3:1\n"), "{dump}");
}

#[test]
fn parameters_are_borrowed_and_read_through_a_dereference() {
    let lowered = lowered("Add(a: int, b: int): int {\n    return a + b;\n}\n");
    assert_eq!(
        lowered.dump("Add"),
        "\
fn UsersApi.Add(a#0: in int, b#1: in int) -> int {
    let _0: int;
    let a#0: in int;
    let b#1: in int;

    bb0: {
        _0 = copy (*a#0) + copy (*b#1); // 2:12
        return; // 2:5
    }
}
"
    );
}

#[test]
fn return_ends_the_storage_of_every_local() {
    let lowered = lowered(
        "F(n: int): int {\n    let x = n;\n    {\n        let y = x;\n        return y + 1;\n    }\n}\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(x#1);",
            "x#1 = copy (*n#0);",
            "storage_live(y#2);",
            "y#2 = copy x#1;",
            "_0 = copy y#2 + 1;",
            "storage_dead(y#2);",
            "storage_dead(x#1);",
            "return;",
        ]
    );
}

#[test]
fn return_without_a_value_returns_unit() {
    let lowered = lowered("F() {\n    return;\n}\n");
    assert_eq!(lowered.code("F"), ["_0 = ();", "return;"]);
}

#[test]
fn a_return_value_is_converted() {
    let lowered = lowered("F(b: byte): long {\n    return b;\n}\n");
    assert_eq!(
        lowered.code("F"),
        ["_0 = (implicit long)copy (*b#0);", "return;"]
    );
}

#[test]
fn expression_bodies_return_their_value() {
    let lowered = lowered("Twice(x: int): int => x * 2;\nHello() => Console.WriteLine(\"hi\");\n");
    assert_eq!(lowered.code("Twice"), ["_0 = copy (*x#0) * 2;", "return;"]);
    assert_eq!(
        lowered.code("Hello"),
        [
            "storage_live(_1);",
            "_1 = \"hi\";",
            "storage_live(_2);",
            "_2 = &in _1;",
            "call Std.Console.WriteLine{fn Std.Console.WriteLine}(copy _2) -> bb1;",
            "storage_dead(_2);",
            "storage_dead(_1);",
            "_0 = ();",
            "return;"
        ]
    );
}

#[test]
fn calls_pass_in_arguments_as_borrows() {
    let lowered =
        lowered("Add(a: int, b: int): int => a + b;\nlet x = 1;\nlet r = Add(x, 2);\nAdd(r, r);\n");
    assert_eq!(
        lowered.code("top-level"),
        [
            "storage_live(x#0);",
            "x#0 = 1;",
            "storage_live(r#1);",
            "storage_live(_3);",
            "_3 = &in x#0;",
            "storage_live(_4);",
            "_4 = 2;",
            "storage_live(_5);",
            "_5 = &in _4;",
            "r#1 = call UsersApi.Add{fn UsersApi.Add}(copy _3, copy _5) -> bb1;",
            "storage_dead(_5);",
            "storage_dead(_4);",
            "storage_dead(_3);",
            "storage_live(_6);",
            "_6 = &in r#1;",
            "storage_live(_7);",
            "_7 = &in r#1;",
            "call UsersApi.Add{fn UsersApi.Add}(copy _6, copy _7) -> bb2;",
            "storage_dead(_7);",
            "storage_dead(_6);",
            "_0 = ();",
            "storage_dead(r#1);",
            "storage_dead(x#0);",
            "return;",
        ]
    );
}

#[test]
fn an_in_parameter_is_passed_on_as_a_borrow_of_its_value() {
    let lowered = lowered("Id(n: int): int => n;\nTwice(n: int): int => Id(n) + Id(n + 1);\n");
    assert_in_order(
        &lowered.code("Twice"),
        &[
            "_2 = &in (*n#0);",
            "_3 = call UsersApi.Id{fn UsersApi.Id}(copy _2) -> bb1;",
            "_4 = copy (*n#0) + 1;",
            "_5 = &in _4;",
            "_6 = call UsersApi.Id{fn UsersApi.Id}(copy _5) -> bb2;",
            "_0 = copy _3 + copy _6;",
            "return;",
        ],
    );
}

#[test]
fn ref_and_move_arguments_follow_their_modes() {
    let lowered = lowered(
        "Bump(ref x: int) {\n    x += 1;\n    x = x * 2;\n}\nTake(move s: string) {}\n\
         var n = 1;\nBump(ref n);\nlet s = \"a\";\nTake(s);\nTake(\"b\");\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_3 = &ref n#0;",
            "call UsersApi.Bump{fn UsersApi.Bump}(copy _3) -> bb1;",
            "call UsersApi.Take{fn UsersApi.Take}(copy s#1) -> bb2;",
            "call UsersApi.Take{fn UsersApi.Take}(\"b\") -> bb3;",
        ],
    );
    assert!(
        lowered
            .dump("Bump")
            .starts_with("fn UsersApi.Bump(x#0: ref int) -> () {\n"),
        "{}",
        lowered.dump("Bump")
    );
    assert_in_order(
        &lowered.code("Bump"),
        &["(*x#0) = copy (*x#0) + 1;", "(*x#0) = copy (*x#0) * 2;"],
    );
    assert!(
        lowered
            .dump("Take")
            .starts_with("fn UsersApi.Take(s#0: string) -> () {\n"),
        "{}",
        lowered.dump("Take")
    );
}

#[test]
fn an_argument_is_converted_to_its_parameter() {
    let lowered = lowered("Wide(v: long, move w: long) {}\nlet b: byte = 1;\nWide(b, b);\n");
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_2 = (implicit long)copy b#0;",
            "_3 = &in _2;",
            "_4 = (implicit long)copy b#0;",
            "call UsersApi.Wide{fn UsersApi.Wide}(copy _3, copy _4) -> bb1;",
        ],
    );
}

#[test]
fn an_argument_before_one_with_effects_is_copied_first() {
    let lowered = lowered(
        "Pair(a: int, move b: int) {}\nvar x = 1;\nPair(x, x++);\nPair(x, x);\nPair(1, ++x);\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_2 = copy x#0;",
            "_3 = &in _2;",
            "_4 = copy x#0;",
            "x#0 = copy x#0 + 1;",
            "call UsersApi.Pair{fn UsersApi.Pair}(copy _3, copy _4) -> bb1;",
            "_5 = &in x#0;",
            "call UsersApi.Pair{fn UsersApi.Pair}(copy _5, copy x#0) -> bb2;",
            "_6 = 1;",
            "_7 = &in _6;",
            "x#0 = copy x#0 + 1;",
            "call UsersApi.Pair{fn UsersApi.Pair}(copy _7, copy x#0) -> bb3;",
        ],
    );
}

#[test]
fn named_arguments_run_in_written_order_and_pass_in_parameter_order() {
    let lowered = lowered(
        "Pair(move a: int, move b: int) {}\nOne(): int => 1;\nTwo(): int => 2;\nPair(b: Two(), a: One());\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_1 = call UsersApi.Two{fn UsersApi.Two}() -> bb1;",
            "_2 = call UsersApi.One{fn UsersApi.One}() -> bb2;",
            "call UsersApi.Pair{fn UsersApi.Pair}(copy _2, copy _1) -> bb3;",
        ],
    );
}

#[test]
fn an_omitted_argument_takes_its_constant_default() {
    let lowered = lowered(
        "O(move a: int, move b: int = 2, move c: int = 1 + 2, move d: int = -1, move e: long = 4u, f: string = \"x\") {}\n\
         O(1);\nO(1, e: 5, b: 0);\n",
    );
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_1 = (implicit long)4;",
            "_2 = \"x\";",
            "_3 = &in _2;",
            "call UsersApi.O{fn UsersApi.O}(1, 2, 3, -1, copy _1, copy _3) -> bb1;",
            "_4 = \"x\";",
            "_5 = &in _4;",
            "call UsersApi.O{fn UsersApi.O}(1, 0, 3, -1, 5, copy _5) -> bb2;",
        ],
    );
}

#[test]
fn an_omitted_default_is_evaluated() {
    let text = "const Two: int = 2;\nO(move a: long = Two * 3) {}\n\
                struct P {\n    public X: int;\n    public M(move a: int = Two + 1) {}\n}\n\
                G(p: P) {\n    p.M();\n}\n\
                H() {\n    L(move a: int = Two * 5) {}\n    L();\n}\n\
                K(p: P) {\n    O(1);\n    p.M(a: 2);\n}\nO();\n";
    let lowered = lowered(text);
    assert_in_order(
        &lowered.code("top-level"),
        &["call UsersApi.O{fn UsersApi.O}(6) -> bb1;"],
    );
    // The value is passed as the type of the parameter.
    let args: Vec<&Operand> = lowered.mir("top-level").bodies[0]
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call { args, .. } => Some(args),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        args,
        [&Operand::Const(Const::Int(6, mora_hir::Primitive::Long))]
    );
    let g = lowered.code("G");
    assert!(g.iter().any(|line| line.contains(", 3) -> bb")), "{g:#?}");
    // A local function's default is evaluated as well.
    let h = lowered.code("H");
    assert!(h.iter().any(|line| line.contains("(10) -> bb")), "{h:#?}");
    // A call that passes every argument passes them.
    assert_in_order(
        &lowered.code("K"),
        &["call UsersApi.O{fn UsersApi.O}(1) -> bb1;"],
    );
}

#[test]
fn a_default_waiting_for_its_milestone_defers_only_callers_that_omit_it() {
    let text = "O(a: int = default) {}\nF() {\n    O();\n}\nG() {\n    O(1);\n}\n\
                H() {\n    L(a: int = default) {}\n    L();\n}\n\
                I() {\n    A(move a: int = 1) {}\n    B(move a: int = default) {}\n    B();\n}\n\
                J() {\n    A(move a: int = default) {}\n    B(move a: int = 1) {}\n    B();\n}\n";
    let what = "a call that leaves out a default that needs evaluation is not lowered until M3.12";
    for name in ["F", "H", "I"] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
    let lowered = lowered(text);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    for owner in ["UsersApi.F", "UsersApi.H", "UsersApi.I"] {
        let line = format!("// {owner}: not lowered until M3.12\n");
        assert!(dump.contains(&line), "{line}{dump}");
    }
    let g = lowered.code("G");
    assert!(
        g.iter()
            .any(|line| line.starts_with("call UsersApi.O{fn UsersApi.O}(")),
        "{g:#?}"
    );
    // A local function's own defaults decide, not those of another one:
    // `B()` in `J` takes a literal, so `J` waits only for the default of
    // `A`, a `default` written in its body, and not as a call does.
    assert_eq!(
        later_error(text, |l| l.owner("J")),
        "internal error lowering UsersApi.J: `default` is not lowered until M3.12"
    );
}

#[test]
fn a_call_of_a_unit_function_can_be_stored() {
    let lowered = lowered("Nothing() {}\nlet u = Nothing();\n");
    assert_in_order(
        &lowered.code("top-level"),
        &["u#0 = call UsersApi.Nothing{fn UsersApi.Nothing}() -> bb1;"],
    );
}

#[test]
fn an_expression_statement_evaluates_its_value() {
    let lowered = lowered("One(): int => 1;\nlet x = 1;\nOne() + x;\n");
    assert_in_order(
        &lowered.code("top-level"),
        &[
            "_2 = call UsersApi.One{fn UsersApi.One}() -> bb1;",
            "_3 = copy _2 + copy x#0;",
        ],
    );
}

#[test]
fn mir_dump_prints_every_body_in_order() {
    let lowered = lowered("struct P {\n    public X: int;\n}\nOne(): int => 1;\nlet x = One();\n");
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    let top = lowered.dump("top-level");
    let one = lowered.dump("One");
    assert_eq!(dump, format!("{top}\n{one}"));
}

#[test]
fn mir_dump_of_a_file_without_code_is_empty() {
    let lowered = lowered("struct P {\n    public X: int;\n}\n");
    assert_eq!(mir_dump(&lowered.db, lowered.project, lowered.file), "");
}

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
fn struct_creation_is_an_aggregate_in_field_order() {
    let lowered = lowered(
        "struct P {\n    X: int;\n    Y: int;\n}\nG(): int => 1;\nH(): int => 2;\n\
         F(): P => new P { Y = 1, X = 2 };\nK(): P => new P { Y = G(), X = H() };\n",
    );
    assert_eq!(
        lowered.code("F"),
        ["_0 = UsersApi.P{struct UsersApi.P}(2, 1);", "return;"]
    );
    // The written values are evaluated in the order of the text, then
    // passed in the order of the fields.
    assert_eq!(
        lowered.code("K"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "storage_live(_2);",
            "_2 = call UsersApi.H{fn UsersApi.H}() -> bb2;",
            "_0 = UsersApi.P{struct UsersApi.P}(copy _2, copy _1);",
            "storage_dead(_2);",
            "storage_dead(_1);",
            "return;",
        ]
    );
}

#[test]
fn omitted_field_calls_its_initializer() {
    let lowered = lowered(
        "struct P {\n    X: int;\n    Y: long = 7;\n    Z: int = 8;\n}\n\
         F(): P => new P { X = 1 };\nG(): P => new P { Z = 3, X = 1 };\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "storage_live(_2);",
            "_2 = call UsersApi.P{struct UsersApi.P}.Z{init}() -> bb2;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1, copy _2);",
            "storage_dead(_2);",
            "storage_dead(_1);",
            "return;",
        ]
    );
    assert_in_order(
        &lowered.code("G"),
        &[
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1, 3);",
        ],
    );
    // The initializer is a body of its own, of the field's type, which
    // converts its value as inference records.
    let mut out = String::new();
    let init = lowered.mir_of(lowered.initializer("P", "Y"));
    write_mir(&mut out, &lowered.db, Some(lowered.file), init);
    assert_eq!(
        out,
        "\
fn UsersApi.P.Y() -> long {
    let _0: long;

    bb0: {
        _0 = 7; // 3:15
        return; // 3:15
    }
}
"
    );
}

#[test]
fn method_reads_fields_through_deref() {
    let lowered = lowered(
        "struct P {\n    X: int;\n    Y: int;\n    Sum(): int => X + Y;\n    \
         Both(): int => Sum() + this.X;\n}\nF(p: P): int => p.Sum();\n",
    );
    let dump = lowered.dump("Sum");
    assert!(
        dump.starts_with(
            "fn UsersApi.P.Sum(this: in P) -> int {\n    let _0: int;\n    let this: in P;\n"
        ),
        "{dump}"
    );
    assert_eq!(
        lowered.code("Sum"),
        ["_0 = copy (*this).X + copy (*this).Y;", "return;"]
    );
    // A method called inside another takes `this` on.
    assert_in_order(
        &lowered.code("Both"),
        &[
            "_2 = &in (*this);",
            "_3 = call UsersApi.P.Sum{fn UsersApi.P.Sum}(copy _2) -> bb1;",
            "_0 = copy _3 + copy (*this).X;",
        ],
    );
    // A call through a value borrows the receiver, its first argument.
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_2);",
            "_2 = &in (*p#0);",
            "_0 = call UsersApi.P.Sum{fn UsersApi.P.Sum}(copy _2) -> bb1;",
            "storage_dead(_2);",
            "return;",
        ]
    );
}

#[test]
fn mut_method_writes_through_ref() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    public mut Scale(k: int) { X *= k; }\n    \
         public move Take(): int => X;\n}\nF() {\n    var p = new P { X = 1 };\n    \
         p.Scale(2);\n    let n = p.Take();\n}\n",
    );
    let dump = lowered.dump("Scale");
    assert!(
        dump.starts_with("fn UsersApi.P.Scale(this: ref P, k#0: in int) -> () {"),
        "{dump}"
    );
    assert_eq!(
        lowered.code("Scale"),
        [
            "(*this).X = copy (*this).X * copy (*k#0);",
            "_0 = ();",
            "return;",
        ]
    );
    // A `move` method takes `this` by value.
    assert!(
        lowered
            .dump("Take")
            .starts_with("fn UsersApi.P.Take(this: P) -> int {"),
        "{}",
        lowered.dump("Take")
    );
    assert_eq!(lowered.code("Take"), ["_0 = copy this.X;", "return;"]);
    assert_in_order(
        &lowered.code("F"),
        &[
            "_5 = &ref p#0;",
            "call UsersApi.P.Scale{fn UsersApi.P.Scale}(copy _5, copy _4) -> bb1;",
            "n#1 = call UsersApi.P.Take{fn UsersApi.P.Take}(copy p#0) -> bb2;",
        ],
    );
}

#[test]
fn ref_argument_is_borrowed_ref() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n}\nBump(ref n: int) { n += 1; }\nF() {\n    \
         var x = 1;\n    Bump(ref x);\n    var p = new P { X = 1 };\n    Bump(ref p.X);\n}\n",
    );
    assert!(
        lowered
            .dump("Bump")
            .starts_with("fn UsersApi.Bump(n#0: ref int) -> () {"),
        "{}",
        lowered.dump("Bump")
    );
    assert_in_order(&lowered.code("Bump"), &["(*n#0) = copy (*n#0) + 1;"]);
    assert_in_order(
        &lowered.code("F"),
        &[
            "_3 = &ref x#0;",
            "call UsersApi.Bump{fn UsersApi.Bump}(copy _3) -> bb1;",
            "_4 = &ref p#1.X;",
            "call UsersApi.Bump{fn UsersApi.Bump}(copy _4) -> bb2;",
        ],
    );
}

#[test]
fn in_argument_is_borrowed_in() {
    let lowered = lowered(
        "Twice(x: int): int => x * 2;\nTake(move x: int): int => x;\nF(): int {\n    \
         let a = 3;\n    return Twice(a) + Take(a);\n}\n",
    );
    assert!(
        lowered
            .dump("Twice")
            .starts_with("fn UsersApi.Twice(x#0: in int) -> int {"),
        "{}",
        lowered.dump("Twice")
    );
    assert!(
        lowered
            .dump("Take")
            .starts_with("fn UsersApi.Take(x#0: int) -> int {"),
        "{}",
        lowered.dump("Take")
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_2 = &in a#0;",
            "_3 = call UsersApi.Twice{fn UsersApi.Twice}(copy _2) -> bb1;",
            "_4 = call UsersApi.Take{fn UsersApi.Take}(copy a#0) -> bb2;",
        ],
    );
}

#[test]
fn compound_assignment_on_field_evaluates_place_once() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n}\nG(): int => 1;\nF() {\n    \
         var p = new P { X = 1 };\n    p.X += G();\n    p.X++;\n}\n",
    );
    let code = lowered.code("F");
    assert_in_order(
        &code,
        &[
            "storage_live(_2);",
            "_2 = copy p#0.X;",
            "storage_live(_3);",
            "_3 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "p#0.X = copy _2 + copy _3;",
            "storage_dead(_3);",
            "storage_dead(_2);",
            "p#0.X = copy p#0.X + 1;",
        ],
    );
    let calls = code.iter().filter(|line| line.contains("call ")).count();
    assert_eq!(calls, 1, "{code:?}");
}

#[test]
fn local_function_capture_is_lifted() {
    let lowered = lowered(
        "F(n: int): int {\n    var total = 0;\n    Add(k: int) { total += k * n; }\n    \
         Add(1);\n    Add(2);\n    return total;\n}\n",
    );
    assert_eq!(lowered.bodies("F"), ["UsersApi.F", "UsersApi.F.Add"]);
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    let add = out
        .split("\n\n")
        .filter(|part| part.starts_with("fn UsersApi.F.Add"))
        .count();
    assert_eq!(add, 1, "{out}");
    assert!(
        out.contains("fn UsersApi.F.Add(k#3: in int, n#0: in int, total#1: ref int) -> () {"),
        "{out}"
    );
    let mir = lowered.mir("F");
    assert_in_order(
        &body_code(&lowered, "F", 0),
        &[
            "_3 = 1;",
            "_4 = &in _3;",
            "_5 = &in (*n#0);",
            "_6 = &ref total#1;",
            "call UsersApi.F.Add(copy _4, copy _5, copy _6) -> bb1;",
            "call UsersApi.F.Add(copy _8, copy _9, copy _10) -> bb2;",
        ],
    );
    let TerminatorKind::Call { callee, .. } = &mir.bodies[0].blocks[0].terminator.kind else {
        panic!("a call ends bb0");
    };
    assert_eq!(*callee, Callee::Local(1));
    assert_in_order(
        &body_code(&lowered, "F", 1),
        &[
            "_4 = copy (*k#3) * copy (*n#0);",
            "(*total#1) = copy (*total#1) + copy _4;",
            "_0 = ();",
            "return;",
        ],
    );
}

#[test]
fn local_function_bodies_follow_owner_in_text_order() {
    let lowered = lowered(
        "F(): int {\n    A(): int => 1;\n    B(): int {\n        C(): int => 2;\n        \
         return C() + A();\n    }\n    D(): int => 3;\n    return B() + D();\n}\n",
    );
    assert_eq!(
        lowered.bodies("F"),
        [
            "UsersApi.F",
            "UsersApi.F.A",
            "UsersApi.F.B",
            "UsersApi.F.B.C",
            "UsersApi.F.D"
        ]
    );
    let mir = lowered.mir("F");
    let callees = |body: usize| -> Vec<Callee> {
        mir.bodies[body]
            .blocks
            .iter()
            .filter_map(|block| match &block.terminator.kind {
                TerminatorKind::Call { callee, .. } => Some(callee.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(callees(0), [Callee::Local(2), Callee::Local(4)]);
    assert_eq!(callees(2), [Callee::Local(3), Callee::Local(1)]);
}

#[test]
fn a_member_index_or_method_of_a_diverging_value_diverges() {
    let lowered = lowered(
        "A(): int => Todo().Length;\nB(): int => Todo()[0];\nC() {\n    Todo().Foo();\n}\n\
         D() {\n    let x: int = Todo().X.Y;\n}\n",
    );
    for name in ["A", "B", "C"] {
        assert_eq!(
            lowered.code(name),
            ["call Std.Todo{fn Std.Todo}() -> !;"],
            "{name}"
        );
    }
    assert_eq!(
        lowered.code("D"),
        ["storage_live(x#0);", "call Std.Todo{fn Std.Todo}() -> !;"]
    );
}

#[test]
fn every_owner_of_the_run_tests_lowers_and_validates() {
    let files = [
        include_str!("../../../../tests/run/arithmetic.mr"),
        include_str!("../../../../tests/run/booleans.mr"),
        include_str!("../../../../tests/run/control_flow.mr"),
        include_str!("../../../../tests/run/float_target.mr"),
        include_str!("../../../../tests/run/functions.mr"),
        include_str!("../../../../tests/run/hello.mr"),
        include_str!("../../../../tests/run/literal_values.mr"),
        include_str!("../../../../tests/run/locals.mr"),
        include_str!("../../../../tests/run/promotion.mr"),
        include_str!("../../../../tests/run/structs.mr"),
    ];
    for text in files {
        let lowered = lowered(text);
        let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
        assert!(!dump.is_empty());
        for owner in body_owners(&lowered.db, lowered.file) {
            if body(&lowered.db, lowered.file, owner).root.is_some() {
                lowered.mir_of(owner);
            }
        }
    }
    let functions = lowered(include_str!("../../../../tests/run/functions.mr"));
    assert_eq!(
        functions.bodies("Factorial"),
        ["UsersApi.Factorial", "UsersApi.Factorial.Step"]
    );
    // `strings.mr` holds `name.Length` and a `foreach` over an array, which
    // are not part of the language lowered here; its other owners are.
    let strings = lowered(include_str!("../../../../tests/run/strings.mr"));
    for owner in body_owners(&strings.db, strings.file) {
        if owner != BodyOwner::TopLevel && body(&strings.db, strings.file, owner).root.is_some() {
            strings.mir_of(owner);
        }
    }
}

/// The code of the body at `index` in the MIR of `name`, as
/// [`Lowered::code`] gives it, with calls of local functions by name.
fn body_code(lowered: &Lowered, name: &str, index: usize) -> Vec<String> {
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir(name));
    let mut bodies: Vec<String> = Vec::new();
    for line in out.lines() {
        if line.starts_with("fn ") {
            bodies.push(String::new());
        }
        if let Some(body) = bodies.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    code(&bodies[index])
}

#[test]
fn a_capture_takes_the_borrow_its_uses_need() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    public mut Scale(k: int) { X *= k; }\n    \
         public Get(): int => X;\n}\nBump(ref n: int) { n += 1; }\nF(): int {\n    \
         var a = 0;\n    var b = 0;\n    var c = 0;\n    var d = 0;\n    \
         var p = new P { X = 1 };\n    var q = new P { X = 1 };\n    var r = new P { X = 1 };\n    \
         G() {\n        a++;\n        ++b;\n        Bump(ref c);\n        p.Scale(2);\n        \
         q.X = 3;\n        let n = r.Get() + d;\n    }\n    \
         G();\n    return a;\n}\n",
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    assert!(
        out.contains(
            "fn UsersApi.F.G(a#0: ref int, b#1: ref int, c#2: ref int, d#3: in int, \
             p#4: ref P, q#5: ref P, r#6: in P) -> () {"
        ),
        "{out}"
    );
}

#[test]
fn a_local_function_takes_what_the_ones_it_calls_take() {
    // `A` calls `B`, which calls `C`: what `C` assigns reaches `A` too.
    // `A` reads `total` itself and still takes it by `ref`. `E` declares
    // the `count` that `D` uses, so it takes nothing.
    let lowered = lowered(
        "F(): int {\n    var total = 0;\n    var other = 0;\n    \
         C() {\n        total += 1;\n        other += 0;\n    }\n    \
         B() {\n        C();\n        let o = other;\n    }\n    \
         A() {\n        let t = total;\n        B();\n    }\n    \
         E() {\n        var count = 1;\n        D() { count += 1; }\n        D();\n    }\n    \
         A();\n    E();\n    return total;\n}\n",
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    let headers: Vec<&str> = out.lines().filter(|line| line.starts_with("fn ")).collect();
    assert_eq!(
        headers,
        [
            "fn UsersApi.F() -> int {",
            "fn UsersApi.F.C(total#0: ref int, other#1: ref int) -> () {",
            "fn UsersApi.F.B(total#0: ref int, other#1: ref int) -> () {",
            "fn UsersApi.F.A(total#0: ref int, other#1: ref int) -> () {",
            "fn UsersApi.F.E() -> () {",
            "fn UsersApi.F.E.D(count#8: ref int) -> () {",
        ]
    );
}

#[test]
fn a_local_function_inside_a_local_function_takes_its_parameters() {
    let lowered = lowered(
        "F(n: int): int {\n    G(k: int): int {\n        H(): int => k + n;\n        \
         return H();\n    }\n    return G(1);\n}\n",
    );
    assert_eq!(
        lowered.bodies("F"),
        ["UsersApi.F", "UsersApi.F.G", "UsersApi.F.G.H"]
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    assert!(
        out.contains("fn UsersApi.F.G(k#2: in int, n#0: in int) -> int {"),
        "{out}"
    );
    assert!(
        out.contains("fn UsersApi.F.G.H(n#0: in int, k#2: in int) -> int {"),
        "{out}"
    );
    assert_in_order(
        &body_code(&lowered, "F", 1),
        &[
            "_3 = &in (*n#0);",
            "_4 = &in (*k#2);",
            "_0 = call UsersApi.F.G.H(copy _3, copy _4) -> bb1;",
        ],
    );
}

#[test]
fn a_local_function_takes_its_default_arguments() {
    let lowered = lowered("F(): int {\n    G(k: int = 5): int => k;\n    return G();\n}\n");
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = 5;",
            "_2 = &in _1;",
            "_0 = call UsersApi.F.G(copy _2) -> bb1;",
        ],
    );
}

/// A local function with no parameters and no captures has only its
/// return slot, and its callers still validate.
#[test]
fn a_call_of_a_local_function_without_parameters_validates() {
    let lowered =
        lowered("F(): int {\n    G(): int => 1;\n    H() {}\n    H();\n    return G();\n}\n");
    assert_in_order(
        &lowered.code("F"),
        &[
            "call UsersApi.F.H() -> bb1;",
            "_0 = call UsersApi.F.G() -> bb2;",
        ],
    );
}

#[test]
fn a_method_named_alone_takes_this() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    Plus(k: int): int => X + k;\n    \
         mut Add(k: int) { X += k; }\n    A(): int => Plus(G());\n    \
         mut B() { Add(G()); }\n}\nG(): int => 1;\n",
    );
    // An `in` receiver is borrowed after the arguments, which may change it.
    assert_in_order(
        &lowered.code("A"),
        &[
            "_2 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "_3 = &in _2;",
            "_4 = &in (*this);",
            "_0 = call UsersApi.P.Plus{fn UsersApi.P.Plus}(copy _4, copy _3) -> bb2;",
        ],
    );
    // A `ref` receiver is the place itself, borrowed after the arguments too.
    assert_in_order(
        &lowered.code("B"),
        &[
            "_2 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "_3 = &in _2;",
            "_4 = &ref (*this);",
            "call UsersApi.P.Add{fn UsersApi.P.Add}(copy _4, copy _3) -> bb2;",
        ],
    );
}

#[test]
fn a_method_call_evaluates_its_receiver_first_and_borrows_it_last() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    Show(k: int): int => X + k;\n    \
         mut Bump(): int { X += 1; return X; }\n    mut Run(): int => this.Show(Bump());\n}\n\
         Mk(): P => new P { X = 1 };\nG(): int => 2;\nF(): int => Mk().Show(G());\n",
    );
    // `Mk()` runs before `G()`, and its value is borrowed after it.
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = call UsersApi.Mk{fn UsersApi.Mk}() -> bb1;",
            "_2 = call UsersApi.G{fn UsersApi.G}() -> bb2;",
            "_3 = &in _2;",
            "_4 = &in _1;",
            "_0 = call UsersApi.P.Show{fn UsersApi.P.Show}(copy _4, copy _3) -> bb3;",
        ],
    );
    // `this` is borrowed after `Bump()` changes it, so `Show` sees the change.
    assert_in_order(
        &lowered.code("Run"),
        &[
            "_3 = call UsersApi.P.Bump{fn UsersApi.P.Bump}(copy _2) -> bb1;",
            "_4 = &in _3;",
            "_5 = &in (*this);",
            "_0 = call UsersApi.P.Show{fn UsersApi.P.Show}(copy _5, copy _4) -> bb2;",
        ],
    );
}

#[test]
fn a_move_receiver_is_a_value_taken_before_the_arguments() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    move Take(k: int): int => X + k;\n    \
         mut Bump(): int { X += 1; return X; }\n    mut Run(): int => Take(Bump());\n}\n\
         F(): int {\n    var p = new P { X = 1 };\n    return p.Take(p.Bump());\n}\n",
    );
    // `p` is copied before `Bump` changes it, so `Take` sees `X = 1`.
    assert_in_order(
        &lowered.code("F"),
        &[
            "_2 = copy p#0;",
            "_3 = &ref p#0;",
            "_4 = call UsersApi.P.Bump{fn UsersApi.P.Bump}(copy _3) -> bb1;",
            "_5 = &in _4;",
            "_0 = call UsersApi.P.Take{fn UsersApi.P.Take}(copy _2, copy _5) -> bb2;",
        ],
    );
    // `this` is copied before `Bump` too.
    assert_in_order(
        &lowered.code("Run"),
        &[
            "_2 = copy (*this);",
            "_3 = &ref (*this);",
            "_4 = call UsersApi.P.Bump{fn UsersApi.P.Bump}(copy _3) -> bb1;",
            "_5 = &in _4;",
            "_0 = call UsersApi.P.Take{fn UsersApi.P.Take}(copy _2, copy _5) -> bb2;",
        ],
    );
}

#[test]
fn a_field_of_a_field_and_of_a_value_are_places() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nstruct Q {\n    public Inner: P;\n    \
         Get(): int => Inner.X;\n}\nMake(): P => new P { X = 1 };\nF(): int => Make().X;\n\
         H(q: Q): int => q.Inner.X;\n",
    );
    assert_eq!(
        lowered.code("Get"),
        ["_0 = copy (*this).Inner.X;", "return;"]
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.Make{fn UsersApi.Make}() -> bb1;",
            "_0 = copy _1.X;",
            "storage_dead(_1);",
            "return;",
        ]
    );
    assert_eq!(lowered.code("H"), ["_0 = copy (*q#0).Inner.X;", "return;"]);
}

#[test]
fn fields_and_structs_without_effects_keep_earlier_places() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n    Two(a: int, b: int): int => a;\n    \
         M(k: int): int => Two(k, X);\n    N(k: int): int => Two(k, this.X);\n}\n\
         G(): int => 1;\nT(a: int, b: int): int => a;\nH(a: int, b: P): int => a;\n\
         K(x: int, p: P): int => T(x, p.X);\nL(x: int): int => H(x, new P { X = 1 });\n\
         W(x: int): int => H(x, new P { X = G() });\n",
    );
    for (name, borrowed) in [("K", "_3 = &in (*x#0);"), ("L", "_2 = &in (*x#0);")] {
        assert_in_order(&lowered.code(name), &[borrowed]);
    }
    for name in ["M", "N"] {
        let code = lowered.code(name);
        assert!(
            code.iter().any(|line| line == "_3 = &in (*k#0);"),
            "{name}: {code:?}"
        );
    }
    // A struct with a value that calls is evaluated after a copy of `x`.
    assert_in_order(&lowered.code("W"), &["_2 = copy (*x#0);", "_3 = &in _2;"]);
}

#[test]
fn a_getter_read_after_a_place_is_a_call_that_copies_it_first() {
    // The receiver `y` has no effects, but reading the getter calls it.
    let lowered = lowered(
        "extension (v: int) {\n    public Doubled: int => v * 2;\n}\n\
         F(x: int, y: int): int => x + y.Doubled;\n",
    );
    let code = lowered.code("F");
    let copied = code
        .iter()
        .position(|line| line.ends_with("= copy (*x#0);"))
        .unwrap_or_else(|| panic!("`x` is not copied first in {code:#?}"));
    let called = code
        .iter()
        .position(|line| line.contains("Doubled"))
        .unwrap_or_else(|| panic!("no getter call in {code:#?}"));
    assert!(copied < called, "{code:#?}");
}

#[test]
fn a_step_of_a_field_whose_value_is_used_keeps_the_old_value() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n}\nF(): int {\n    var p = new P { X = 1 };\n    \
         let old = p.X++;\n    return old;\n}\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_3 = copy p#0.X;",
            "p#0.X = copy p#0.X + 1;",
            "old#1 = copy _3;",
        ],
    );
}

#[test]
fn fields_are_numbered_among_the_instance_fields() {
    // A constant and a static field belong to the type: a value holds `X`
    // and `Y` only, as fields 0 and 1.
    let lowered = lowered(
        "struct P {\n    public const K: int = 1;\n    public X: int;\n    \
         public static S: int = 2;\n    public Y: int = 3;\n}\n\
         F(): P => new P { X = 1 };\nG(p: P): int => p.Y;\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1);",
            "storage_dead(_1);",
            "return;",
        ]
    );
    let TerminatorKind::Call { callee, .. } = &lowered.mir("F").bodies[0].blocks[0].terminator.kind
    else {
        panic!("a call");
    };
    assert_eq!(*callee, Callee::Initializer(lowered.item("P"), 1));
    let g = &lowered.mir("G").bodies[0];
    let projections: Vec<&[Projection]> = g
        .blocks
        .iter()
        .flat_map(|block| &block.statements)
        .filter_map(|statement| match &statement.kind {
            StatementKind::Assign(_, Rvalue::Use(Operand::Copy(place))) => {
                Some(place.projections.as_slice())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        projections,
        [&[Projection::Deref, Projection::Field(1)][..]]
    );
}

#[test]
fn an_initializer_that_uses_an_instance_member_stops_in_the_front_end() {
    let db = TestDb::new();
    let project = app(
        &db,
        &[(
            "src/Program.mr",
            "struct P {\n    public X: int = 1;\n    public Y: int = X;\n}\n\
             F(): P => new P();\n",
        )],
    );
    assert_eq!(codes(diagnostics(&db, project)), ["MR0152"]);
}

#[test]
fn a_nested_type_that_uses_the_type_around_it_stops_in_the_front_end() {
    let db = TestDb::new();
    let project = app(
        &db,
        &[(
            "src/Program.mr",
            "struct P {\n    public X: int;\n    struct In {\n        R(): int => X;\n    }\n}\n",
        )],
    );
    assert_eq!(codes(diagnostics(&db, project)), ["MR0149"]);
}

#[test]
fn new_with_empty_parentheses_on_a_struct_without_a_constructor_is_memberwise() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n    public Y: int = 2;\n}\n\
         F(): P => new P() { X = 1 };\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1);",
        ],
    );
}

#[test]
fn new_with_empty_parentheses_calls_a_declared_constructor() {
    let text = "struct P {\n    public mut X: int;\n    public P() { X = 1; }\n}\n\
                F(): P => new P();\nG(): P => new P() { X = 3 };\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: a constructor call is not lowered until M2.1"
    );
    let lowered = lowered(text);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    assert!(
        dump.contains(
            "// UsersApi.F: not lowered until M2.1\n\n// UsersApi.G: not lowered until M2.1\n"
        ),
        "{dump}"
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
fn target_typed_new_of_a_struct_lowers_like_new_with_the_type() {
    // Memberwise creation lowers, and a constructor call comes later.
    let lowered = lowered(
        "struct P {\n    public X: int;\n    public Y: int = 2;\n}\n\
         F(): P => new { X = 1 };\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1);",
        ],
    );
    let text = "struct P {\n    public mut X: int;\n    public P() { X = 1; }\n}\n\
                F(): P => new() { X = 3 };\nG(): P {\n    let p: P = new();\n    return p;\n}\n";
    for name in ["F", "G"] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!(
                "internal error lowering UsersApi.{name}: a constructor call is not lowered until M2.1"
            )
        );
    }
}

#[test]
fn target_typed_new_as_an_argument_takes_the_parameter_type() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nTake(p: P): int => p.X;\n\
         F(): int => Take(new { X = 2 });\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = UsersApi.P{struct UsersApi.P}(2);",
            "_2 = &in _1;",
            "_0 = call UsersApi.Take{fn UsersApi.Take}(copy _2) -> bb1;",
        ],
    );
}

#[test]
fn target_typed_new_takes_the_parameter_type_that_the_overloads_share() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nTake(p: P, n: int): int => p.X + n;\n\
         Take(p: P, s: string): int => p.X;\nF(): int => Take(new { X = 2 }, 1);\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = UsersApi.P{struct UsersApi.P}(2);",
            "_2 = &in _1;",
            "_0 = call UsersApi.Take{fn UsersApi.Take}(copy _2, copy _4) -> bb1;",
        ],
    );
}

#[test]
fn target_typed_new_takes_the_type_of_the_overload_the_other_arguments_allow() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nstruct Q {\n    public Y: int;\n}\n\
         Take(p: P, n: int): int => p.X + n;\nTake(q: Q, s: string): int => q.Y;\n\
         F(): int => Take(new { X = 2 }, 1);\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = UsersApi.P{struct UsersApi.P}(2);",
            "_0 = call UsersApi.Take{fn UsersApi.Take}(copy _2, copy _4) -> bb1;",
        ],
    );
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
fn an_initializer_of_plain_values_lowers() {
    let lowered = lowered(
        "struct P {\n    Z: int;\n    public Y: int = 2 + 3;\n}\n\
         F(): P => new P { Z = 1 };\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &["_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;"],
    );
    let init = lowered.mir_of(lowered.initializer("P", "Y"));
    assert_eq!(init.bodies.len(), 1);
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
fn local_function_parameters_take_their_modes() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n}\nF(): int {\n    var x = 1;\n    \
         G(ref k: int) { k += 1; }\n    G(ref x);\n    let p = new P { X = 1 };\n    \
         H(move q: P): int => q.X;\n    let a = H(p);\n    M(move q: int): int => q;\n    \
         return a + M(move x);\n}\n",
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    let headers: Vec<&str> = out.lines().filter(|line| line.starts_with("fn ")).collect();
    assert_eq!(
        headers,
        [
            "fn UsersApi.F() -> int {",
            "fn UsersApi.F.G(k#2: ref int) -> () {",
            "fn UsersApi.F.H(q#5: P) -> int {",
            "fn UsersApi.F.M(q#8: int) -> int {",
        ]
    );
    assert_in_order(&body_code(&lowered, "F", 1), &["(*k#2) = copy (*k#2) + 1;"]);
    assert_eq!(body_code(&lowered, "F", 2), ["_0 = copy q#5.X;", "return;"]);
    assert_in_order(
        &body_code(&lowered, "F", 0),
        &[
            "_4 = &ref x#0;",
            "call UsersApi.F.G(copy _4) -> bb1;",
            "a#6 = call UsersApi.F.H(copy p#3) -> bb2;",
            "_6 = call UsersApi.F.M(copy x#0) -> bb3;",
        ],
    );
}

#[test]
fn this_in_a_local_function_is_lifted() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    \
         Get(): int {\n        G(): int => X;\n        return G();\n    }\n    \
         mut Set() {\n        H() { X = 2; }\n        H();\n    }\n    \
         mut Look(): int {\n        K(): int => X;\n        return K();\n    }\n}\n",
    );
    assert_eq!(
        lowered.bodies("Get"),
        ["UsersApi.P.Get", "UsersApi.P.Get.G"]
    );
    // A `mut` method's local function that only reads takes `this` as `in`.
    let mut out = String::new();
    write_mir(
        &mut out,
        &lowered.db,
        Some(lowered.file),
        lowered.mir("Look"),
    );
    assert!(
        out.contains("fn UsersApi.P.Look.K(this: in P) -> int {"),
        "{out}"
    );
    assert_in_order(&body_code(&lowered, "Look", 0), &["_2 = &in (*this);"]);
    let mut out = String::new();
    write_mir(
        &mut out,
        &lowered.db,
        Some(lowered.file),
        lowered.mir("Get"),
    );
    assert!(
        out.contains("fn UsersApi.P.Get.G(this: in P) -> int {"),
        "{out}"
    );
    assert_eq!(
        body_code(&lowered, "Get", 1),
        ["_0 = copy (*this).X;", "return;"]
    );
    assert_in_order(
        &body_code(&lowered, "Get", 0),
        &[
            "_2 = &in (*this);",
            "_0 = call UsersApi.P.Get.G(copy _2) -> bb1;",
        ],
    );
    let mut out = String::new();
    write_mir(
        &mut out,
        &lowered.db,
        Some(lowered.file),
        lowered.mir("Set"),
    );
    assert!(
        out.contains("fn UsersApi.P.Set.H(this: ref P) -> () {"),
        "{out}"
    );
    assert_in_order(&body_code(&lowered, "Set", 1), &["(*this).X = 2;"]);
    assert_in_order(
        &body_code(&lowered, "Set", 0),
        &[
            "_2 = &ref (*this);",
            "call UsersApi.P.Set.H(copy _2) -> bb1;",
        ],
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
fn local_functions_of_one_name_get_their_own_names() {
    let lowered = lowered(
        "F(a: bool): int {\n    if (a) {\n        G(): int => 1;\n        return G();\n    } else {\n        \
         G(): int => 2;\n        return G();\n    }\n}\n",
    );
    assert_eq!(
        lowered.bodies("F"),
        ["UsersApi.F", "UsersApi.F.G", "UsersApi.F.G#2"]
    );
    assert_in_order(
        &body_code(&lowered, "F", 0),
        &[
            "_0 = call UsersApi.F.G() -> bb3;",
            "_0 = call UsersApi.F.G#2() -> bb4;",
        ],
    );
}

#[test]
#[should_panic(expected = "UsersApi.F: the generic local function `Id` is not lowered until M3.9")]
fn a_call_of_a_generic_local_function_is_not_lowered() {
    let lowered = lowered("F(): int {\n    Id<T>(move x: T): T => x;\n    return Id(1);\n}\n");
    lowered.mir("F");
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

    use super::super::number_densely;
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
fn a_call_reads_the_body_of_its_callee_only_for_a_default() {
    use salsa::Setter;

    let mut db = TestDb::isolated();
    let callee = |n: u32| format!("G(x: int, y: int = 2): int => x + {n};\n");
    let project = app(
        &db,
        &[
            (
                "src/Program.mr",
                "F(): int => G(1, 2);\nH(): int => G(1);\n",
            ),
            ("src/Other.mr", &callee(1)),
        ],
    );
    let (f, h, file) = {
        let lowered = in_project(db.clone(), project);
        (lowered.owner("F"), lowered.owner("H"), lowered.file)
    };
    let other = file_named(&db, project, "src/Other.mr");
    mir(&db, project, file, f);
    mir(&db, project, file, h);
    db.take_executed();
    other.set_text(&mut db).to(callee(12345));
    mir(&db, project, file, f);
    mir(&db, project, file, h);
    let lowered: Vec<String> = db
        .take_executed()
        .into_iter()
        .filter(|key| key.starts_with("mir("))
        .collect();
    // An edit inside `G` lowers again only the caller that reads its
    // default value.
    assert_eq!(lowered.len(), 1, "{lowered:?}");
}

#[test]
fn the_dump_docs_show_a_real_body() {
    let lowered = lowered(
        "Clamp(n: int): int {\n    var acc = n;\n    if (acc < 0) {\n        acc = 0;\n    }\n    \
         return acc;\n}\n",
    );
    let docs: String = include_str!("../dump.rs")
        .lines()
        .map_while(|line| line.strip_prefix("//!"))
        .map(|line| format!("{}\n", line.strip_prefix(' ').unwrap_or(line)))
        .collect();
    let example = docs
        .split_once("```text\n")
        .and_then(|(_, rest)| rest.split_once("```"))
        .map(|(example, _)| example)
        .expect("the example of the module docs");
    assert_eq!(example, lowered.dump("Clamp"));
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
fn a_constant_declared_in_a_namespace_is_its_value() {
    let lowered = lowered("public const C1: int = 1;\nA(): int => C1;\n");
    assert_eq!(lowered.code("A"), ["_0 = 1;", "return;"]);
}

#[test]
fn a_read_of_a_struct_constant_is_an_aggregate() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n    public Y: int;\n}\n\
         const O: P = new P { X = 1, Y = 2 };\nF(): int => O.Y;\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = UsersApi.P{struct UsersApi.P}(1, 2);",
            "_0 = copy _1.Y;",
        ],
    );
}

#[test]
fn a_read_of_a_nested_aggregate_builds_the_inner_one_first() {
    let lowered = lowered(
        "struct P {\n    public X: int;\n    public T: (int, string);\n}\n\
         const O: P = new P { X = 1, T = (2, \"a\") };\nF(): P => O;\n",
    );
    assert_in_order(
        &lowered.code("F"),
        &[
            "_1 = (2, \"a\");",
            "_2 = UsersApi.P{struct UsersApi.P}(1, copy _1);",
            "_0 = copy _2;",
        ],
    );
}

#[test]
fn a_read_of_a_constant_without_a_value_is_an_internal_error() {
    // Evaluation reports the overflow, and the build stops before
    // lowering a body that reads `B`.
    let lowered = lowered("const A: int = 2_000_000_000;\nconst B: int = A * 2;\nF(): int => B;\n");
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: a read of a constant without a value: `B` at 3:13"
    );
}

#[test]
fn a_body_reading_a_constant_that_reads_itself_waits_with_it() {
    let text = "const A: int = match (true) { _ => A };\nF(): int => A;\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: a constant is not lowered until M3.3"
    );
    let lowered = lowered(text);
    assert_eq!(
        mir_dump(&lowered.db, lowered.project, lowered.file),
        "// UsersApi.A: not lowered until M3.3\n\n// UsersApi.F: not lowered until M3.3\n"
    );
}

#[test]
fn a_body_waits_for_the_latest_milestone_of_a_constant_it_reads() {
    let text = "struct P {\n    public static S: int = 1;\n}\nconst K: int = P.S;\n\
                const A: int = K + sizeof(int);\nF(): int => A;\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: a constant is not lowered until M3.13"
    );
}

#[test]
fn nameof_never_waits_for_the_value_of_a_constant() {
    // `K` waits for statics, later than `nameof`, which does not read it.
    let text = "struct P {\n    public static S: int = 1;\n}\nconst K: int = P.S;\n\
                F(): string => nameof(K);\n";
    assert_eq!(
        later_error(text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: `nameof` is not lowered until M3.12"
    );
}

#[test]
fn a_constant_is_not_a_place_to_borrow_by_ref() {
    let text = "struct P {\n    public X: int;\n    mut Bump() { X = X + 1; }\n}\n\
                const K: int = 1;\nconst O: P = new P { X = 1 };\nG(ref x: int) {}\n\
                A() {\n    G(ref K);\n}\nB() {\n    G(ref O.X);\n}\nC() {\n    O.Bump();\n}\n";
    for (name, what) in [
        ("A", "a `ref` argument that is not a place"),
        ("B", "a `ref` argument that is not a place"),
        ("C", "a `mut` method called on a value that is not a place"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what} is not lowered until M2.4")
        );
    }
}

#[test]
fn member_constants_are_read_by_name_and_through_their_type() {
    let lowered = lowered(
        "struct P {\n    public const K: int = 4;\n    public X: int;\n    \
         Get(): int => K;\n}\nF(): int => P.K;\n",
    );
    assert_eq!(lowered.code("F"), ["_0 = 4;", "return;"]);
    let get = lowered.mir_of(BodyOwner::Item(lowered.item("Get").item));
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), get);
    assert_in_order(&code(&out), &["_0 = 4;"]);
}

#[test]
fn a_read_of_a_constant_is_converted_as_inference_records() {
    let lowered = lowered("const K: int = 4;\nF(): long => K;\n");
    assert_in_order(&lowered.code("F"), &["_0 = (implicit long)4;"]);
}

#[test]
fn an_argument_left_without_a_type_leaves_the_call_to_statics() {
    // A call through a value with a static overload checks its arguments
    // when statics do (D-152): an argument that holds a `new` without a
    // type, a lambda or a collection, at any depth, has no type until then,
    // and the body waits for statics instead of reaching lowering.
    let head = "struct Q {\n    public Y: int;\n}\n\
                struct P {\n    public X: int;\n    \
                public static S3(q: Q): int => 1;\n    public S3(x: int): int => X;\n    \
                public static S4(x: int): int => 1;\n    public S4(q: Q): int => X;\n    \
                public static S6(x: int): int => 1;\n    public S6(t: (Q, int)): int => X;\n    \
                public static S7(x: int): int => 1;\n    public S7(a: int, q: Q): int => X;\n}\n\
                One(): int => 1;\n";
    let calls = [
        // A `new` in a conditional, in an assignment, beside a typed
        // argument and in a tuple.
        "p.S4(b ? new { Y = 1 } : q);",
        "p.S4(b ? new { Y = 1 } : new { Y = 2 });",
        "p.S3(b ? new { Y = 1 } : new { Y = 2 });",
        "p.S4(b ? (b ? new { Y = 1 } : q) : q);",
        "var s = 0;\n    s = p.S4(b ? new { Y = 1 } : q);",
        "p.S7(1, b ? new { Y = 1 } : q);",
        "p.S7(One(), b ? q : new { Y = 1 });",
        "p.S6((new { Y = 1 }, 1));",
        // Depth 0, 1 and 2, in parentheses, a tuple and a conditional.
        "p.S4(new { Y = 1 });",
        "p.S4((new { Y = 1 }));",
        "p.S4((b ? (new { Y = 1 }) : q));",
        "p.S6(((b ? new { Y = 1 } : q), 1));",
        "p.S6((b ? (new { Y = 1 }, 1) : (q, 1)));",
        // A lambda and a collection in a conditional.
        "p.S4(b ? () => 1 : q);",
        "p.S4(b ? [1] : q);",
    ];
    for (n, call) in calls.iter().enumerate() {
        let text = format!("{head}F(p: P, q: Q, b: bool) {{\n    {call}\n}}\n");
        let lowered = lowered(&text);
        assert_eq!(
            lowered.internal_error("F"),
            "internal error lowering UsersApi.F: a static member named through a value is not lowered until M3.13",
            "{n}: {call}"
        );
    }
}

#[test]
fn a_call_a_static_overload_may_take_through_a_type_not_known_yet_waits_for_statics() {
    // A call through a value whose method has a static overload, with an
    // argument or the parameter it goes to of a type not known yet, may be
    // the static one's (D-137, D-152): inference leaves it uncalled, and
    // the body waits for statics instead of calling an instance method.
    let one = "public M(a: int, b: int): int => b;\n    \
               public static M(a: string, b: int): string => a;";
    let options = "public M(a: int?, b: int): int => b;\n    \
                   public M(a: string?, b: int): int => b;\n    \
                   public static M(a: string, b: int): string => a;";
    let two = "public K(x: int, y: string): int => x;\n    \
               public K(x: int, y: bool): int => x;\n    \
               public static K(x: string, y: string): string => x;";
    for (methods, call) in [
        // An argument of a type not known yet, to one instance method.
        (one, "s.M(Ok(1), 1)"),
        // Every argument known, both instance overloads taking the first
        // through an option parameter.
        (options, "s.M(1, 1)"),
        // One instance overload left by the known argument, the other
        // argument of a type not known yet.
        (two, "s.K(Ok(1), \"a\")"),
    ] {
        let text = format!(
            "struct S {{\n    public X: int;\n    {methods}\n}}\n\
             F(s: S) {{\n    let p = {call};\n}}\n"
        );
        assert_eq!(
            later_error(&text, |l| l.owner("F")),
            "internal error lowering UsersApi.F: a static member named through a value is not lowered until M3.13",
            "{call}"
        );
    }
}

#[test]
fn a_call_with_every_type_known_calls_the_instance_method_beside_a_static_one() {
    // The first declaration of the name is the instance method the call
    // takes: `M(a: int, b: int)` and `K(x: int, y: string)`.
    for (methods, call, name) in [
        (
            "public M(a: int, b: int): int => b;\n    \
             public static M(a: string, b: int): string => a;",
            "s.M(1, 1)",
            "M",
        ),
        (
            "public K(x: int, y: string): int => x;\n    \
             public K(x: int, y: bool): int => x;\n    \
             public static K(x: string, y: string): string => x;",
            "s.K(1, \"a\")",
            "K",
        ),
    ] {
        let text = format!(
            "struct S {{\n    public X: int;\n    {methods}\n}}\n\
             F(s: S) {{\n    let p = {call};\n}}\n"
        );
        let lowered = lowered(&text);
        let callees: Vec<&Callee> = lowered.mir("F").bodies[0]
            .blocks
            .iter()
            .filter_map(|block| match &block.terminator.kind {
                TerminatorKind::Call { callee, .. } => Some(callee),
                _ => None,
            })
            .collect();
        assert_eq!(callees, [&Callee::Item(lowered.item(name))], "{call}");
        // The receiver is the call's first argument.
        assert_in_order(&lowered.code("F"), &["_7 = &in (*s#0);"]);
    }
}

#[test]
fn a_discarded_value_is_evaluated_and_dropped() {
    let lowered =
        lowered("F(a: int) {\n    _ = a + 1;\n}\nG(): int => 1;\nH() {\n    _ = G();\n}\n");
    assert_in_order(&lowered.code("F"), &["_2 = copy (*a#0) + 1;"]);
    assert_in_order(
        &lowered.code("H"),
        &["call UsersApi.G{fn UsersApi.G}() -> bb1;"],
    );
}

#[test]
fn an_instance_overload_with_a_static_sibling_is_lowered() {
    // The call names what inference resolved it to, whatever overloads
    // share its name; a call it leaves to statics comes with them.
    for (methods, call) in [
        (
            "public static S2(x: int): int => 1;\n    public S2(): int => X;",
            "s.S2()",
        ),
        (
            "public static S2(): int => 1;\n    public S2(x: int): int => X;",
            "s.S2(1)",
        ),
    ] {
        let text = format!(
            "struct S {{\n    public X: int;\n    {methods}\n}}\nH(s: S): int => {call};\n\
             G(s: S): int => s.S2(1, 2);\n"
        );
        assert!(!lowered(&text).code("H").is_empty(), "{call}");
        assert_eq!(
            later_error(&text, |l| l.owner("G")),
            "internal error lowering UsersApi.G: a static member named through a value is not lowered until M3.13"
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
fn an_extension_call_passes_the_receiver_first() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n}\n\
         extension (v: int) {\n    public Plus(k: int): int => v + k;\n}\n\
         extension (ref p: P) {\n    public Bump(by: int = 1) { p.X += by; }\n}\n\
         G(): int => 2;\nF(x: int): int => x.Plus(G());\n\
         H() {\n    var p = new P { X = 1 };\n    p.Bump();\n}\n",
    );
    // The member's body takes the receiver as its first parameter, by the
    // block's mode.
    let plus = lowered.mir_of(BodyOwner::Extension(0, 1));
    let mut dump = String::new();
    write_mir(&mut dump, &lowered.db, Some(lowered.file), plus);
    assert!(
        dump.starts_with("fn UsersApi.extension(int).Plus(v#0: in int, k#1: in int) -> int {"),
        "{dump}"
    );
    assert_eq!(code(&dump), ["_0 = copy (*v#0) + copy (*k#1);", "return;"]);
    // The receiver is evaluated first and borrowed after the arguments,
    // as a method's is.
    assert_in_order(
        &lowered.code("F"),
        &[
            "_2 = call UsersApi.G{fn UsersApi.G}() -> bb1;",
            "_3 = &in _2;",
            "_4 = &in (*x#0);",
            "_0 = call UsersApi.extension(int).Plus{extension UsersApi.extension(int).Plus}\
             (copy _4, copy _3) -> bb2;",
        ],
    );
    // A `ref` receiver is the place itself; a left out argument is its
    // default value.
    let code = lowered.code("H");
    assert!(
        code.iter().any(|line| line.starts_with(
            "call UsersApi.extension(P).Bump{extension UsersApi.extension(P).Bump}(copy "
        )),
        "{code:?}"
    );
    assert!(
        code.iter().any(|line| line.ends_with("= &ref p#0;")),
        "{code:?}"
    );
}

#[test]
fn an_extension_getter_read_is_a_call() {
    let lowered = lowered(
        "extension (s: string) {\n    public Size: int => 3;\n}\n\
         extension (v: int) {\n    public Doubled: int => v * 2;\n}\n\
         F(x: int): int => x.Doubled;\nG(): int => \"ab\".Size + 1;\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_2);",
            "_2 = &in (*x#0);",
            "_0 = call UsersApi.extension(int).Doubled{extension UsersApi.extension(int).Doubled}\
             (copy _2) -> bb1;",
            "storage_dead(_2);",
            "return;",
        ]
    );
    // A literal receiver is stored first, then borrowed.
    assert_in_order(
        &lowered.code("G"),
        &[
            "_1 = \"ab\";",
            "_2 = &in _1;",
            "_3 = call UsersApi.extension(string).Size{extension UsersApi.extension(string).Size}\
             (copy _2) -> bb1;",
            "_0 = copy _3 + 1;",
        ],
    );
    let size = lowered.mir_of(BodyOwner::Extension(0, 1));
    let mut dump = String::new();
    write_mir(&mut dump, &lowered.db, Some(lowered.file), size);
    assert!(
        dump.starts_with("fn UsersApi.extension(string).Size(s#0: in string) -> int {"),
        "{dump}"
    );
}

#[test]
fn the_validator_checks_an_extension_call_against_its_member() {
    let lowered = lowered(
        "extension (v: int) {\n    public Plus(k: int): int => v + k;\n}\n\
         F(x: int): int => x.Plus(1);\n",
    );
    let mut mir = lowered.mir("F").clone();
    let call = mir.bodies[0]
        .blocks
        .iter_mut()
        .find_map(|block| match &mut block.terminator.kind {
            TerminatorKind::Call { args, .. } => Some(args),
            _ => None,
        })
        .expect("the call");
    // The receiver comes first: without it the argument is the receiver's
    // borrow of `int`, and one is missing.
    call.remove(0);
    let problems = validate(&lowered.db, &mir).expect_err("a missing argument");
    assert!(
        problems
            .iter()
            .any(|problem| problem.ends_with("call passes 1 arguments but the callee takes 2")),
        "{problems:?}"
    );
}

#[test]
fn an_extension_call_waits_as_a_method_call_does() {
    // A `ref` receiver needs a place, as a `mut` method's does, and an
    // argument that converts to an option type waits for options.
    let text = "struct P {\n    public mut X: int;\n}\nMkP(): P => new P { X = 1 };\n\
                extension (ref p: P) {\n    public Shift() { p.X += 1; }\n    \
                public G: int => p.X;\n}\n\
                extension (v: int) {\n    public Opt(x: int?): int => 1;\n}\n\
                A() {\n    MkP().Shift();\n}\nB(): int => MkP().G;\nC(): int => 1.Opt(2);\n\
                D() {\n    var p = MkP();\n    p.Shift();\n    let g = p.G;\n}\n";
    let not_a_place = "an extension member with a `ref` receiver called on a value that is \
                       not a place is not lowered until M2.4";
    for (name, what) in [
        ("A", not_a_place),
        ("B", not_a_place),
        (
            "C",
            "a conversion to an option type is not lowered until M3.5",
        ),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
    // What a getter gives is a value, never a place: a `ref` argument,
    // a `ref` receiver or the receiver of a `mut` method waits for the
    // parameter modes, which report it.
    let getters = "public struct P {\n    public mut X: int;\n    public mut Bump() { X += 1; }\n}\n\
                   extension (p: P) {\n    public G: P => p;\n}\n\
                   extension (ref p: P) {\n    public Shift() { p.X += 1; }\n}\n\
                   F(ref x: int) {}\n\
                   R(p: P) {\n    F(ref p.G.X);\n}\nS(p: P) {\n    p.G.Shift();\n}\n\
                   M(p: P) {\n    p.G.Bump();\n}\n";
    for (name, what) in [
        (
            "R",
            "a `ref` argument that is not a place is not lowered until M2.4",
        ),
        ("S", not_a_place),
        (
            "M",
            "a `mut` method called on a value that is not a place is not lowered until M2.4",
        ),
    ] {
        assert_eq!(
            later_error(getters, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
    // On a place, both lower.
    let code = lowered(text).code("D");
    let calls = code
        .iter()
        .filter(|line| line.contains("{extension UsersApi.extension(P)."))
        .count();
    assert_eq!(calls, 2, "{code:?}");
}

#[test]
fn a_getter_changed_as_a_place_is_reported_before_lowering() {
    // An extension getter is not a place (§7.11, D-155): the front end
    // reports it, so no body that changes one reaches lowering.
    for change in ["p.G = 2;", "p.G++;", "p.G += 1;"] {
        let text = format!(
            "struct P {{\n    public mut X: int;\n}}\n\
             extension (p: P) {{\n    public G: int => p.X;\n}}\n\
             H() {{\n    var p = new P {{ X = 1 }};\n    {change}\n}}\n"
        );
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text.as_str())]);
        assert_eq!(codes(diagnostics(&db, project)), ["MR0186"], "{change}");
    }
}

#[test]
fn an_extension_member_lowers_whatever_its_receiver() {
    // A block of a tuple lowers with its uses; one of an array waits for
    // the array type.
    let text = "extension (p: (int, int)) {\n    public Sum(): int => 0;\n    \
                public Max: int => 0;\n}\n\
                extension (xs: int[]) {\n    public First(): int => 0;\n}\n\
                C(): int => (1, 2).Sum();\nG(): int => (1, 2).Max;\n\
                D(xs: int[]): int => xs.First();\n";
    let lowered = lowered(text);
    assert!(
        lowered.code("C").iter().any(|line| line.contains(
            "call UsersApi.extension((int, int)).Sum{extension UsersApi.extension((int, int)).Sum}"
        )),
        "{:?}",
        lowered.code("C")
    );
    assert!(
        lowered.code("G").iter().any(|line| line.contains(
            "call UsersApi.extension((int, int)).Max{extension UsersApi.extension((int, int)).Max}"
        )),
        "{:?}",
        lowered.code("G")
    );
    assert_eq!(
        later_error(text, |l| l.owner("D")),
        "internal error lowering UsersApi.D: a signature with an array type is not lowered until M2.3"
    );
}

#[test]
fn a_call_of_an_unchecked_extension_member_waits_for_its_own_milestone() {
    // As a call of such a method or function does: an `async` member waits
    // for async lowering, one with `params` for spans and a generic one
    // for generic code, whatever the receiver.
    let text = "struct P {\n    public X: int;\n}\n\
                extension (p: P) {\n    public async A(): int => 1;\n    \
                public M(params xs: int[]): int => 0;\n    public G<T>(x: T): int => 0;\n}\n\
                extension (v: int) {\n    public async A(): int => 1;\n    \
                public M(params xs: int[]): int => 0;\n}\n\
                C1(p: P) {\n    p.A();\n}\nC2(p: P) {\n    p.M(1, 2);\n}\n\
                C3(p: P) {\n    p.G(1);\n}\nC4(v: int) {\n    v.A();\n}\nC5(v: int) {\n    v.M(1);\n}\n";
    for (name, what) in [
        (
            "C1",
            "a call of an async function is not lowered until M6.2",
        ),
        (
            "C2",
            "a call of a function with `params` is not lowered until M2.9",
        ),
        (
            "C3",
            "a call of a generic function is not lowered until M3.9",
        ),
        (
            "C4",
            "a call of an async function is not lowered until M6.2",
        ),
        (
            "C5",
            "a call of a function with `params` is not lowered until M2.9",
        ),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what}")
        );
    }
}

#[test]
fn a_member_of_a_generic_extension_block_waits_for_generic_code() {
    let text = "struct P {\n    public X: int;\n}\n\
                extension<T> (p: P) {\n    public Twice(): int => p.X * 2;\n    \
                public Size: int => 1;\n}\n\
                C(p: P): int => p.Twice();\nG(p: P): int => p.Size;\n";
    for (name, what) in [
        ("C", "a call of a generic extension member"),
        ("G", "a generic extension member"),
    ] {
        assert_eq!(
            later_error(text, |l| l.owner(name)),
            format!("internal error lowering UsersApi.{name}: {what} is not lowered until M3.9")
        );
    }
    assert_eq!(
        later_error(text, |_| BodyOwner::Extension(0, 1)),
        "internal error lowering UsersApi.extension(P).Twice: \
         an extension member of a generic block is not lowered until M3.9"
    );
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
fn a_captured_this_is_borrowed_after_the_arguments() {
    let lowered = lowered(
        "struct P {\n    public mut X: int;\n    mut Inc(): int { X += 1; return X; }\n    \
         mut Run(): int {\n        var n = 1;\n        \
         G(k: int): int => X + k + n;\n        return G(Inc() + n++);\n    }\n}\n",
    );
    let code = body_code(&lowered, "Run", 0);
    let inc = code
        .iter()
        .position(|l| l.contains("P.Inc"))
        .expect("the argument call");
    let call = code
        .iter()
        .position(|l| l.contains("P.Run.G"))
        .expect("the local call");
    let borrow = code
        .iter()
        .position(|l| l.ends_with("&in (*this);"))
        .unwrap_or_else(|| panic!("{code:#?}"));
    assert!(inc < borrow && borrow < call, "{code:#?}");
    assert!(code[call].contains("(copy _"), "{code:#?}");
}

#[test]
fn a_constant_initializer_lowers_to_a_body() {
    let lowered = lowered("const S: string = \"ab\" + \"cd\";\n");
    assert_eq!(lowered.bodies("S"), ["UsersApi.S"]);
    assert_eq!(
        lowered.code("S"),
        ["_0 = concat(\"ab\", \"cd\");", "return;"]
    );
}

#[test]
fn a_struct_constant_calls_the_initializers_it_leaves_out() {
    let lowered = lowered(
        "struct P {\n    public X: int = 1;\n    public Y: int;\n}\n\
         const C: P = new P { Y = 2 };\n",
    );
    assert_in_order(
        &lowered.code("C"),
        &[
            "_1 = call UsersApi.P{struct UsersApi.P}.X{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(copy _1, 2);",
            "return;",
        ],
    );
}

#[test]
fn a_member_constant_lowers() {
    let lowered = lowered("struct P {\n    public X: int;\n    public const K: int = 2 * 3;\n}\n");
    let mut out = String::new();
    let constant = lowered.mir_of(lowered.initializer("P", "K"));
    write_mir(&mut out, &lowered.db, Some(lowered.file), constant);
    assert!(out.starts_with("fn UsersApi.P.K() -> int {"), "{out}");
    assert_eq!(code(&out), ["_0 = 6;", "return;"]);
}

#[test]
fn a_default_value_lowers_to_a_body() {
    // The written cast makes the value an `int`, which is passed as the
    // `long` of the parameter.
    let lowered = lowered("O(x: long = (int)((1 > 0) ? 2 : 3)) {}\n");
    let owner = lowered.owner("O");
    let hir = body(&lowered.db, lowered.file, owner);
    let [(_, default)] = hir.defaults[..] else {
        panic!("one default: {:?}", hir.defaults);
    };
    let key = crate::eval::ConstKey::Default {
        file: lowered.file,
        owner,
        default,
    };
    let mir = super::consts::eval_mir(&lowered.db, lowered.project, key);
    assert_eq!(validate(&lowered.db, mir), Ok(()));
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), mir);
    assert!(
        out.starts_with("fn UsersApi.O: a default value() -> long {"),
        "{out}"
    );
    assert_eq!(
        code(&out),
        [
            "storage_live(_1);",
            "storage_live(_2);",
            "_2 = 1 > 0;",
            "switch copy _2 [false -> bb2] otherwise bb1;",
            "storage_dead(_2);",
            "_1 = 2;",
            "goto bb3;",
            "storage_dead(_2);",
            "_1 = 3;",
            "goto bb3;",
            "storage_live(_3);",
            "_3 = (int)copy _1;",
            "_0 = (implicit long)copy _3;",
            "storage_dead(_3);",
            "storage_dead(_1);",
            "return;",
        ]
    );
}

#[test]
fn a_default_value_passes_as_its_conversion() {
    let lowered = lowered("O(x: long = (int)2, y: int = 3, z: long = 4) {}\n");
    let owner = lowered.owner("O");
    let hir = body(&lowered.db, lowered.file, owner);
    let inference = mora_hir::infer(&lowered.db, lowered.project, lowered.file, owner);
    let tys: Vec<Option<mora_hir::Ty>> = hir
        .defaults
        .iter()
        .map(|&(_, default)| super::consts::default_ty(inference, default))
        .collect();
    assert_eq!(
        tys,
        [
            Some(mora_hir::Ty::Primitive(mora_hir::Primitive::Long)),
            Some(mora_hir::Ty::Primitive(mora_hir::Primitive::Int)),
            Some(mora_hir::Ty::Primitive(mora_hir::Primitive::Long)),
        ]
    );
}

/// A struct with a member of each kind that a later milestone lowers, and
/// a constant and a function that this one lowers.
const LOWERED_LATER: &str = "struct P {\n    public X: int;\n    public Get: int => X;\n    \
     public static S: int = 1;\n    public const C: int = 2;\n    \
     public P(x: int) { X = x; }\n    \
     public static operator -(p: P): P => p;\n}\nOne(): int => 1;\n";

#[test]
fn mir_dump_writes_a_line_for_each_owner_lowered_later() {
    let lowered = lowered(LOWERED_LATER);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    let one = lowered.dump("One");
    assert_eq!(
        dump,
        format!(
            "// UsersApi.P.Get: not lowered until M2.1\n\n\
             // UsersApi.P.S: not lowered until M3.13\n\n\
             const UsersApi.P.C: int = 2;\n\n\
             // UsersApi.P: not lowered until M2.1\n\n\
             // UsersApi.P.-: not lowered until M3.6\n\n\
             {one}"
        )
    );
}

#[test]
fn mir_dump_writes_a_line_for_each_constant() {
    let lowered = lowered(
        "struct Q {\n    public A: int;\n    public B: (int, bool);\n}\n\
         const T: (int, string) = (1, \"a\");\n\
         const K: Q = new Q { A = 1, B = (2, true) };\n\
         const W: int = default;\n",
    );
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    assert_eq!(
        dump,
        "const UsersApi.T: (int, string) = (1, \"a\");\n\n\
         const UsersApi.K: Q = UsersApi.Q{struct UsersApi.Q}(1, (2, true));\n\n\
         // UsersApi.W: not lowered until M3.12\n"
    );
}

#[test]
fn mir_dump_of_a_constant_without_a_value_is_an_internal_error() {
    // Constant evaluation reports the error, which stops the build first.
    let lowered = lowered("const D: int = 1 / 0;\n");
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        mir_dump(&lowered.db, lowered.project, lowered.file);
    }))
    .expect_err("an internal error");
    assert_eq!(
        panic.downcast_ref::<String>().map(String::as_str),
        Some("internal error lowering UsersApi.D: a constant without a value")
    );
}

#[test]
fn a_call_that_leaves_out_a_failing_default_is_an_internal_error() {
    // Constant evaluation reports the error, which stops the build before
    // the caller is lowered; the caller waits for no milestone.
    let lowered = lowered("O(move a: int = 1 / 0) {}\nF() {\n    O();\n}\n");
    assert_eq!(
        lowered.internal_error("F"),
        "internal error lowering UsersApi.F: a left out default value without a value: \
         `O()` at 3:5"
    );
}

/// A file with an owner of each kind whose body, signature or local
/// function a later milestone lowers, and a function that this one lowers.
const LATER_SIGNATURES: &str = "union U { A, B;\n    Get: int => 1;\n}\n\
     interface I {\n    Get: int => 1;\n}\n\
     class C {}\nstruct B<T> {}\nenum E { A, B }\n\
     struct S {\n    X: C = new C();\n}\n\
     ClassParam(c: C) {}\nClassReturn(): C => new C();\n\
     ArrayParam(a: int[]) {}\nTupleParam(t: (int, int[])) {}\n\
     OptionParam(a: int?) {}\nFuncParam(f: (int) => int) {}\n\
     GenericParam(b: B<int>) {}\nEnumParam(e: E) {}\nUnionParam(u: U) {}\n\
     InterfaceParam(i: I) {}\nAnyParam(i: any I) {}\nWeakParam(w: weak C) {}\n\
     GenericLocal() {\n    G<T>(x: T): T => x;\n}\n\
     UnusedGenericLocal() {\n    G<T>() {}\n    G<int>();\n}\n\
     NestedGenericLocal() {\n    G() {\n        H<T>() {}\n    }\n}\n\
     AsyncLocal() {\n    async G() {}\n}\n\
     ClassLocal() {\n    G(c: C) {}\n}\n\
     One(): int => 1;\n";

#[test]
fn mir_dump_writes_a_line_for_each_signature_lowered_later() {
    let lowered = lowered(LATER_SIGNATURES);
    let dump = mir_dump(&lowered.db, lowered.project, lowered.file);
    let one = lowered.dump("One");
    assert_eq!(
        dump,
        format!(
            "// UsersApi.U.Get: not lowered until M3.1\n\n\
             // UsersApi.I.Get: not lowered until M3.10\n\n\
             // UsersApi.S.X: not lowered until M2.1\n\n\
             // UsersApi.ClassParam: not lowered until M2.1\n\n\
             // UsersApi.ClassReturn: not lowered until M2.1\n\n\
             // UsersApi.ArrayParam: not lowered until M2.3\n\n\
             // UsersApi.TupleParam: not lowered until M2.3\n\n\
             // UsersApi.OptionParam: not lowered until M3.5\n\n\
             // UsersApi.FuncParam: not lowered until M2.11\n\n\
             // UsersApi.GenericParam: not lowered until M3.9\n\n\
             // UsersApi.EnumParam: not lowered until M3.2\n\n\
             // UsersApi.UnionParam: not lowered until M3.1\n\n\
             // UsersApi.InterfaceParam: not lowered until M3.10\n\n\
             // UsersApi.AnyParam: not lowered until M3.11\n\n\
             // UsersApi.WeakParam: not lowered until M2.10\n\n\
             // UsersApi.GenericLocal: not lowered until M3.9\n\n\
             // UsersApi.UnusedGenericLocal: not lowered until M3.9\n\n\
             // UsersApi.NestedGenericLocal: not lowered until M3.9\n\n\
             // UsersApi.AsyncLocal: not lowered until M6.2\n\n\
             // UsersApi.ClassLocal: not lowered until M2.1\n\n\
             {one}"
        )
    );
}

/// The internal error that lowering the owner `owner` picks in the file
/// `text` panics with.
fn later_error(text: &str, owner: impl FnOnce(&Lowered) -> BodyOwner) -> String {
    let lowered = lowered(text);
    let owner = owner(&lowered);
    lowered.internal_error_of(owner)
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
fn an_equals_that_is_not_the_equality_of_its_struct_leaves_a_comparison_lowered() {
    for equals in [
        "public Equals(x: int): bool => X == x;",
        "public Equals(in other: int): bool => X == other;",
    ] {
        let lowered = lowered(&format!(
            "struct P {{\n    public X: int;\n    {equals}\n}}\nF(p: P, q: P): bool => p == q;\n"
        ));
        lowered.mir("F");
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

#[test]
fn a_static_method_of_a_generic_struct_is_lowered() {
    let lowered = lowered("struct B<T> {\n    static F(): int => 1;\n}\n");
    assert_eq!(lowered.bodies("F"), ["UsersApi.B.F"]);
}

#[test]
fn the_fields_of_a_long_chain_of_structs_are_looked_into() {
    // Long enough to overflow the stack of a walk that recurses into
    // each field.
    const CHAIN: usize = 2_000;
    let chain: String = (0..CHAIN)
        .map(|n| format!("struct S{n} {{\n    public x: S{};\n}}\n", n + 1))
        .collect();
    let text = format!("{chain}struct S{CHAIN} {{\n    public c: int?;\n}}\nF(s: S0): int => 1;\n");
    assert_eq!(
        later_error(&text, |l| l.owner("F")),
        "internal error lowering UsersApi.F: a signature with an option type is not lowered until M3.5"
    );
}

/// A file, the owner in it that a later milestone lowers, and the message
/// lowering it stops with, after `internal error lowering `.
type LaterCase = (&'static str, fn(&Lowered) -> BodyOwner, &'static str);

#[test]
fn every_row_the_library_promises_later_names_its_milestone() {
    for row in mora_hir::LIBRARY {
        let (phase, number) = row.milestone;
        assert_eq!(
            super::later::library_milestone(row).to_string(),
            format!("M{phase}.{number}"),
            "{}",
            row.path
        );
    }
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
fn a_ref_argument_or_a_mut_receiver_that_is_a_place_is_lowered() {
    // A local, a field of one, and a parenthesized local are places. In a
    // `mut` method, so are a field named alone, `this`, a field of `this`
    // and a field of that: `Bump(ref X)`, `Inc()`, `Bump(ref this.X)`,
    // `this.Inc()` and `this.In.Inc()`.
    let lowered = lowered(
        "struct I {\n    public mut N: int;\n    public mut Inc() { N += 1; }\n}\n\
         struct P {\n    public mut X: int;\n    public mut In: I;\n    \
         public mut Inc() { X += 1; }\n    \
         public mut Twice() {\n        Bump(ref X);\n        Inc();\n        \
         Bump(ref this.X);\n        this.Inc();\n        this.In.Inc();\n    }\n}\n\
         Bump(ref x: int) {}\nF() {\n    var n = 1;\n    \
         var p = new P { X = 1, In = new I { N = 0 } };\n    \
         Bump(ref n);\n    Bump(ref (n));\n    Bump(ref p.X);\n    p.Inc();\n}\n",
    );
    assert_eq!(lowered.bodies("F"), ["UsersApi.F"]);
    assert_eq!(lowered.bodies("Twice"), ["UsersApi.P.Twice"]);
}

#[test]
fn tuples_whose_element_names_differ_are_one_type() {
    // The names label the elements and leave the type as it is, wherever
    // a value goes: a local, a parameter, a return value, a field and an
    // operand of `==`.
    let lowered = lowered(
        "struct P {\n    public T: (A: int, B: int);\n}\n\
         Take(t: (Left: int, Right: int)) {}\n\
         F(): (Left: int, Right: int) {\n    let t = (1, 2);\n    \
         let d: (Left: int, Right: int) = t;\n    Take(t);\n    let p = new P { T = t };\n    \
         let same = t == d;\n    return t;\n}\n",
    );
    assert_eq!(lowered.bodies("F"), ["UsersApi.F"]);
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

#[test]
fn a_field_of_a_field_of_this_is_one_place() {
    let lowered = lowered(
        "struct In {\n    public V: int;\n}\n\
         struct Out {\n    public Q: In;\n    M(): int => Q.V;\n}\n",
    );
    assert_eq!(lowered.code("M"), ["_0 = copy (*this).Q.V;", "return;"]);
}

#[test]
fn getters_and_type_members_between_fields_take_no_place() {
    // A getter first, one between two fields, a `static` field, a `static`
    // getter and a constant mixed in: only `X`, `Y` and `Z` are stored, in
    // that order.
    let lowered = lowered(
        "struct P {\n    public Get: int => 0;\n    public X: int;\n    public Two: int => X * 2;\n    \
         public static S: int = 4;\n    public static T: int => 6;\n    public Y: int = 5;\n    \
         public const C: int = 1;\n    public Z: int;\n}\n\
         F(): P => new P { Z = 3, X = 1 };\nR(p: P): int => p.X + p.Z + p.Y;\n",
    );
    assert_eq!(
        lowered.code("F"),
        [
            "storage_live(_1);",
            "_1 = call UsersApi.P{struct UsersApi.P}.Y{init}() -> bb1;",
            "_0 = UsersApi.P{struct UsersApi.P}(1, copy _1, 3);",
            "storage_dead(_1);",
            "return;",
        ]
    );
    assert_in_order(
        &lowered.code("R"),
        &[
            "_2 = copy (*p#0).X + copy (*p#0).Z;",
            "_0 = copy _2 + copy (*p#0).Y;",
        ],
    );
}

#[test]
fn a_call_from_deep_inside_a_local_function_passes_what_the_callee_takes() {
    // `D`, inside `B` inside `A`, calls `C`, which reads `x`: `A` and `B`
    // take `x` to pass it on, and so does `E`, which calls `A`.
    let lowered = lowered(
        "F(x: int): int {\n    C(): int => x;\n    \
         A(): int {\n        B(): int {\n            D(): int => C() + A();\n            \
         return D();\n        }\n        return B();\n    }\n    \
         E(): int => A();\n    return E();\n}\n",
    );
    let mut out = String::new();
    write_mir(&mut out, &lowered.db, Some(lowered.file), lowered.mir("F"));
    let headers: Vec<&str> = out.lines().filter(|line| line.starts_with("fn ")).collect();
    assert_eq!(
        headers,
        [
            "fn UsersApi.F(x#0: in int) -> int {",
            "fn UsersApi.F.C(x#0: in int) -> int {",
            "fn UsersApi.F.A(x#0: in int) -> int {",
            "fn UsersApi.F.A.B(x#0: in int) -> int {",
            "fn UsersApi.F.A.B.D(x#0: in int) -> int {",
            "fn UsersApi.F.E(x#0: in int) -> int {",
        ]
    );
}
