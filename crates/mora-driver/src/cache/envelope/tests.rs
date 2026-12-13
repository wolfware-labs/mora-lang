//! Cache framing, authentication and the verified snapshot.

use std::fs;

use mora_hir::test_support::TestDb;
use mora_hir::{CodecError, body_owners};
use mora_mir::{StdBodies, StdBody};
use mora_test_support::Scratch;

use super::*;

const PRODUCER: ProducerId = ProducerId([7; 32]);
const OTHER: ProducerId = ProducerId([8; 32]);
const KEY: [u8; 32] = [13; 32];

fn read(producer: ProducerId, key: &[u8; 32], bytes: Vec<u8>) -> Result<Vec<u8>, EntryError> {
    read_entry(producer, key, bytes, |payload| Ok(payload.to_vec()))
}

#[test]
fn entry_authentication_covers_framing_identity_and_payload() {
    let payload = b"a small checked body table";
    let accepted = write_entry(PRODUCER, &KEY, payload).unwrap();
    assert_eq!(read(PRODUCER, &KEY, accepted.clone()).unwrap(), payload);
    assert_eq!(
        read(OTHER, &KEY, accepted.clone()),
        Err(EntryError::Namespace)
    );
    assert_eq!(
        read(PRODUCER, &[14; 32], accepted.clone()),
        Err(EntryError::Authentication)
    );

    for end in 0..accepted.len() {
        assert!(
            read(PRODUCER, &KEY, accepted[..end].to_vec()).is_err(),
            "{end}"
        );
    }
    for index in 0..accepted.len() {
        for bit in 0..8 {
            let mut modified = accepted.clone();
            modified[index] ^= 1 << bit;
            assert!(read(PRODUCER, &KEY, modified).is_err(), "{index}, {bit}");
        }
    }
    let mut trailing = accepted.clone();
    trailing.push(0);
    assert_eq!(read(PRODUCER, &KEY, trailing), Err(EntryError::Framing));
    let mut impossible = accepted;
    impossible[44..48].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(read(PRODUCER, &KEY, impossible), Err(EntryError::Framing));
}

#[test]
fn namespace_distinguishes_format_versions_only() {
    assert_ne!(namespace(0), namespace(1));
    let text = namespace(1).directory_component();
    assert_eq!(text.len(), 64);
    assert!(
        text.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    let mut old = write_entry(PRODUCER, &KEY, b"body").unwrap();
    old[8..12].copy_from_slice(&0_u32.to_le_bytes());
    assert_eq!(read(PRODUCER, &KEY, old), Err(EntryError::Namespace));
}

#[test]
fn authentication_precedes_payload_validation() {
    let accepted = write_entry(PRODUCER, &KEY, &[255; 14]).unwrap();
    let db = TestDb::isolated();
    let project = db.std_project(&[("src/File.mr", "public F(): int => 7;")]);
    let rejected = read_entry(PRODUCER, &KEY, accepted.clone(), |bytes| {
        StdBodies::decode(&db, project, bytes, 1024)
    });
    assert!(matches!(rejected, Err(EntryError::Payload(_))));
    let rejection = read_entry(
        PRODUCER,
        &[14; 32],
        accepted,
        |_| -> Result<(), CodecError> { panic!("decoder was called before authentication") },
    );
    assert_eq!(rejection, Err(EntryError::Authentication));
}

#[test]
fn decoding_and_use_see_the_verified_snapshot_after_path_changes() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-entry-snapshot");
    let entry = scratch.path().join("current");
    let next = scratch.path().join("replacement");
    let db = TestDb::isolated();
    let old = db.std_project(&[("src/File.mr", "public F(): int => 7;")]);
    let other = db.std_project(&[("src/File.mr", "public F(): int => 9;")]);
    let original = StdBodies::encode(&db, old, 1024).unwrap();
    let replacement = StdBodies::encode(&db, other, 1024).unwrap();
    let next_bytes = write_entry(PRODUCER, &KEY, &replacement).unwrap();
    let file = old.files(&db)[0];
    let owner = body_owners(&db, file)[0];
    for changing_name in [false, true] {
        fs::write(&entry, write_entry(PRODUCER, &KEY, &original).unwrap()).unwrap();
        let buffer = fs::read(&entry).unwrap();
        let decoded = read_entry(PRODUCER, &KEY, buffer, |bytes| {
            if changing_name {
                fs::write(&next, &next_bytes).unwrap();
                fs::rename(&next, &entry).unwrap();
            } else {
                fs::write(&entry, &next_bytes).unwrap();
            }
            StdBodies::decode(&db, old, bytes, 1024)
        })
        .unwrap();
        let source = mora_mir::mir(&db, old, file, owner);
        assert_eq!(
            decoded.get(old, file, owner),
            Some(&StdBody::Mir(source.clone()))
        );
        assert_eq!(
            read(PRODUCER, &KEY, fs::read(&entry).unwrap()).unwrap(),
            replacement
        );
    }
}

/// The bound the specification gives a cache entry (§14.15), typed out: 64
/// MiB, of which the header takes 48 bytes and the tag 32.
#[test]
fn an_entry_is_at_most_64_mib_and_its_payload_what_the_header_and_tag_leave() {
    assert_eq!(MAX_ENTRY, 67_108_864);
    assert_eq!(MAX_PAYLOAD, 67_108_784);
}

#[test]
fn a_payload_that_fills_the_bound_makes_an_entry_of_exactly_the_bound() {
    let full = write_entry(PRODUCER, &KEY, &vec![5; 67_108_784]).unwrap();
    assert_eq!(full.len(), 67_108_864);
    assert_eq!(read(PRODUCER, &KEY, full).unwrap().len(), 67_108_784);
    assert_eq!(
        write_entry(PRODUCER, &KEY, &vec![5; 67_108_785]),
        Err(EntryError::Framing)
    );
}
