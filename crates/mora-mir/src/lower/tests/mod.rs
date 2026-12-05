//! Tests of lowering, each from source text through the front end.

use mora_hir::test_support::{TestDb, app, codes, file_named, item_named, source_text};
use mora_hir::{BodyOwner, ItemId, body, body_owners, diagnostics, item_tree, parse};
use mora_span::{Dependency, Project, ProjectKind, SourceFile};

use crate::{
    Callee, Const, Mir, Operand, Place, Projection, Rvalue, StatementKind, TerminatorKind, mir,
    mir_dump, validate, write_mir,
};

// The tests of each theme name these as `super::consts` and the like.
use super::{consts, expr, later};

mod bodies;
mod calls;
mod constants;
mod control;
mod dump;
mod expressions;
mod extensions;
mod local_functions;
mod milestones;
mod strings;
mod structs;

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

    /// The span of the `len` bytes at `start` in the file.
    fn span_of(&self, start: usize, len: usize) -> mora_span::Span {
        let start = u32::try_from(start).unwrap_or(u32::MAX);
        let len = u32::try_from(len).unwrap_or(u32::MAX);
        let range = mora_span::TextRange::at(start.into(), len.into());
        mora_span::Span::new(self.file.id(&self.db), range)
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

/// A struct with a member of each kind that a later milestone lowers, and
/// a constant and a function that this one lowers.
const LOWERED_LATER: &str = "struct P {\n    public X: int;\n    public Get: int => X;\n    \
     public static S: int = 1;\n    public const C: int = 2;\n    \
     public P(x: int) { X = x; }\n    \
     public static operator -(p: P): P => p;\n}\nOne(): int => 1;\n";

/// The internal error that lowering the owner `owner` picks in the file
/// `text` panics with.
fn later_error(text: &str, owner: impl FnOnce(&Lowered) -> BodyOwner) -> String {
    let lowered = lowered(text);
    let owner = owner(&lowered);
    lowered.internal_error_of(owner)
}
