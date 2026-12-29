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
fn cached_std_constants_keep_the_first_input_on_repeat() {
    let db = TestDb::isolated();
    let decode = |source: &str| {
        let producer = TestDb::isolated();
        let files = [("src/Fixture.mr", source)];
        let std = producer.std_project(&files);
        let bytes = StdBodies::encode(&producer, std, 1024 * 1024).unwrap();
        StdBodies::decode(&db, db.std_project(&files), &bytes, 1024 * 1024).unwrap()
    };
    let first = decode("public const N: int = 1;");
    let second = decode("public const N: int = 2;");
    assert_ne!(first.project, second.project);
    first.provide_values(&db);
    first.provide_values(&db);
    second.provide_values(&db);
    let input = crate::eval::StdValues::get(&db);
    assert_eq!(input.project(&db), first.project);
    assert_eq!(input.values(&db), &first.values);
    assert_eq!(const_values(&db, second.project), &second.values);
}

#[test]
fn cached_std_constants_provided_late_leave_the_evaluated_values_in_place() {
    let producer = TestDb::isolated();
    let consumer = TestDb::isolated();
    let files = [("src/Fixture.mr", "public const Pair: (int, int) = (1, 2);")];
    let source = producer.std_project(&files);
    let bytes = StdBodies::encode(&producer, source, 1024 * 1024).unwrap();
    let std = consumer.std_project(&files);
    let evaluated = const_values(&consumer, std);
    let bodies = StdBodies::decode(&consumer, std, &bytes, 1024 * 1024).unwrap();
    assert_eq!(evaluated, &bodies.values);
    bodies.provide_values(&consumer);
    assert!(std::ptr::eq(evaluated, const_values(&consumer, std)));
}

#[test]
fn constants_rebind_to_the_declared_keys_and_values() {
    use crate::eval::{ConstKey, Evaluated, const_values, constants};
    use mora_hir::test_support::item_named;

    let files = [
        (
            "src/Scalars.mr",
            r#"
            public const Number: int = 42;
            public const Text: string = "answer";
            public const Pair: (int, bool) = (Number, true);
            public const Pending: int = default;
        "#,
        ),
        (
            "src/Structs.mr",
            r#"
            public struct Inner {
                public const K: int = 7;
                public X: int = K;
            }
            public struct Outer { public Part: Inner; }
            public const Nested: Outer = new Outer { Part = new Inner {} };
        "#,
        ),
    ];
    let producer = TestDb::isolated();
    let first = producer.std_project(&files);
    let bytes = StdBodies::encode(&producer, first, 1024 * 1024).unwrap();
    let consumer = TestDb::isolated();
    consumer.file("src/Before.mr", "");
    let second = consumer.std_project(&files);
    for (db, project) in [(&producer, first), (&consumer, second)] {
        let table = StdBodies::decode(db, project, &bytes, 1024 * 1024).unwrap();
        let files = project.files(db);
        let mut keys: Vec<_> = files.iter().flat_map(|&file| constants(db, file)).collect();
        keys.push(ConstKey::Initializer {
            item: item_named(db, project, files[1], "Inner"),
            field: 0,
        });
        assert_eq!(keys.len(), 7);
        let evaluated = const_values(db, project);
        assert!(matches!(evaluated.get(keys[3]), Some(Evaluated::Later(_))));
        for key in keys {
            let expected = evaluated.get(key).unwrap();
            assert_eq!(table.values.get(key), Some(expected), "{key:?}");
        }
    }
}

#[test]
fn encoder_refuses_a_value_or_wait_it_cannot_decode() {
    use crate::lower::later::Later;
    use crate::{AggregateKind, ConstAggregate, ConstValue};
    use mora_hir::test_support::item_named;
    use mora_hir::{Milestone, Primitive, Ty};

    let db = TestDb::isolated();
    let project = db.std_project(&[(
        "src/P.mr",
        "public struct P { public X: bool; public Y: bool; }",
    )]);
    let ids = StdIds::new(&db, project).unwrap();
    let p = item_named(&db, project, project.files(&db)[0], "P");
    let boolean = ConstValue::Scalar(Const::Bool(true));
    let tuple =
        ConstAggregate::new(AggregateKind::Tuple, vec![boolean.clone(), boolean.clone()]).unwrap();
    let wait = |what| {
        Evaluated::Later(Later {
            what,
            milestone: Milestone::new(2, 1),
        })
    };
    let int = Ty::Primitive(Primitive::Int);
    for (case, ty, evaluated) in [
        ("empty wait", int.clone(), Some(wait(String::new()))),
        ("long wait", int.clone(), Some(wait("x".repeat(1025)))),
        (
            "tuple for struct",
            Ty::Struct(p),
            Some(Evaluated::Value(ConstValue::Aggregate(tuple.into()))),
        ),
        (
            "wrong primitive",
            int.clone(),
            Some(Evaluated::Value(boolean)),
        ),
        ("missing", int.clone(), None),
        ("failed", int, Some(Evaluated::Failed(None))),
    ] {
        let mut out = Encoder::new(4096);
        assert_eq!(
            encode::constant(&ids, &mut out, || Some(ty), evaluated.as_ref()),
            Err(CodecError::Invalid),
            "{case}"
        );
    }
}

#[test]
fn constants_reject_incorrect_keys_counts_and_shapes() {
    let db = TestDb::isolated();
    let project = db.std_project(&[(
        "src/Flags.mr",
        "public const A: bool = true; public const B: bool = false;",
    )]);
    let file = project.files(&db)[0];
    let owners = body_owners(&db, file);
    let ids = StdIds::new(&db, project).unwrap();
    let limit = 1024 * 1024;
    let bytes = StdBodies::encode(&db, project, limit).unwrap();
    let record = |owner, scalar: &[u8]| {
        let mut out = Encoder::new(limit);
        ids.write_file(&mut out, file).unwrap();
        StdIds::write_owner(&mut out, owner).unwrap();
        out.byte(1).unwrap();
        out.byte(0).unwrap();
        for &byte in scalar {
            out.byte(byte).unwrap();
        }
        out.finish()
    };
    let first = record(owners[0], &[2, 1]);
    let second = record(owners[1], &[2, 0]);
    let suffix = |records: &[&[u8]]| {
        let mut out = (records.len() as u32).to_le_bytes().to_vec();
        for bytes in records {
            out.extend_from_slice(bytes);
        }
        out
    };
    let prefix = bytes
        .strip_suffix(suffix(&[&first, &second]).as_slice())
        .unwrap();
    let missing = record(BodyOwner::TopLevel, &[2, 0]);
    let unit = record(owners[1], &[5]);
    for (reason, tail) in [
        ("undeclared", suffix(&[&first, &missing])),
        ("repeated", suffix(&[&first, &first])),
        ("wrong order", suffix(&[&second, &first])),
        ("too few", suffix(&[&first])),
        ("too many", suffix(&[&first, &second, &first])),
        ("wrong scalar", suffix(&[&first, &unit])),
    ] {
        let bad = [prefix, &tail].concat();
        assert_eq!(
            StdBodies::decode(&db, project, &bad, limit).err(),
            Some(CodecError::Invalid),
            "{reason}"
        );
    }
}

#[test]
fn constants_reject_a_record_from_another_file() {
    let db = TestDb::isolated();
    let project = db.std_project(&[
        ("src/A.mr", "public const A: bool = true;"),
        ("src/B.mr", "public const B: bool = false;"),
    ]);
    let keys = value_keys(&db, project);
    assert_eq!(keys.len(), 2);
    let first = keys[0];
    let second = keys[1];
    assert_ne!(first.file(), second.file());
    assert_eq!(first.owner(&db), second.owner(&db));

    let limit = 1024 * 1024;
    let bytes = StdBodies::encode(&db, project, limit).unwrap();
    let ids = StdIds::new(&db, project).unwrap();
    let values = const_values(&db, project);
    let records = |first_file| {
        let mut out = Encoder::new(limit);
        out.index(keys.len()).unwrap();
        for (file, key) in [(first_file, first), (second.file(), second)] {
            ids.write_file(&mut out, file).unwrap();
            StdIds::write_owner(&mut out, key.owner(&db)).unwrap();
            encode::constant(
                &ids,
                &mut out,
                || key_ty(&db, project, key),
                values.get(key),
            )
            .unwrap();
        }
        out.finish()
    };
    let prefix = bytes
        .strip_suffix(records(first.file()).as_slice())
        .unwrap();
    let bad = [prefix, &records(second.file())].concat();
    assert_eq!(
        StdBodies::decode(&db, project, &bad, limit).err(),
        Some(CodecError::Invalid)
    );
}

#[test]
fn constants_reject_wrong_values() {
    use crate::{AggregateKind, ConstAggregate, ConstValue};
    use mora_hir::Primitive;
    use mora_hir::test_support::item_named;

    let db = TestDb::isolated();
    let project = db.std_project(&[(
        "src/Values.mr",
        r#"
        public struct P { public X: bool; }
        public struct Q { public X: bool; }
        public const Small: byte = 1;
        public const Number: int = 2;
        public const Long: (bool, bool) = (true, false);
        public const Short: (bool, bool) = (false, true);
        public const Unit: () = ();
        public const Other: P = new P { X = true };
        public const Missing: P = new P { X = false };
        public const Extra: P = new P { X = true };
        public const EmptyWait: int = default;
        public const LongWait: int = default;
        public const UnknownTag: int = default;
    "#,
    )]);
    let file = project.files(&db)[0];
    let ids = StdIds::new(&db, project).unwrap();
    let p = AggregateKind::Struct(item_named(&db, project, file, "P"));
    let q = AggregateKind::Struct(item_named(&db, project, file, "Q"));
    let limit = 4096;
    let value = |part| {
        let mut out = Encoder::new(limit);
        out.byte(1).unwrap();
        encode::value(&ids, &mut out, &part).unwrap();
        out.finish()
    };
    let aggregate = |kind, count| {
        let parts = vec![ConstValue::Scalar(Const::Bool(true)); count];
        let aggregate = ConstAggregate::new(kind, parts).unwrap();
        value(ConstValue::Aggregate(aggregate.into()))
    };
    let wait = |what: &str| {
        let mut out = Encoder::new(limit);
        out.byte(0).unwrap();
        out.text(what).unwrap();
        out.byte(2).unwrap();
        out.byte(1).unwrap();
        out.finish()
    };
    let mut unknown = wait("wait");
    unknown[0] = 2;
    let cases = [
        (
            "byte overflow",
            value(ConstValue::Scalar(Const::Int(300, Primitive::Byte))),
        ),
        (
            "real as int",
            value(ConstValue::Scalar(Const::Real(0, Primitive::Int))),
        ),
        ("long tuple", aggregate(AggregateKind::Tuple, 3)),
        ("short tuple", aggregate(AggregateKind::Tuple, 1)),
        ("tuple for unit", aggregate(AggregateKind::Tuple, 0)),
        ("other struct", aggregate(q, 1)),
        ("missing field", aggregate(p, 0)),
        ("extra field", aggregate(p, 2)),
        ("empty wait", wait("")),
        ("long wait", wait(&"x".repeat(1025))),
        ("unknown tag", unknown),
    ];
    let keys = value_keys(&db, project);
    assert_eq!(keys.len(), cases.len());
    for (key, (case, bytes)) in keys.into_iter().zip(cases) {
        let ty = key_ty(&db, project, key).unwrap();
        let mut reader = Decoder::new(&bytes, limit).unwrap();
        assert_eq!(
            decode::constant(&ids, &mut reader, || Some(ty)),
            Err(CodecError::Invalid),
            "{case}"
        );
    }
}

#[test]
fn constants_reject_a_value_one_level_past_the_depth_limit() {
    use crate::eval::MAX_VALUE_DEPTH;
    use mora_hir::Ty;
    use mora_hir::test_support::{item_named, struct_chain_with_initializers};

    let db = TestDb::isolated();
    let text = struct_chain_with_initializers(257);
    let project = db.std_project(&[("src/Chain.mr", &text)]);
    let file = project.files(&db)[0];
    let ids = StdIds::new(&db, project).unwrap();
    let limit = 1024 * 1024;
    let ty = |n| Ty::Struct(item_named(&db, project, file, &format!("P{n}")));
    let mut out = Encoder::new(limit);
    for n in (0..257).rev() {
        out.byte(2).unwrap();
        ids.write_type(&mut out, &ty(n)).unwrap();
        out.index(1).unwrap();
    }
    out.byte(0).unwrap();
    out.byte(5).unwrap();
    let bytes = out.finish();
    let mut reader = Decoder::new(&bytes, limit).unwrap();
    assert_eq!(
        decode::value(&ids, &mut reader, &ty(256), MAX_VALUE_DEPTH),
        Err(CodecError::Invalid)
    );
    let mut reader = Decoder::new(&bytes, limit).unwrap();
    assert_eq!(reader.byte().unwrap(), 2);
    assert_eq!(ids.read_type(&mut reader).unwrap(), ty(256));
    assert_eq!(reader.index().unwrap(), 1);
    let at_limit = decode::value(&ids, &mut reader, &ty(255), MAX_VALUE_DEPTH).unwrap();
    assert_eq!(at_limit.size().depth(), 256);
    reader.finish().unwrap();
}

#[test]
fn constants_refuse_a_failed_evaluation() {
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/Fixture.mr", "public const Bad: int = 1 / 0;")]);
    assert_eq!(
        StdBodies::encode(&db, project, 1024 * 1024).err(),
        Some(CodecError::Invalid)
    );
}

#[test]
fn constants_refuse_an_initializer_the_read_graph_does_not_reach() {
    let db = TestDb::isolated();
    let project = db.std_project(&[(
        "src/Fixture.mr",
        "public struct P { public Y: int = 3; } public Create(): P => new P {};",
    )]);
    assert_eq!(
        StdBodies::encode(&db, project, 1024 * 1024).err(),
        Some(CodecError::Invalid)
    );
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
        public const Origin: P = new P { X = 1 };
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

const READS: &str = "
    public const Pair: (int, int) = (1, 2);
    public const Other: (int, bool) = (1, true);
    public Pick(p: (int, int) = (3, 4)): (int, int) => p;
    public Get(): (int, int) => Pair;
    public Omit(): (int, int) => Pick();
";

fn reading(probe: &Probe, key: crate::eval::ConstKey) -> Mir {
    use crate::{ConstRead, LocalId, Operand, Place, Rvalue, StatementKind};
    let ty = probe.mir().bodies[0].locals[0].ty.ty().clone();
    let read = ConstRead {
        project: probe.project,
        key,
        ty,
    };
    probe.replacing_first_statement(StatementKind::Assign(
        Place::local(LocalId::RETURN),
        Rvalue::Use(Operand::ConstRead(Box::new(read))),
    ))
}

#[test]
fn a_cached_body_keeps_its_constant_read() {
    use crate::eval::ConstKey;
    let probe = Probe::new(READS, "Get");
    let file = probe.file;
    let owner = BodyOwner::Item(probe.item("Pick").item);
    let default = body(&probe.db, file, owner).defaults[0].1;
    let ids = StdIds::new(&probe.db, probe.project).unwrap();
    let context = validate::Owner::new(&probe.db, &ids, probe.project, file, probe.owner);
    let shapes = context.shapes().unwrap();
    for key in [
        ConstKey::Constant {
            file,
            owner: BodyOwner::Item(probe.item("Pair").item),
        },
        ConstKey::Default {
            file,
            owner,
            default,
        },
    ] {
        let expected = reading(&probe, key);
        let bytes = probe.encode(&expected).unwrap();
        let mut input = Decoder::new(&bytes, 4096).unwrap();
        let decoded = decode::mir(&context, &shapes, &mut input).unwrap();
        input.finish().unwrap();
        assert_eq!(decoded, expected);
        assert_eq!(probe.check(&decoded, VALIDATION_BUDGET), Ok(()));
    }
    let second = TestDb::isolated();
    second.file("src/Before.mr", "");
    let consumer = second.std_project(&[("src/Fixture.mr", READS)]);
    assert_rebound(&probe.db, probe.project, &second, consumer);
}

#[test]
fn a_cached_constant_read_of_another_body_is_refused() {
    use crate::eval::ConstKey;
    let probe = Probe::new(READS, "Get");
    let file = probe.file;
    let ids = StdIds::new(&probe.db, probe.project).unwrap();
    let context = validate::Owner::new(&probe.db, &ids, probe.project, file, probe.owner);
    let shapes = context.shapes().unwrap();
    let owner = BodyOwner::Item(probe.item("Pick").item);
    let hir = body(&probe.db, file, owner);
    let other_type = ConstKey::Constant {
        file,
        owner: BodyOwner::Item(probe.item("Other").item),
    };
    assert_eq!(
        probe.check(&reading(&probe, other_type), VALIDATION_BUDGET),
        Err(CodecError::Invalid)
    );
    for key in [
        ConstKey::Constant {
            file,
            owner: BodyOwner::Item(probe.item("Pair").item),
        },
        ConstKey::Default {
            file,
            owner,
            default: hir.defaults[0].1,
        },
    ] {
        let bytes = probe.encode(&reading(&probe, key)).unwrap();
        let mut prefix = Encoder::new(64);
        prefix.byte(3).unwrap();
        prefix
            .byte(u8::from(matches!(key, ConstKey::Default { .. })))
            .unwrap();
        ids.write_file(&mut prefix, file).unwrap();
        StdIds::write_owner(&mut prefix, key.owner(&probe.db)).unwrap();
        let prefix = prefix.finish();
        let start = bytes
            .windows(prefix.len())
            .position(|part| part == prefix)
            .unwrap();
        let end = start + prefix.len();
        let mut altered = bytes.clone();
        let mut other = Encoder::new(64);
        StdIds::write_owner(&mut other, probe.owner).unwrap();
        let other = other.finish();
        altered[end - other.len()..end].copy_from_slice(&other);
        let invalid = |payload: &[u8]| {
            let mut input = Decoder::new(payload, 4096).unwrap();
            assert_eq!(
                decode::mir(&context, &shapes, &mut input),
                Err(CodecError::Invalid)
            );
        };
        invalid(&altered);
        altered[end - 4..end].fill(255);
        invalid(&altered);
        if matches!(key, ConstKey::Default { .. }) {
            let mut bad = bytes;
            let mut expr = Encoder::new(64);
            StdIds::write_expr(&mut expr, hir, hir.root.unwrap()).unwrap();
            bad[end..end + 4].copy_from_slice(&expr.finish());
            invalid(&bad);
            bad[end..end + 4].fill(255);
            invalid(&bad);
        }
    }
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
        out.count::<(ConstKey, Evaluated)>(0).unwrap();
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

    // The search below ends only for a table the default budget lets through.
    assert_ne!(
        probe.check(&wire, VALIDATION_BUDGET),
        Err(CodecError::Limit)
    );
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

impl Probe {
    /// What the reader makes of a table whose only record is `mir`, written
    /// by the encoder's own writer, which checks nothing of the references.
    fn decode(&self, mir: &Mir) -> Result<StdBodies, CodecError> {
        let ids = StdIds::new(&self.db, self.project)?;
        let context = validate::Owner::new(&self.db, &ids, self.project, self.file, self.owner);
        let shapes = context.shapes()?;
        let mut out = Encoder::new(1 << 16);
        out.count::<StdBody>(1)?;
        ids.write_file(&mut out, self.file)?;
        StdIds::write_owner(&mut out, self.owner)?;
        out.byte(1)?;
        encode::mir(&context, &shapes, &mut out, mir)?;
        out.count::<(ConstKey, Evaluated)>(0)?;
        StdBodies::decode(&self.db, self.project, &out.finish(), 1 << 16)
    }

    /// Both ways a table can reach the validator, each of which must refuse
    /// `mir` with an error and never a panic.
    fn assert_refused(&self, name: &str, mir: &Mir) {
        assert_eq!(
            self.check(mir, VALIDATION_BUDGET),
            Err(CodecError::Invalid),
            "check: {name}"
        );
        assert_eq!(
            self.decode(mir).err(),
            Some(CodecError::Invalid),
            "decode: {name}"
        );
    }
}

/// The checks the reader's own bounds pass leaves to the compiler's MIR
/// validator: nothing between decoding and that validator indexes with these
/// values, and each payload is still refused.
#[test]
fn references_out_of_bounds_or_of_the_wrong_kind_are_refused_by_the_checked_validator() {
    use mora_hir::Primitive;

    use crate::{BlockId, Callee, LocalId, Operand, Place, Rvalue, StatementKind, TerminatorKind};

    let probe = Probe::new("public F(): int => 1;", "F");
    let function = probe.item("F");
    let ret = Place::local(LocalId::RETURN);
    let assign = |value| StatementKind::Assign(ret.clone(), value);
    let constant = |value| Rvalue::Use(Operand::Const(value));
    let at = |bad: u32| BlockId(bad);

    let statements = [
        (
            "a storage start of a missing local",
            StatementKind::StorageLive(LocalId(99)),
        ),
        (
            "a storage end of a missing local",
            StatementKind::StorageDead(LocalId(u32::MAX)),
        ),
        (
            "a place of a missing local",
            StatementKind::Assign(Place::local(LocalId(7)), constant(Const::Unit)),
        ),
        (
            "an integer beyond its type",
            assign(constant(Const::Int(
                i128::from(i32::MAX) + 1,
                Primitive::Int,
            ))),
        ),
        (
            "an integer of a type that is not an integer",
            assign(constant(Const::Int(1, Primitive::Double))),
        ),
        (
            "a real of a type that is not a float",
            assign(constant(Const::Real(0, Primitive::Int))),
        ),
        (
            "an integer beyond its type in an operation",
            assign(Rvalue::Binary(
                crate::BinOp::Add,
                Operand::Const(Const::Int(i128::MAX, Primitive::Int)),
                Operand::Const(Const::Int(1, Primitive::Int)),
            )),
        ),
    ];
    for (name, kind) in statements {
        probe.assert_refused(name, &probe.replacing_first_statement(kind));
    }

    let terminators = [
        ("a goto of a missing block", TerminatorKind::Goto(at(9))),
        (
            "a switch to a missing block",
            TerminatorKind::Switch {
                discr: Operand::Const(Const::Bool(true)),
                targets: vec![(Const::Bool(true), at(9))],
                otherwise: at(0),
            },
        ),
        (
            "a switch with no block to fall to",
            TerminatorKind::Switch {
                discr: Operand::Const(Const::Bool(true)),
                targets: vec![(Const::Bool(true), at(0))],
                otherwise: at(u32::MAX),
            },
        ),
        (
            "a switch on an integer beyond its type",
            TerminatorKind::Switch {
                discr: Operand::Const(Const::Int(1, Primitive::Int)),
                targets: vec![(Const::Int(i128::MAX, Primitive::Int), at(0))],
                otherwise: at(0),
            },
        ),
        (
            "a call continuing in a missing block",
            TerminatorKind::Call {
                callee: Callee::Item(function),
                args: Vec::new(),
                dest: None,
                next: Some(at(9)),
            },
        ),
    ];
    for (name, kind) in terminators {
        probe.assert_refused(name, &probe.replacing_terminator(kind));
    }
    assert_eq!(
        probe.check(&probe.mir(), VALIDATION_BUDGET),
        Ok(()),
        "the untouched table passes"
    );
}

#[test]
fn an_aggregate_of_the_wrong_shape_is_refused_by_the_checked_validator() {
    use crate::{AggregateKind, Operand, Place, Rvalue, StatementKind};

    let probe = Probe::new(
        "public struct P(Id: int); public struct S { public A: int; public B: int; } \
         public F(): int => 1;",
        "F",
    );
    let aggregate = |item, operands| {
        probe.replacing_first_statement(StatementKind::Assign(
            Place::local(crate::LocalId::RETURN),
            Rvalue::Aggregate(AggregateKind::Struct(item), operands),
        ))
    };
    let one = || Operand::Const(Const::Int(1, mora_hir::Primitive::Int));
    for (name, invalid) in [
        (
            "a positional struct",
            aggregate(probe.item("P"), vec![one()]),
        ),
        (
            "a struct short of a field",
            aggregate(probe.item("S"), vec![one()]),
        ),
        (
            "a struct with a field too many",
            aggregate(probe.item("S"), vec![one(), one(), one()]),
        ),
    ] {
        assert_eq!(
            probe.check(&invalid, VALIDATION_BUDGET),
            Err(CodecError::Invalid),
            "{name}"
        );
    }
}

#[test]
fn a_body_of_another_name_or_span_is_refused_alone() {
    use mora_span::{Span, TextRange, TextSize};

    let probe = Probe::new("public F(): int => 1;", "F");
    let mut renamed = probe.mir();
    renamed.bodies[0].name = "G".into();
    probe.assert_refused("another name", &renamed);

    let mut moved = probe.mir();
    let span = moved.bodies[0].span;
    moved.bodies[0].span = Span::new(span.file, TextRange::empty(TextSize::new(1 << 20)));
    assert_ne!(moved.bodies[0].span, span);
    probe.assert_refused("another span", &moved);
}

#[test]
fn a_record_of_another_local_function_is_refused_by_the_reader() {
    let probe = Probe::new("public F(): int { G(): int => 1; return G(); }", "F");
    let ids = StdIds::new(&probe.db, probe.project).unwrap();
    let context = validate::Owner::new(&probe.db, &ids, probe.project, probe.file, probe.owner);
    let mut shapes = context.shapes().unwrap();
    let mut out = Encoder::new(1 << 16);
    encode::mir(&context, &shapes, &mut out, &probe.mir()).unwrap();
    let bytes = out.finish();
    let read = |shapes: &[validate::Shape<'_>]| {
        decode::mir(
            &context,
            shapes,
            &mut Decoder::new(&bytes, 1 << 16).unwrap(),
        )
    };
    assert!(read(&shapes).is_ok());

    let (local, parent) = shapes[1].local.expect("a local function has its local");
    assert_eq!(parent, None);
    shapes[1].local = Some((local, Some(0)));
    assert_eq!(read(&shapes), Err(CodecError::Invalid), "another parent");
    shapes[1].local = None;
    assert_eq!(read(&shapes), Err(CodecError::Invalid), "no local");
    shapes[1].local = Some((local, parent));
    shapes[0].local = Some((local, None));
    assert_eq!(
        read(&shapes),
        Err(CodecError::Invalid),
        "a local for the owner"
    );
}

#[test]
fn names_at_and_one_past_the_limit_are_told_apart() {
    const MAX: usize = 512;
    let prefix = Probe::new("public A(): int => 1;", "A")
        .owner_name_len()
        .saturating_sub(1);
    let owner = |len: usize| len.saturating_sub(prefix);
    let alone = |len: usize| {
        let name = "A".repeat(owner(len));
        let probe = Probe::new(&format!("public {name}(): int => 1;"), &name);
        assert_eq!(probe.owner_name_len(), len);
        probe
    };
    assert_eq!(alone(MAX).shapes_error(), None);
    assert_eq!(alone(MAX + 1).shapes_error(), Some(CodecError::Limit));

    // The local function `L...` of an owner of `outer` characters is named
    // `<owner>.<local>`, and a second one of the same name gets `#2`.
    let local = "L".repeat(40);
    let with = |outer: usize, twice: bool| {
        let name = "A".repeat(owner(outer));
        let second = if twice {
            format!("{{ {local}(): int => 2; }}")
        } else {
            String::new()
        };
        Probe::new(
            &format!("public {name}(): int {{ {{ {local}(): int => 1; }} {second} return 0; }}"),
            &name,
        )
    };
    let base = MAX - 1 - local.len();
    assert_eq!(with(base, false).shapes_error(), None, "exactly the limit");
    assert_eq!(
        with(base, false).shape_names().last().map(String::len),
        Some(MAX)
    );
    assert_eq!(
        with(base + 1, false).shapes_error(),
        Some(CodecError::Limit),
        "one past the limit"
    );
    // The `#2` of the second takes two more.
    assert_eq!(with(base - 2, true).shapes_error(), None);
    assert_eq!(
        with(base - 2, true).shape_names().last().map(String::len),
        Some(MAX)
    );
    assert_eq!(
        with(base - 1, true).shapes_error(),
        Some(CodecError::Limit),
        "the suffix puts it one past"
    );
    // A local function that is longer than the function around it.
    assert_eq!(with(5, false).shapes_error(), None);
}

#[test]
fn a_type_weighs_at_most_1024_and_nests_at_most_32_deep() {
    use mora_hir::{TupleElem, Ty, Unsupported};

    use crate::LocalTy;

    let probe = Probe::new("public F(): int { G(): int => 1; return G(); }", "F");
    let tuple = |elems: usize, name: usize| {
        Ty::Tuple(
            (0..elems)
                .map(|_| TupleElem {
                    name: (name > 0).then(|| "n".repeat(name)),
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
    // A type weighs 1 and what is in it: each element is its name and its type.
    let heavy_last = |name: usize| {
        let Ty::Tuple(mut elems) = tuple(31, 32) else {
            unreachable!()
        };
        elems[30].name = Some("n".repeat(name));
        Ty::Tuple(elems)
    };
    let part = |n| tuple(n, 0);
    let mut parts = vec![part(32); 30];
    parts.push(part(33));
    let nested = |depth: usize| (0..depth).fold(Ty::String, |ty, _| unsupported(vec![ty]));
    for (name, ty, limit) in [
        ("1023 elements", tuple(1023, 0), false),
        ("1024 elements", tuple(1024, 0), true),
        ("elements of 1024", tuple(31, 32), false),
        ("elements of 1025", heavy_last(33), true),
        ("1023 parts", unsupported(vec![Ty::String; 1023]), false),
        ("1024 parts", unsupported(vec![Ty::String; 1024]), true),
        ("parts of 1024", unsupported(vec![part(32); 31]), false),
        ("parts of 1025", unsupported(parts), true),
        ("31 parts deep", nested(31), false),
        ("32 parts deep", nested(32), true),
    ] {
        let mut wire = probe.mir();
        wire.bodies[1].locals[0].ty = LocalTy::Value(ty);
        let result = probe.check(&wire, VALIDATION_BUDGET);
        assert_eq!(
            result == Err(CodecError::Limit),
            limit,
            "{name}: {result:?}"
        );
    }
}

#[test]
fn a_place_of_32_projections_is_charged_and_one_of_33_is_refused() {
    use crate::{Operand, Place, Projection, Rvalue, StatementKind};

    let probe = Probe::new("public F(): int => 1;", "F");
    let through = |count| {
        probe.replacing_first_statement(StatementKind::Assign(
            Place::local(crate::LocalId::RETURN),
            Rvalue::Use(Operand::Copy(Place {
                local: crate::LocalId::RETURN,
                projections: vec![Projection::Deref; count],
            })),
        ))
    };
    assert_eq!(
        probe.check(&through(32), VALIDATION_BUDGET),
        Err(CodecError::Invalid)
    );
    assert_eq!(
        probe.check(&through(33), VALIDATION_BUDGET),
        Err(CodecError::Limit)
    );
}

/// A table whose cost is worked out by hand from the charges of
/// `Budget::check`, with 4 locals of which the heaviest type weighs 3 and a
/// body name of 5 characters.
#[test]
fn the_budget_charges_each_reference_its_worked_out_cost() {
    use mora_hir::{Primitive, Ty, Unsupported};

    use crate::{
        AggregateKind, BinOp, Block, BlockId, Callee, CastKind, LocalId, Operand, Place,
        Projection, Rvalue, Statement, StatementKind, Terminator, TerminatorKind, UnOp,
    };

    let probe = Probe::new("public F(): int => 1;", "F");
    let mut wire = probe.mir();
    let span = wire.bodies[0].span;
    let body = &mut wire.bodies[0];
    assert_eq!(body.name.len(), 5);
    let pair = Ty::Unsupported(Unsupported {
        construct: mora_hir::Construct::Array,
        item: None,
        parts: vec![Ty::String, Ty::String],
    });
    let int = body.locals[0].clone();
    let mut heavy = int.clone();
    heavy.ty = crate::LocalTy::Value(pair.clone());
    body.locals.extend([heavy, int.clone(), int]);

    let ret = || Place::local(LocalId::RETURN);
    let deep = |local: u32, fields: usize| Place {
        local: LocalId(local),
        projections: vec![Projection::Field(0); fields],
    };
    let assign = |dest: Place, value| Statement {
        kind: StatementKind::Assign(dest, value),
        span,
    };
    let int_const = |n: i128| Operand::Const(Const::Int(n, Primitive::Int));
    let text = |s: &str| Operand::Const(Const::String(std::sync::Arc::from(s)));
    let end = |kind| Block {
        statements: Vec::new(),
        terminator: Terminator { kind, span },
    };

    let statements = vec![
        // No charge: storage markers name a local only.
        Statement {
            kind: StatementKind::StorageLive(LocalId(2)),
            span,
        },
        // A place of 0 projections: 1 * (3 + 1); a string of 2: 3 * 1.
        assign(ret(), Rvalue::Use(text("ab"))),
        // 3 * 4, then 2 * 4 and a constant of 1 * 1.
        assign(
            deep(2, 2),
            Rvalue::Binary(BinOp::Add, Operand::Copy(deep(1, 1)), int_const(1)),
        ),
        // 4, a constant of 1, a cast of the pair: 1 * 3.
        assign(
            ret(),
            Rvalue::Cast(CastKind::Numeric, Operand::Const(Const::Bool(true)), pair),
        ),
        // 4, and two constants of 1.
        assign(
            ret(),
            Rvalue::Aggregate(
                AggregateKind::Tuple,
                vec![
                    Operand::Const(Const::Unit),
                    Operand::Const(Const::Char('c')),
                ],
            ),
        ),
        // 4, and strings of 3 and 0: 4 * 1 and 1 * 1.
        assign(ret(), Rvalue::Concat(vec![text("xyz"), text("")])),
        // 4 and a constant of 1.
        assign(
            ret(),
            Rvalue::Unary(
                UnOp::Neg,
                Operand::Const(Const::Real(1.0_f64.to_bits(), Primitive::Double)),
            ),
        ),
    ];
    body.blocks[0].statements = statements;
    // 3 targets and the fall-through: (2 + 1) * (4 + 1); the discriminant 4;
    // two constants of 1.
    body.blocks[0].terminator.kind = TerminatorKind::Switch {
        discr: Operand::Copy(ret()),
        targets: vec![
            (Const::Bool(true), BlockId(1)),
            (Const::Bool(false), BlockId(2)),
        ],
        otherwise: BlockId(2),
    };
    body.blocks.push(end(TerminatorKind::Goto(BlockId(2))));
    body.blocks.push(end(TerminatorKind::Call {
        callee: Callee::Item(probe.item("F")),
        args: vec![int_const(1)],
        dest: Some(ret()),
        next: Some(BlockId(1)),
    }));

    // A place costs (projections + 1) * (3 + 5), a block's edge or
    // statements 9 each, a constant 5 and a string its length plus 1.
    let cost = [
        4 * (3 + 5),       // 4 locals of weight 3 and a name of 5
        3 * (4 + 5),       // 3 blocks
        7 * (4 + 5),       // 7 statements in the first block
        8 + 3,             // `ret = "ab"`
        24 + 16 + 5,       // the binary operation
        8 + 5 + 3,         // the cast, of weight 3
        8 + 5 + 5,         // the tuple
        8 + 4 + 1,         // the concatenation
        8 + 5,             // the negation
        3 * 9 + 8 + 2 * 5, // the switch: its edges, discriminant and targets
        9,                 // the goto
        9 + 5 + 8,         // the call: its edge, an argument, its destination
    ]
    .into_iter()
    .sum::<usize>();
    assert_eq!(cost, 314);
    assert_eq!(probe.check(&wire, cost - 1), Err(CodecError::Limit));
    assert_ne!(probe.check(&wire, cost), Err(CodecError::Limit));
}

#[test]
fn crafted_parameters_and_locals_of_a_local_function_are_refused() {
    use crate::{BorrowMode, LocalDecl, LocalSource, LocalTy};

    let named = |name: &str, hir| {
        Some(LocalSource {
            name: name.into(),
            hir,
        })
    };

    // `G` is never called, so nothing but its own record is altered.
    let probe = Probe::new(
        "public F(): int { G(move x: int): int => 1; return 0; }",
        "F",
    );
    let original = probe.mir();
    assert_eq!(probe.check(&original, VALIDATION_BUDGET), Ok(()));
    assert_eq!(original.bodies[1].params, 1);

    let mut this_in_a_static_owner = original.clone();
    let mut local = this_in_a_static_owner.bodies[1].locals[1].clone();
    local.source = named("this", None);
    this_in_a_static_owner.bodies[1].locals.insert(1, local);
    this_in_a_static_owner.bodies[1].params = 2;

    let mut missing_parameter = original.clone();
    missing_parameter.bodies[1].locals.remove(1);
    missing_parameter.bodies[1].params = 0;

    let mut other_mode = original.clone();
    let LocalTy::Value(ty) = other_mode.bodies[1].locals[1].ty.clone() else {
        panic!("a `move` parameter holds its value")
    };
    other_mode.bodies[1].locals[1].ty = LocalTy::Borrow(BorrowMode::In, ty);

    let mut after_the_parameter = original.clone();
    let mut extra: LocalDecl = after_the_parameter.bodies[1].locals[1].clone();
    extra.source = named("this", None);
    after_the_parameter.bodies[1].locals.push(extra);

    // A HIR id one past the owner's locals, from a copy of its arena.
    let ids = StdIds::new(&probe.db, probe.project).unwrap();
    let context = validate::Owner::new(&probe.db, &ids, probe.project, probe.file, probe.owner);
    let mut hir = context.hir.clone();
    let first = hir.locals.iter().next().expect("the body has a local").0;
    let past = hir.locals.alloc(hir.locals[first].clone());
    let mut past_the_locals = original.clone();
    let mut extra = past_the_locals.bodies[1].locals[1].clone();
    extra.source = named(&hir.locals[past].name.clone(), Some(past));
    past_the_locals.bodies[1].locals.push(extra);

    for (name, invalid) in [
        ("a receiver inside a static owner", this_in_a_static_owner),
        ("a missing parameter", missing_parameter),
        ("a parameter of another mode", other_mode),
        ("a receiver after the parameters", after_the_parameter),
        ("a HIR local that is not the owner's", past_the_locals),
    ] {
        assert_eq!(
            probe.check(&invalid, VALIDATION_BUDGET),
            Err(CodecError::Invalid),
            "{name}"
        );
    }

    // A function with no receiver, with a local named `this` that has no HIR
    // id, and a method with one behind its receiver.
    let function = Probe::new("public F(): int => 1;", "F");
    let mut stray = function.mir();
    let mut local = stray.bodies[0].locals[0].clone();
    local.source = named("this", None);
    stray.bodies[0].locals.push(local);
    let method = Probe::new("public struct P { public Get(): int => 1; }", "Get");
    let mut behind = method.mir();
    let mut local = behind.bodies[0].locals[0].clone();
    local.source = named("this", None);
    behind.bodies[0].locals.push(local);
    assert_eq!(method.check(&method.mir(), VALIDATION_BUDGET), Ok(()));
    for (name, probe, invalid) in [
        ("a stray `this` in a function", &function, stray),
        ("a stray `this` behind the receiver", &method, behind),
    ] {
        assert_eq!(
            probe.check(&invalid, VALIDATION_BUDGET),
            Err(CodecError::Invalid),
            "{name}"
        );
    }
}

#[test]
fn a_call_of_the_body_itself_or_of_no_body_is_refused() {
    use crate::{Callee, TerminatorKind};

    let probe = Probe::new("public F(): int { G(): int => 1; return G(); }", "F");
    let call = |index| {
        probe.replacing_terminator(TerminatorKind::Call {
            callee: Callee::Local(index),
            args: Vec::new(),
            dest: None,
            next: None,
        })
    };
    assert_eq!(probe.check(&call(1), VALIDATION_BUDGET), Ok(()));
    assert_eq!(
        probe.check(&call(0), VALIDATION_BUDGET),
        Err(CodecError::Invalid)
    );
    assert_eq!(
        probe.check(&call(2), VALIDATION_BUDGET),
        Err(CodecError::Invalid)
    );
}

#[test]
fn the_default_budget_allows_nearly_two_million_units_of_work() {
    let probe = Probe::new("public F(): int => 1;", "F");
    let mut wire = probe.mir();
    let local = wire.bodies[0].locals[0].clone();
    wire.bodies[0].locals.extend(vec![local; 1399]);
    let mut block = wire.bodies[0].blocks[0].clone();
    block.statements.clear();
    wire.bodies[0].blocks.extend(vec![block; 1399]);
    // 1400 blocks of 1400 locals and a name of 5 cost 1400 * 1405 = 1967000
    // together with the 1400 locals' 8400, more than a limit of 4 + 1024 * 1024.
    let ids = StdIds::new(&probe.db, probe.project).unwrap();
    let context = validate::Owner::new(&probe.db, &ids, probe.project, probe.file, probe.owner);
    let shapes = context.shapes().unwrap();
    let result = validate::Budget::new().check(&context, &shapes, &wire);
    assert_ne!(result, Err(CodecError::Limit));
    assert_eq!(
        probe.check(&wire, 1_970_000),
        Err(CodecError::Limit),
        "the work is more than that"
    );
}
