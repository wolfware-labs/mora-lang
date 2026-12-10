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

#[test]
fn every_builtin_target_and_applied_profile_shares_the_same_checked_table() {
    use mora_span::SourceText;
    use mora_target::{RuntimeBuild, Target, builtin_names};

    use super::{ProducerId, envelope};
    use crate::{Database, ProfileName, parse_manifest};

    let producer = ProducerId([4; 32]);
    let manifest = r#"
[project]
name = "matrix"
[profile.dev]
overflow-checks = false
runtime = "release"
[profile.release]
overflow-checks = true
runtime = "debug"
"#;
    let mut baseline = None;
    let mut visited = Vec::new();
    for name in builtin_names() {
        for profile in [ProfileName::Dev, ProfileName::Release] {
            let mut db = Database::new();
            let (_, parsed) =
                parse_manifest(&mut db, Ok(SourceText::new(manifest.to_owned()).unwrap()));
            let target = Target::builtin(name).unwrap();
            let profile = profile.defaults().with_manifest(&parsed.unwrap());
            assert_eq!(target.name, name);
            let expected = match profile.name {
                ProfileName::Dev => (false, RuntimeBuild::Release),
                ProfileName::Release => (true, RuntimeBuild::Debug),
            };
            assert_eq!(
                (profile.settings.overflow_checks, profile.runtime),
                expected
            );
            let project = db.unlisted()[0].project;
            let payload = mora_mir::StdBodies::encode(&db, project, envelope::MAX_PAYLOAD).unwrap();
            let namespace = envelope::namespace(producer, envelope::FORMAT_VERSION);
            if let Some((expected_payload, expected_namespace)) = &baseline {
                assert_eq!(
                    &payload,
                    expected_payload,
                    "{} {}",
                    target.name,
                    profile.name.as_str()
                );
                assert_eq!(&namespace, expected_namespace);
            } else {
                baseline = Some((payload, namespace));
            }
            visited.push((target.name, profile.name.as_str()));
        }
    }
    let visited: Vec<_> = visited
        .iter()
        .map(|(target, profile)| (target.as_str(), *profile))
        .collect();
    assert_eq!(
        visited,
        [
            ("x86_64-linux", "dev"),
            ("x86_64-linux", "release"),
            ("aarch64-linux", "dev"),
            ("aarch64-linux", "release"),
            ("aarch64-macos", "dev"),
            ("aarch64-macos", "release"),
            ("x86_64-macos", "dev"),
            ("x86_64-macos", "release"),
            ("x86_64-windows", "dev"),
            ("x86_64-windows", "release"),
            ("aarch64-windows", "dev"),
            ("aarch64-windows", "release"),
            ("riscv64gc-linux", "dev"),
            ("riscv64gc-linux", "release"),
        ]
    );
}
