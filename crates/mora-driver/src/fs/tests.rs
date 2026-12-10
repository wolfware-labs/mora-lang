use std::fs;
use std::io::{self, Read};

use mora_diag::Sources;
use mora_span::{FileId, SourceText};
use mora_test_support::Scratch;

use super::{Database, MAX_MANIFEST_LEN, discover_with_limit, parse_manifest, read_bounded};

#[test]
fn source_limit_stops_before_reading_an_extra_file() {
    let parent = std::env::temp_dir().canonicalize().unwrap();
    let root = Scratch::new(parent, "discover-file-limit");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/First.mr"), "return 0;").unwrap();
    fs::write(root.join("src/Second.mr"), "return 0;").unwrap();
    let mut db = Database::new();
    let manifest = db
        .file("mora.toml", "mora.toml", SourceText::default())
        .id(&db);
    let at_limit = discover_with_limit(&mut db, &root, manifest, 2).unwrap();
    assert_eq!(at_limit.files.len(), 2);
    assert!(at_limit.diagnostics.is_empty());
    let too_many = discover_with_limit(&mut db, &root, manifest, 1).unwrap();
    assert_eq!(too_many.files.len(), 1);
    assert_eq!(too_many.diagnostics.len(), 1);
    let error = &too_many.diagnostics[0];
    assert_eq!(error.code.to_string(), "MR0509");
    assert_eq!(error.primary.span, mora_span::Span::file_start(manifest));
}

#[test]
fn a_reader_is_not_read_at_all_when_metadata_is_over_the_limit() {
    struct NeverRead;
    impl Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("an oversized file must not be read");
        }
    }
    assert!(matches!(
        read_bounded(NeverRead, 1 << 32, u32::MAX.into()),
        Err(super::ReadProblem::TooLong(4_294_967_296))
    ));
    assert!(matches!(
        read_bounded(NeverRead, MAX_MANIFEST_LEN + 1, MAX_MANIFEST_LEN),
        Err(super::ReadProblem::TooLong(_))
    ));
}

#[test]
fn a_file_that_grew_during_the_read_is_still_bounded() {
    assert_eq!(read_bounded(&b"1234"[..], 1, 4).unwrap(), b"1234");
    assert!(matches!(
        read_bounded(&b"123456789"[..], 1, 4),
        Err(super::ReadProblem::TooLong(5))
    ));
}

#[test]
fn the_virtual_and_disk_manifest_limit_is_inclusive() {
    let mut db = Database::new();
    let prefix = "[project]\nname = 'app'\n#";
    let count = usize::try_from(MAX_MANIFEST_LEN).unwrap() - prefix.len();
    let text = format!("{prefix}{}", " ".repeat(count));
    let accepted = parse_manifest(&mut db, Ok(SourceText::new(text.clone()).unwrap()));
    assert!(accepted.1.is_ok());

    let refused = parse_manifest(&mut db, Ok(SourceText::new(format!("{text} ")).unwrap()));
    let errors = refused.1.unwrap_err();
    assert_eq!(errors.len(), 1);
    let error = &errors[0];
    assert_eq!(error.code.to_string(), "MR0506");
    assert!(error.message.contains("1 MiB"));
    assert_eq!(db.path(error.primary.span.file), "mora.toml");
    assert_eq!(db.text(error.primary.span.file), "");
    assert_eq!(refused.0, FileId::new(accepted.0.raw() + 1));
}
