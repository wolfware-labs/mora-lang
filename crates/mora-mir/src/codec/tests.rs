//! Checked standard library body tables across independent databases.

use mora_hir::test_support::TestDb;
use mora_hir::{body, body_owners};
use mora_span::Project;

use super::*;
use crate::{mir, waiting};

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

#[test]
fn wire_preserves_every_scalar_and_operator_without_narrowing() {
    use std::sync::Arc;

    use mora_hir::{Primitive, Ty};

    use crate::{
        AggregateKind, BinOp, Block, BlockId, BorrowMode, Callee, CastKind, Const, LocalId,
        Operand, Place, Projection, Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
        UnOp,
    };

    let db = TestDb::isolated();
    let project = db.std_project(&[("src/Fixture.mr", "public F(): int => 1;")]);
    let file = project.files(&db)[0];
    let owner = body_owners(&db, file)[0];
    let ids = StdIds::new(&db, project).unwrap();
    let context = validate::Owner::new(&db, &ids, project, file, owner);
    let shapes = context.shapes().unwrap();
    let mut wire = mir(&db, project, file, owner).clone();
    let span = wire.bodies[0].span;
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
    let block = &mut wire.bodies[0].blocks[0];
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
    wire.bodies[0].blocks.extend(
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
