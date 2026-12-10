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
