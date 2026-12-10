//! The embedded standard library build cache.

mod envelope;

/// Identifies the compiler that produced an entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProducerId([u8; 32]);

/// The cache directory identity derived from the producer and wire format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Namespace(blake3::Hash);

impl Namespace {
    fn directory_component(self) -> String {
        self.0.to_hex().to_string()
    }
}

#[cfg(test)]
mod tests {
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
}
