//! The standard library declarations that the cache can represent.

use mora_span::TextRange;
use mora_syntax::ast::{AstNode, Attribute, Param};
use mora_syntax::{lexer::ident_name, parse};

#[derive(Debug, PartialEq, Eq)]
enum UnsupportedDeclaration {
    ParameterDefault,
    ConditionalCompilation,
}

fn unsupported_declaration(source: &str) -> Option<(UnsupportedDeclaration, TextRange)> {
    let parsed = parse(source);
    assert!(parsed.errors().is_empty(), "{:?}", parsed.errors());
    parsed.syntax().descendants().find_map(|node| {
        if Param::cast(node).is_some_and(|param| param.default().is_some()) {
            return Some((UnsupportedDeclaration::ParameterDefault, node.text_range()));
        }
        let attribute = Attribute::cast(node)?;
        let name = attribute
            .path()?
            .path_segments()
            .last()?
            .name_ref()?
            .ident_token()?;
        (ident_name(name.text()) == "Cfg").then_some((
            UnsupportedDeclaration::ConditionalCompilation,
            node.text_range(),
        ))
    })
}

#[test]
fn std_has_no_parameter_defaults() {
    for (file, text) in mora_std::FILES {
        assert_eq!(unsupported_declaration(text), None, "{file}");
    }
}

#[test]
fn parameter_defaults_are_detected_in_each_declaration_kind() {
    let fixtures = [
        "F(value: int = 1): int => value;",
        "extern F(value: int = 1): int;",
        "class C { F(value: int = 1): int => value; }",
        "extension(x: int) { F(value: int = 1): int => value; }",
        "F(): int { G(value: int = 1): int => value; return G(); }",
    ];
    for source in fixtures {
        let (kind, span) = unsupported_declaration(source)
            .unwrap_or_else(|| panic!("parameter default missed in {source}"));
        assert_eq!(kind, UnsupportedDeclaration::ParameterDefault, "{source}");
        let range: std::ops::Range<usize> = span.into();
        assert_eq!(&source[range], "value: int = 1", "{source}");
    }
}

#[test]
fn local_initializers_and_comments_are_not_parameter_defaults() {
    let source = "F(value: int): int { /* = */ let local = value; return local; }";
    assert_eq!(unsupported_declaration(source), None);
}

#[test]
fn conditional_compilation_is_detected_on_declarations() {
    let source = "@Cfg(Debug = true) F(value: int): int => value;";
    let (kind, span) = unsupported_declaration(source).expect("conditional declaration");
    assert_eq!(kind, UnsupportedDeclaration::ConditionalCompilation);
    let range: std::ops::Range<usize> = span.into();
    assert_eq!(&source[range], "@Cfg(Debug = true)");
}

/// The published table does not depend on the target or the profile because
/// nothing that builds it takes either: `StdBodies::encode` reads the checked
/// `Std` project through MIR queries, and those take no target input (§14.15).
/// What could make the table differ is conditional compilation, and the
/// `@Cfg` check above keeps `Std` free of it. This test pins the rest: the
/// table, and so the entry, is a pure function of the embedded source.
#[test]
fn the_published_table_is_a_pure_function_of_the_embedded_source() {
    use super::envelope;
    use crate::Database;

    let encoded: Vec<_> = (0..3)
        .map(|_| {
            let db = Database::new();
            let project = db.unlisted()[0].project;
            mora_mir::StdBodies::encode(&db, project, envelope::MAX_PAYLOAD).unwrap()
        })
        .collect();
    assert!(!encoded[0].is_empty());
    assert!(encoded.windows(2).all(|pair| pair[0] == pair[1]));
}

#[cfg(unix)]
mod producer {
    use std::fs;

    use mora_test_support::Scratch;

    use super::super::ProducerId;

    #[test]
    fn the_producer_is_the_hash_of_the_executable_bytes() {
        let scratch = Scratch::in_temp("cache-producer");
        let write = |name: &str, bytes: &[u8]| {
            let path = scratch.join(name);
            fs::write(&path, bytes).unwrap();
            path
        };
        let one = write("one", b"an executable image");
        let same = write("same", b"an executable image");
        let other = write("other", b"an executable imagE");
        let longer = write("longer", b"an executable image\0");
        let empty = write("empty", b"");
        let id = |path| ProducerId::of_file(path).unwrap();
        assert_eq!(id(&one), id(&same));
        for different in [&other, &longer, &empty] {
            assert_ne!(id(&one), id(different), "{}", different.display());
        }
        // Reads past one read buffer, in every chunk.
        let large: Vec<u8> = (0..3_000_000_u32).map(|n| (n % 251) as u8).collect();
        let mut changed = large.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert_ne!(id(&write("large", &large)), id(&write("changed", &changed)));
        assert!(ProducerId::of_file(&scratch.join("absent")).is_err());
        assert!(ProducerId::of_file(scratch.path()).is_err());
    }

    #[test]
    fn the_running_executable_has_a_producer() {
        let first = ProducerId::of_running_executable().unwrap();
        assert_eq!(first, ProducerId::of_running_executable().unwrap());
        assert_ne!(first, ProducerId([0; 32]));
    }
}

#[cfg(all(unix, feature = "std-cache-fixture"))]
mod untrusted_entries {
    use super::super::StdCacheSample;
    use super::super::envelope::{MAX_PAYLOAD, write_entry};
    use super::super::fixture::{FUZZ_KEY, FUZZ_PRODUCER};

    #[test]
    fn the_untrusted_entry_reader_accepts_only_what_a_build_would() {
        let sample = StdCacheSample::default();
        let payload = sample.encode().unwrap();
        let with_mode = |mode: u8, bytes: &[u8]| [&[mode], bytes].concat();

        // An even first byte frames and authenticates the rest as a payload.
        assert!(sample.accepts_entry_bytes(&with_mode(0, &payload)));
        assert!(!sample.accepts_entry_bytes(&with_mode(0, &payload[..payload.len() - 1])));
        assert!(!sample.accepts_entry_bytes(&with_mode(2, &[0, 0, 0])));
        assert!(!sample.accepts_entry_bytes(&with_mode(0, &vec![0; MAX_PAYLOAD + 1])));
        // An odd one reads the rest as the stored entry.
        let entry = write_entry(FUZZ_PRODUCER, &FUZZ_KEY, &payload).unwrap();
        assert!(sample.accepts_entry_bytes(&with_mode(1, &entry)));
        let mut forged = entry;
        let last = forged.len() - 1;
        forged[last] ^= 1;
        assert!(!sample.accepts_entry_bytes(&with_mode(1, &forged)));
        assert!(!sample.accepts_entry_bytes(&[]));
        assert!(!sample.accepts_entry_bytes(&[1]));
    }
}
