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
