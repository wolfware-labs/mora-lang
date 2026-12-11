//! Checked standard library body tables across independent databases.

use mora_hir::test_support::TestDb;
use mora_hir::{body, body_owners};
use mora_span::Project;

use super::*;
use crate::{Const, mir, waiting};

fn assert_rebound(
    first: &TestDb,
    producer: Project,
    second: &TestDb,
    consumer: Project,
) -> Vec<u8> {
    let payload = StdBodies::encode(first, producer, 1024 * 1024).unwrap();
    let cached = StdBodies::decode(second, consumer, &payload, 1024 * 1024).unwrap();
    let mut executable = 0;
    for &file in consumer.files(second) {
        for owner in body_owners(second, file) {
            let cached = cached.get(consumer, file, owner);
            if body(second, file, owner).root.is_none() {
                assert!(cached.is_none());
                continue;
            }
            executable += 1;
            let expected = match waiting(second, consumer, file, owner) {
                Some(wait) => StdBody::Waiting(wait.clone()),
                None => StdBody::Mir(mir(second, consumer, file, owner).clone()),
            };
            assert_eq!(cached, Some(&expected), "{owner:?}");
        }
    }
    assert!(executable > 0);
    assert_eq!(
        payload,
        StdBodies::encode(second, consumer, 1024 * 1024).unwrap()
    );
    payload
}

#[test]
fn embedded_std_round_trips_with_shifted_allocations() {
    let first = TestDb::isolated();
    let second = TestDb::isolated();
    second.project(
        "unrelated",
        mora_span::ProjectKind::Lib,
        &[("src/A.mr", "")],
        Vec::new(),
    );
    let bytes = assert_rebound(&first, first.embedded_std(), &second, second.embedded_std());
    assert!(bytes.len() < 1024 * 1024);
    eprintln!("encoded embedded Std is {} bytes", bytes.len());
}

#[test]
fn nested_local_calls_constants_and_waiting_owners_round_trip() {
    let source = r#"
        public const Answer: int = 42;
        public F(value: int): int {
            G(n: int): int {
                H(x: int): int => value + n + x;
                return H(3);
            }
            return G(4);
        }
        public Later(values: int[]): int => 0;
    "#;
    let first = TestDb::isolated();
    let second = TestDb::isolated();
    second.file("src/Before.mr", "");
    let files = [("src/Fixture.mr", source)];
    assert_rebound(
        &first,
        first.std_project(&files),
        &second,
        second.std_project(&files),
    );
}

#[test]
fn incomplete_overlong_and_oversized_tables_are_rejected() {
    let source = "public F(value: int): int => value;";
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/Fixture.mr", source)]);
    let mut bytes = StdBodies::encode(&db, project, 1024 * 1024).unwrap();
    for end in 0..bytes.len() {
        assert!(
            StdBodies::decode(&db, project, &bytes[..end], 1024 * 1024).is_err(),
            "{end}"
        );
    }
    assert!(StdBodies::decode(&db, project, &bytes, bytes.len() - 1).is_err());
    bytes.push(0);
    assert!(StdBodies::decode(&db, project, &bytes, 1024 * 1024).is_err());
}

#[test]
fn flipping_any_bit_of_an_authentic_payload_never_panics() {
    let db = TestDb::isolated();
    let project = db.std_project(&[(
        "src/Fixture.mr",
        "public F(value: int): int => value + 1; public Later(values: int[]): int => 0;",
    )]);
    let limit = 1024 * 1024;
    let payload = StdBodies::encode(&db, project, limit).unwrap();
    assert!(StdBodies::decode(&db, project, &payload, limit).is_ok());
    let mut rejected = 0;
    for index in 0..payload.len() {
        for bit in 0..8 {
            let mut flipped = payload.clone();
            flipped[index] ^= 1 << bit;
            // A flip may land on a value the table allows, so only a panic fails.
            if StdBodies::decode(&db, project, &flipped, limit).is_err() {
                rejected += 1;
            }
        }
    }
    assert!(
        rejected > 0,
        "no flip of {} bytes was rejected",
        payload.len()
    );
    eprintln!(
        "{rejected} of {} single-bit changes were rejected",
        payload.len() * 8
    );
}

#[test]
fn owner_table_rejects_wrong_project_and_absent_or_misordered_owners() {
    let db = TestDb::isolated();
    let source = "public F(): int => 1; public G(): int => 2;";
    let project = db.std_project(&[("src/Fixture.mr", source)]);
    let other = db.std_project(&[("src/Fixture.mr", source)]);
    let file = project.files(&db)[0];
    let first_owner = body_owners(&db, file)[0];
    let limit = 1024 * 1024;
    let payload = StdBodies::encode(&db, project, limit).unwrap();
    let accepted = StdBodies::decode(&db, project, &payload, limit).unwrap();
    assert!(accepted.get(project, file, first_owner).is_some());
    assert!(accepted.get(other, file, first_owner).is_none());

    for (range, value) in [
        (0..4, 1_u32),
        (0..4, 3),
        (4..8, 1),
        (9..13, 1),
        (9..13, u32::MAX),
    ] {
        let mut invalid = payload.clone();
        invalid[range.clone()].copy_from_slice(&value.to_le_bytes());
        assert!(
            StdBodies::decode(&db, project, &invalid, limit).is_err(),
            "{range:?} = {value}"
        );
    }
}

#[test]
fn arbitrary_short_payloads_are_rejected() {
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/Fixture.mr", "public F(): int => 1;")]);
    let mut state = 1_u32;
    for length in 0..64 {
        let bytes: Vec<u8> = (0..length)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                state.to_le_bytes()[3]
            })
            .collect();
        assert!(StdBodies::decode(&db, project, &bytes, 1024).is_err());
    }
}

#[test]
fn eligible_member_kinds_are_checked_and_rebound() {
    let files = [(
        "src/Fixture.mr",
        r#"
        public struct P {
            public X: int;
            public Y: int = 3;
        }
        public struct Constructible {
            public mut X: int;
            public Constructible() { X = 1; }
        }
        public extension (p: P) {
            public Both: int => p.X + p.Y;
        }
        public Create(): P => new P { X = 1 };
        public Read(p: P): int => p.Both;
        @Import(Lib = "mora_rt", Name = "fixture_stop")
        public extern Declare();
        let x = 4;
    "#,
    )];
    let first = TestDb::isolated();
    let second = TestDb::isolated();
    second.file("src/Before.mr", "");
    let project = first.std_project(&files);
    let file = project.files(&first)[0];
    let mut observed = [false; 5];
    for owner in body_owners(&first, file) {
        if body(&first, file, owner).root.is_some() {
            let kind = match owner {
                BodyOwner::TopLevel => 0,
                BodyOwner::Item(_) => 1,
                BodyOwner::Value(_, _) => 2,
                BodyOwner::Member(_, _) => 3,
                BodyOwner::Extension(_, _) => 4,
            };
            observed[kind] = true;
        }
    }
    assert_eq!(observed, [true; 5]);
    assert_rebound(&first, project, &second, second.std_project(&files));
}

/// The lowered bodies of every owner of `project`'s first file, by name.
fn bodies_by_name(db: &TestDb, project: Project) -> HashMap<String, crate::Body> {
    let file = project.files(db)[0];
    let mut bodies = HashMap::new();
    for owner in body_owners(db, file) {
        if body(db, file, owner).root.is_some() {
            assert!(waiting(db, project, file, owner).is_none(), "{owner:?}");
            for lowered in &mir(db, project, file, owner).bodies {
                bodies.insert(lowered.name.clone(), lowered.clone());
            }
        }
    }
    bodies
}

#[test]
fn bodies_without_parameters_are_checked_and_rebound() {
    let files = [(
        "src/Fixture.mr",
        r#"
        public Zero(): int => 1;
        public Outer(): int {
            Inner(): int => 2;
            return Inner();
        }
    "#,
    )];
    let first = TestDb::isolated();
    let second = TestDb::isolated();
    second.file("src/Before.mr", "");
    let project = first.std_project(&files);
    let bodies = bodies_by_name(&first, project);
    for name in ["Std.Zero", "Std.Outer", "Std.Outer.Inner"] {
        assert_eq!(bodies[name].params, 0, "{name}");
    }
    assert_rebound(&first, project, &second, second.std_project(&files));
}

#[test]
fn local_functions_taking_the_methods_this_are_checked_and_rebound() {
    let files = [(
        "src/Fixture.mr",
        r#"
        public struct P {
            public mut X: int;
            public Get(): int {
                G(): int => X;
                return G();
            }
            public mut Set(value: int) {
                H(by: int) {
                    K(): int => X + by + value;
                    X = K();
                }
                H(1);
            }
            public Plain(): int {
                L(): int => 3;
                return L();
            }
        }
    "#,
    )];
    let first = TestDb::isolated();
    let second = TestDb::isolated();
    second.file("src/Before.mr", "");
    let project = first.std_project(&files);
    let bodies = bodies_by_name(&first, project);
    let this = |name: &str| {
        let body = &bodies[name];
        let first = body.locals[1].source.as_ref();
        (
            body.params,
            first.is_some_and(|source| source.hir.is_none() && source.name == "this"),
        )
    };
    // `this` first, then the local function's own parameters, then what
    // it takes from the bodies around it.
    assert_eq!(this("Std.P.Get.G"), (1, true));
    assert_eq!(this("Std.P.Set.H"), (3, true));
    assert_eq!(this("Std.P.Set.H.K"), (3, true));
    // A local function of a method that does not use `this` goes without it.
    assert_eq!(bodies["Std.P.Plain.L"].params, 0);
    assert_rebound(&first, project, &second, second.std_project(&files));
}

/// Fills the first body with a statement of every kind and appends a block
/// with each terminator, around the given scalar constants.
fn rich_body(body: &mut crate::Body, scalar: [Const; 8]) {
    use mora_hir::{Primitive, Ty};

    use crate::{
        AggregateKind, BinOp, Block, BlockId, BorrowMode, Callee, CastKind, LocalId, Operand,
        Place, Projection, Rvalue, Statement, StatementKind, Terminator, TerminatorKind, UnOp,
    };

    let span = body.span;
    let place = Place {
        local: LocalId(0),
        projections: vec![Projection::Deref, Projection::Field(0)],
    };
    let copy = Operand::Copy(place.clone());
    let moved = Operand::Move(Place::local(LocalId::RETURN));
    let assign = |value| Statement {
        kind: StatementKind::Assign(Place::local(LocalId::RETURN), value),
        span,
    };

    let binary = [
        BinOp::Add,
        BinOp::Sub,
        BinOp::Mul,
        BinOp::Div,
        BinOp::Rem,
        BinOp::WrappingAdd,
        BinOp::WrappingSub,
        BinOp::WrappingMul,
        BinOp::Shl,
        BinOp::Shr,
        BinOp::UShr,
        BinOp::BitAnd,
        BinOp::BitOr,
        BinOp::BitXor,
        BinOp::Eq,
        BinOp::Ne,
        BinOp::Lt,
        BinOp::Le,
        BinOp::Gt,
        BinOp::Ge,
    ];
    let unary = [UnOp::Neg, UnOp::Not, UnOp::BitNot];
    let block = &mut body.blocks[0];
    block.statements = scalar
        .into_iter()
        .map(|value| assign(Rvalue::Use(Operand::Const(value))))
        .chain(binary.map(|op| assign(Rvalue::Binary(op, copy.clone(), moved.clone()))))
        .chain(unary.map(|op| assign(Rvalue::Unary(op, copy.clone()))))
        .chain(
            [BorrowMode::In, BorrowMode::Ref]
                .map(|mode| assign(Rvalue::Borrow(mode, place.clone()))),
        )
        .chain([CastKind::Implicit, CastKind::Numeric].map(|kind| {
            assign(Rvalue::Cast(
                kind,
                copy.clone(),
                Ty::Primitive(Primitive::Short),
            ))
        }))
        .chain([
            assign(Rvalue::Aggregate(
                AggregateKind::Tuple,
                vec![copy.clone(), moved.clone()],
            )),
            assign(Rvalue::Concat(vec![copy.clone(), moved.clone()])),
        ])
        .chain(
            [
                StatementKind::StorageLive(LocalId(1)),
                StatementKind::StorageDead(LocalId(1)),
                StatementKind::Nop,
            ]
            .map(|kind| Statement { kind, span }),
        )
        .collect();
    body.blocks.extend(
        [
            TerminatorKind::Goto(BlockId(1)),
            TerminatorKind::Switch {
                discr: copy,
                targets: vec![(Const::Bool(true), BlockId(2))],
                otherwise: BlockId(3),
            },
            TerminatorKind::Call {
                callee: Callee::Local(1),
                args: vec![moved],
                dest: Some(Place::local(LocalId::RETURN)),
                next: Some(BlockId(1)),
            },
            TerminatorKind::Call {
                callee: Callee::Local(1),
                args: Vec::new(),
                dest: None,
                next: None,
            },
            TerminatorKind::Unreachable,
        ]
        .map(|kind| Block {
            statements: Vec::new(),
            terminator: Terminator { kind, span },
        }),
    );
}

#[test]
fn wire_preserves_every_scalar_and_operator_without_narrowing() {
    use std::sync::Arc;

    use mora_hir::Primitive;

    let db = TestDb::isolated();
    let project = db.std_project(&[("src/Fixture.mr", "public F(): int => 1;")]);
    let file = project.files(&db)[0];
    let owner = body_owners(&db, file)[0];
    let ids = StdIds::new(&db, project).unwrap();
    let context = validate::Owner::new(&db, &ids, project, file, owner);
    let shapes = context.shapes().unwrap();
    let mut wire = mir(&db, project, file, owner).clone();
    let scalar = [
        Const::Int(i128::MIN, Primitive::Long),
        Const::Int(i128::MAX, Primitive::ULong),
        Const::Real(0x7ff8_0000_0000_abcd, Primitive::Double),
        Const::Real((-0.0_f64).to_bits(), Primitive::Float),
        Const::Bool(true),
        Const::Char('𐐷'),
        Const::String(Arc::from("é\0四")),
        Const::Unit,
    ];
    rich_body(&mut wire.bodies[0], scalar);
    let mut out = Encoder::new(4096);
    encode::mir(&context, &shapes, &mut out, &wire).unwrap();
    let bytes = out.finish();
    let mut input = Decoder::new(&bytes, 4096).unwrap();
    assert_eq!(decode::mir(&context, &shapes, &mut input).unwrap(), wire);
    input.finish().unwrap();

    let character = u32::from('𐐷').to_le_bytes();
    let offset = bytes
        .windows(4)
        .position(|window| window == character)
        .unwrap();
    let mut invalid = bytes;
    invalid[offset..offset + 4].copy_from_slice(&0xD800_u32.to_le_bytes());
    let mut input = Decoder::new(&invalid, 4096).unwrap();
    assert_eq!(
        decode::mir(&context, &shapes, &mut input),
        Err(CodecError::Invalid)
    );
}

#[test]
fn program_cache_rejects_evaluation_reads_and_invalid_checked_references() {
    use mora_hir::Ty;

    use crate::eval::ConstKey;
    use crate::{
        BlockId, Callee, ConstRead, LocalId, Operand, Place, Projection, Rvalue, StatementKind,
        TerminatorKind,
    };

    let db = TestDb::isolated();
    let project = db.std_project(&[("src/Fixture.mr", "public F(): int => 1;")]);
    let file = project.files(&db)[0];
    let owner = body_owners(&db, file)[0];
    let ids = StdIds::new(&db, project).unwrap();
    let context = validate::Owner::new(&db, &ids, project, file, owner);
    let shapes = context.shapes().unwrap();
    let original = mir(&db, project, file, owner);
    let mut evaluation = original.clone();
    evaluation.bodies[0].blocks[0].statements[0].kind = StatementKind::Assign(
        Place::local(LocalId::RETURN),
        Rvalue::Use(Operand::ConstRead(Box::new(ConstRead {
            project,
            key: ConstKey::Constant { file, owner },
            ty: Ty::UNIT,
        }))),
    );
    assert_eq!(
        encode::mir(&context, &shapes, &mut Encoder::new(4096), &evaluation),
        Err(CodecError::Invalid)
    );

    let mut invalid_local = original.clone();
    let StatementKind::Assign(place, _) = &mut invalid_local.bodies[0].blocks[0].statements[0].kind
    else {
        panic!("the function assigns its return slot")
    };
    place.local = LocalId(u32::MAX);
    let mut invalid_block = original.clone();
    invalid_block.bodies[0].blocks[0].terminator.kind = TerminatorKind::Goto(BlockId(u32::MAX));
    let mut invalid_projection = original.clone();
    let StatementKind::Assign(place, _) =
        &mut invalid_projection.bodies[0].blocks[0].statements[0].kind
    else {
        panic!("the function assigns its return slot")
    };
    place.projections.push(Projection::Field(0));
    let mut invalid_callee = original.clone();
    invalid_callee.bodies[0].blocks[0].terminator.kind = TerminatorKind::Call {
        callee: Callee::Local(1),
        args: Vec::new(),
        dest: None,
        next: None,
    };
    for invalid in [
        invalid_local,
        invalid_block,
        invalid_projection,
        invalid_callee,
    ] {
        let mut out = Encoder::new(4096);
        out.count::<StdBody>(1).unwrap();
        ids.write_file(&mut out, file).unwrap();
        StdIds::write_owner(&mut out, owner).unwrap();
        out.byte(1).unwrap();
        encode::mir(&context, &shapes, &mut out, &invalid).unwrap();
        assert!(matches!(
            StdBodies::decode(&db, project, &out.finish(), 4096),
            Err(CodecError::Invalid)
        ));
    }
}

#[test]
fn a_waiting_record_the_reader_rejects_is_not_written() {
    let db = TestDb::isolated();
    let project = db.std_project(&[
        ("src/Fixture.mr", "public Later(values: int[]): int => 0;"),
        ("src/Other.mr", "public Other(): int => 1;"),
    ]);
    let file = project.files(&db)[0];
    let other = project.files(&db)[1];
    let owner = body_owners(&db, file)[0];
    let wait = waiting(&db, project, file, owner)
        .clone()
        .expect("the owner waits");
    let ids = StdIds::new(&db, project).unwrap();
    let write = |wait: &Waiting| {
        let mut out = Encoder::new(4096);
        encode::waiting(&ids, &mut out, file.id(&db), wait).map(|()| out.finish())
    };
    let bytes = write(&wait).unwrap();
    let mut input = Decoder::new(&bytes, 4096).unwrap();
    assert_eq!(
        decode::waiting(&ids, &mut input, file.id(&db)).unwrap(),
        wait
    );

    let mut longest = wait.clone();
    longest.what = "x".repeat(MAX_WAITING_WHAT);
    assert!(write(&longest).is_ok());
    let mut too_long = wait.clone();
    too_long.what = "x".repeat(MAX_WAITING_WHAT + 1);
    let mut empty = wait.clone();
    empty.what = String::new();
    let mut elsewhere = wait.clone();
    elsewhere.span.file = other.id(&db);
    for (name, invalid) in [
        ("too long", too_long),
        ("empty", empty),
        ("another file", elsewhere),
    ] {
        assert_eq!(write(&invalid), Err(CodecError::Invalid), "{name}");
    }
}

const VALIDATION_BUDGET: usize = 4 * 1024 * 1024;

struct Probe {
    db: TestDb,
    project: Project,
    file: mora_span::SourceFile,
    owner: BodyOwner,
}

impl Probe {
    fn new(source: &str, function: &str) -> Self {
        let db = TestDb::isolated();
        let project = db.std_project(&[("src/Fixture.mr", source)]);
        let file = project.files(&db)[0];
        let item = mora_hir::test_support::item_named(&db, project, file, function);
        Self {
            owner: BodyOwner::Item(item.item),
            db,
            project,
            file,
        }
    }

    fn mir(&self) -> Mir {
        mir(&self.db, self.project, self.file, self.owner).clone()
    }

    fn item(&self, name: &str) -> mora_hir::ItemId {
        mora_hir::test_support::item_named(&self.db, self.project, self.file, name)
    }

    fn check(&self, mir: &Mir, limit: usize) -> Result<(), CodecError> {
        let ids = StdIds::new(&self.db, self.project)?;
        let context = validate::Owner::new(&self.db, &ids, self.project, self.file, self.owner);
        let shapes = context.shapes()?;
        validate::Budget::with_limit(limit).check(&context, &shapes, mir)
    }

    fn encode(&self, mir: &Mir) -> Result<Vec<u8>, CodecError> {
        let ids = StdIds::new(&self.db, self.project)?;
        let context = validate::Owner::new(&self.db, &ids, self.project, self.file, self.owner);
        let shapes = context.shapes()?;
        let mut out = Encoder::new(4096);
        encode::mir(&context, &shapes, &mut out, mir)?;
        Ok(out.finish())
    }

    fn replacing_first_statement(&self, kind: crate::StatementKind) -> Mir {
        let mut wire = self.mir();
        wire.bodies[0].blocks[0].statements[0].kind = kind;
        wire
    }

    fn replacing_terminator(&self, kind: crate::TerminatorKind) -> Mir {
        let mut wire = self.mir();
        wire.bodies[0].blocks[0].terminator.kind = kind;
        wire
    }
}

#[test]
fn validation_rejects_tables_that_disagree_with_the_live_declarations() {
    use crate::{LocalSource, LocalTy, Operand, Place, Rvalue, StatementKind};

    let probe = Probe::new("public F(move value: int): int => value;", "F");
    let original = probe.mir();
    assert_eq!(probe.check(&original, VALIDATION_BUDGET), Ok(()));

    let mut extra_body = original.clone();
    extra_body.bodies.push(original.bodies[0].clone());
    let mut receiver = original.clone();
    receiver.bodies[0].locals[1].source = Some(LocalSource {
        name: "this".into(),
        hir: None,
    });
    let mut renamed = original.clone();
    renamed.bodies[0].locals[1].source.as_mut().unwrap().name = "other".into();
    let mut borrowed = original.clone();
    let LocalTy::Value(ty) = borrowed.bodies[0].locals[1].ty.clone() else {
        panic!("a `move` parameter holds its value")
    };
    borrowed.bodies[0].locals[1].ty = LocalTy::Borrow(crate::BorrowMode::In, ty);
    let mut foreign = original.clone();
    foreign.bodies[0].blocks[0].statements[0].span.file = mora_span::FileId::new(u32::MAX);
    let evaluation = probe.replacing_first_statement(StatementKind::Assign(
        Place::local(crate::LocalId::RETURN),
        Rvalue::Use(Operand::ConstRead(Box::new(crate::ConstRead {
            project: probe.project,
            key: crate::eval::ConstKey::Constant {
                file: probe.file,
                owner: probe.owner,
            },
            ty: mora_hir::Ty::UNIT,
        }))),
    ));
    for (name, invalid) in [
        ("another body count", extra_body),
        ("a receiver the owner lacks", receiver),
        ("another local name", renamed),
        ("another parameter mode", borrowed),
        ("a span of another file", foreign),
        ("an evaluation read", evaluation),
    ] {
        assert_eq!(
            probe.check(&invalid, VALIDATION_BUDGET),
            Err(CodecError::Invalid),
            "{name}"
        );
    }
}

/// A body that agrees with itself but not with its owner's declaration: a
/// caller elsewhere passes what the declaration says, so code generated from
/// the altered locals would disagree with it.
#[test]
fn validation_rejects_a_signature_other_than_the_declared_one() {
    use mora_hir::{Primitive, Ty};

    use crate::{BorrowMode, Const, LocalTy, Operand, Rvalue, StatementKind};

    let long = Ty::Primitive(Primitive::Long);
    let widened = |body: &mut crate::Body| {
        for block in &mut body.blocks {
            for statement in &mut block.statements {
                if let StatementKind::Assign(_, Rvalue::Use(Operand::Const(Const::Int(_, ty)))) =
                    &mut statement.kind
                {
                    *ty = Primitive::Long;
                }
            }
        }
    };

    let probe = Probe::new("public F(move value: int): int => value;", "F");
    let mut both = probe.mir();
    both.bodies[0].locals[0].ty = LocalTy::Value(long.clone());
    both.bodies[0].locals[1].ty = LocalTy::Value(long.clone());
    let returned = Probe::new("public G(): int => 1;", "G");
    let mut ret = returned.mir();
    ret.bodies[0].locals[0].ty = LocalTy::Value(long.clone());
    widened(&mut ret.bodies[0]);
    let method = Probe::new("public struct P { public Get(): int => 1; }", "Get");
    let mut receiver = method.mir();
    let LocalTy::Borrow(BorrowMode::In, this) = receiver.bodies[0].locals[1].ty.clone() else {
        panic!("a method of a struct reads `this` through an `in` borrow")
    };
    receiver.bodies[0].locals[1].ty = LocalTy::Borrow(BorrowMode::Ref, this.clone());
    let mut by_value = method.mir();
    by_value.bodies[0].locals[1].ty = LocalTy::Value(this);
    for (name, probe, invalid) in [
        ("a parameter and return type of their own", &probe, both),
        ("a return type of its own", &returned, ret),
        ("a receiver borrowed for writing", &method, receiver),
        ("a receiver held by value", &method, by_value),
    ] {
        // Each altered body still passes the compiler's own MIR validator.
        assert_eq!(crate::validate(&probe.db, &invalid), Ok(()), "{name}");
        assert_eq!(
            probe.check(&invalid, VALIDATION_BUDGET),
            Err(CodecError::Invalid),
            "{name}"
        );
    }
    assert_eq!(probe.check(&probe.mir(), VALIDATION_BUDGET), Ok(()));
    assert_eq!(returned.check(&returned.mir(), VALIDATION_BUDGET), Ok(()));
    assert_eq!(method.check(&method.mir(), VALIDATION_BUDGET), Ok(()));
}

#[test]
fn validation_bounds_places_and_types_before_the_checked_validator_runs() {
    use mora_hir::{Primitive, TupleElem, Ty, Unsupported};

    use crate::{LocalTy, Operand, Place, Projection, Rvalue, StatementKind};

    // The types go in a local function's return slot: the owner's own is
    // compared with its declaration first.
    let probe = Probe::new("public F(): int { G(): int => 1; return G(); }", "F");
    let tuple = |elems: usize, name: usize| {
        Ty::Tuple(
            (0..elems)
                .map(|_| TupleElem {
                    name: Some("n".repeat(name)),
                    ty: Ty::String,
                })
                .collect(),
        )
    };
    let unsupported = |parts: Vec<Ty>| {
        Ty::Unsupported(Unsupported {
            construct: mora_hir::Construct::Array,
            item: None,
            parts,
        })
    };
    let nested = (0..32).fold(Ty::String, |ty, _| tuple(1, 0).with_part(ty));
    for (name, ty) in [
        ("too many elements", tuple(1025, 0)),
        ("heavy elements", tuple(40, 30)),
        ("too many parts", unsupported(vec![Ty::String; 1025])),
        ("heavy parts", unsupported(vec![tuple(30, 0); 40])),
        ("too deep", nested),
    ] {
        let mut wire = probe.mir();
        wire.bodies[1].locals[0].ty = LocalTy::Value(ty);
        assert_eq!(
            probe.check(&wire, VALIDATION_BUDGET),
            Err(CodecError::Limit),
            "{name}"
        );
    }

    let long_place = Place {
        local: crate::LocalId::RETURN,
        projections: vec![Projection::Deref; 33],
    };
    let mut wire = probe.mir();
    wire.bodies[1].blocks[0].statements[0].kind = StatementKind::Assign(
        Place::local(crate::LocalId::RETURN),
        Rvalue::Use(Operand::Copy(long_place)),
    );
    assert_eq!(
        probe.check(&wire, VALIDATION_BUDGET),
        Err(CodecError::Limit)
    );
    let mut small = probe.mir();
    small.bodies[1].locals[0].ty = LocalTy::Value(Ty::Primitive(Primitive::Int));
    assert_eq!(probe.check(&small, VALIDATION_BUDGET), Ok(()));
}

trait WithPart {
    fn with_part(self, part: mora_hir::Ty) -> mora_hir::Ty;
}

impl WithPart for mora_hir::Ty {
    /// A one-element tuple of `part`, for building a deeply nested type.
    fn with_part(self, part: mora_hir::Ty) -> mora_hir::Ty {
        let mora_hir::Ty::Tuple(mut elems) = self else {
            panic!("a tuple")
        };
        elems[0].ty = part;
        mora_hir::Ty::Tuple(elems)
    }
}

#[test]
fn validation_charges_every_reference_and_stops_when_the_budget_is_spent() {
    use mora_hir::Primitive;

    let probe = Probe::new("public F(): int { G(): int => 1; return G(); }", "F");
    let mut wire = probe.mir();
    assert!(wire.bodies.len() > 1);
    let local = wire.bodies[0].locals[0].clone();
    wire.bodies[0].locals.extend([local.clone(), local]);
    let scalar = [
        Const::Int(5, Primitive::Int),
        Const::Int(7, Primitive::Byte),
        Const::Real(1.5_f64.to_bits(), Primitive::Double),
        Const::Real(2.5_f32.to_bits().into(), Primitive::Float),
        Const::Bool(true),
        Const::Char('c'),
        Const::String(std::sync::Arc::from("text")),
        Const::Unit,
    ];
    rich_body(&mut wire.bodies[0], scalar);

    let mut needed = 0;
    while probe.check(&wire, needed) == Err(CodecError::Limit) {
        needed += 1;
    }
    assert!(needed > 100, "{needed}");
    assert_eq!(
        probe.check(&wire, VALIDATION_BUDGET),
        probe.check(&wire, needed)
    );
    assert_eq!(probe.check(&wire, needed), Err(CodecError::Invalid));
}

#[test]
fn validation_checks_aggregates_and_initializer_callees_against_their_structs() {
    use crate::{AggregateKind, Callee, Place, Rvalue, StatementKind, TerminatorKind};

    let probe = Probe::new(
        "public struct S { public A: int; public B: int = 3; } public F(): int => 1;",
        "F",
    );
    let strukt = probe.item("S");
    let aggregate = probe.replacing_first_statement(StatementKind::Assign(
        Place::local(crate::LocalId::RETURN),
        Rvalue::Aggregate(AggregateKind::Struct(strukt), Vec::new()),
    ));
    let call = |field| {
        probe.replacing_terminator(TerminatorKind::Call {
            callee: Callee::Initializer(strukt, field),
            args: Vec::new(),
            dest: None,
            next: None,
        })
    };
    for (name, invalid) in [
        ("fields missing", aggregate),
        ("no such field", call(9)),
        ("a field without an initializer", call(0)),
    ] {
        assert_eq!(
            probe.check(&invalid, VALIDATION_BUDGET),
            Err(CodecError::Invalid),
            "{name}"
        );
    }
}

#[test]
fn validation_bounds_the_names_of_nested_local_functions() {
    let at = |outer: usize, inner: &str, twice: bool| {
        let second = if twice {
            format!("{{ {inner}(): int => 2; }}")
        } else {
            String::new()
        };
        let source = format!(
            "public {name}(): int {{ {{ {inner}(): int => 1; }} {second} return 0; }}",
            name = "A".repeat(outer),
        );
        Probe::new(&source, &"A".repeat(outer))
    };
    let prefix = Probe::new("public A(): int => 1;", "A")
        .owner_name_len()
        .saturating_sub(1);
    let owner = |len: usize| len.saturating_sub(prefix);
    assert_eq!(
        at(owner(600), "L", false).shapes_error(),
        Some(CodecError::Limit)
    );
    let inner = "L".repeat(40);
    let fits = at(owner(470), &inner, false);
    assert_eq!(fits.shapes_error(), None);
    assert_eq!(
        at(owner(480), &inner, false).shapes_error(),
        Some(CodecError::Limit)
    );
    let exact = at(owner(511 - 41), &inner, true);
    assert_eq!(exact.shapes_error(), Some(CodecError::Limit));
    let roomy = at(owner(300), &inner, true);
    assert_eq!(roomy.shapes_error(), None);
    assert!(roomy.shape_names().last().unwrap().ends_with("#2"));
}

impl Probe {
    fn owner_name_len(&self) -> usize {
        mora_hir::owner_name(&self.db, self.project, self.file, self.owner).len()
    }

    fn shapes_error(&self) -> Option<CodecError> {
        let ids = StdIds::new(&self.db, self.project).unwrap();
        let context = validate::Owner::new(&self.db, &ids, self.project, self.file, self.owner);
        context.shapes().err()
    }

    fn shape_names(&self) -> Vec<String> {
        let ids = StdIds::new(&self.db, self.project).unwrap();
        let context = validate::Owner::new(&self.db, &ids, self.project, self.file, self.owner);
        context
            .shapes()
            .unwrap()
            .into_iter()
            .map(|shape| shape.name)
            .collect()
    }
}

#[test]
fn encoding_refuses_references_the_reader_would_reject() {
    use crate::{AggregateKind, Callee, Place, Rvalue, StatementKind, TerminatorKind};

    let probe = Probe::new(
        "public struct S { public A: int; } public F(): int => 1;",
        "F",
    );
    let strukt = probe.item("S");
    let function = probe.item("F");
    let aggregate = probe.replacing_first_statement(StatementKind::Assign(
        Place::local(crate::LocalId::RETURN),
        Rvalue::Aggregate(AggregateKind::Struct(function), Vec::new()),
    ));
    let call = |callee| {
        probe.replacing_terminator(TerminatorKind::Call {
            callee,
            args: Vec::new(),
            dest: None,
            next: None,
        })
    };
    for (name, invalid) in [
        ("an aggregate of a function", aggregate),
        ("a call of a struct", call(Callee::Item(strukt))),
        (
            "an initializer of a function",
            call(Callee::Initializer(function, 0)),
        ),
    ] {
        assert_eq!(probe.encode(&invalid), Err(CodecError::Invalid), "{name}");
    }
    assert!(probe.encode(&call(Callee::Item(function))).is_ok());
}

#[test]
fn records_must_come_in_the_files_live_order() {
    let db = TestDb::isolated();
    let project = db.std_project(&[
        ("src/Fixture.mr", "public F(): int => 1;"),
        ("src/Other.mr", "public G(): int => 2;"),
    ]);
    let limit = 1024 * 1024;
    let mut payload = StdBodies::encode(&db, project, limit).unwrap();
    assert!(StdBodies::decode(&db, project, &payload, limit).is_ok());
    payload[4..8].copy_from_slice(&1_u32.to_le_bytes());
    assert_eq!(
        StdBodies::decode(&db, project, &payload, limit).err(),
        Some(CodecError::Invalid)
    );
}
