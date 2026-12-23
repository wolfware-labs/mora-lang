//! The shape of an `extern` function where one may be declared (§13.9):
//! [`extern_diagnostics`] reports one without a valid `@Import`
//! (`MR0451`), one written with a body (`MR0453`) and one declared
//! anywhere but at namespace level (`MR0454`).

use mora_diag::{Diagnostic, Fix, Label, TextEdit, codes};
use mora_span::{Db, FileId, SourceFile, Span, TextRange};
use mora_syntax::ast::{self, AstNode};
use mora_syntax::{SyntaxKind, SyntaxNode};

use crate::items::{IMPORT, attribute_name, extern_name, import_of, parse};

/// `MR0451`, `MR0453` and `MR0454`: an `extern` function of a project that
/// may declare one, the standard library until M5.19 (§13.9). One declared
/// in a type, an extension block or a body is `MR0454` at its name, and
/// nothing else is said of it. One at namespace level without an `@Import`
/// that names its library and function, each a plain string, is `MR0451`
/// at its name, with the malformed `@Import` when there is one; one with a
/// body, a block or `=> e;`, is `MR0453` at the body, with a fix that
/// replaces it with `;`. A file whose text lacks the keyword is not walked:
/// a keyword has no escape (§3.3).
#[salsa::tracked(returns(ref))]
pub(super) fn extern_diagnostics(db: &dyn Db, file: SourceFile) -> Vec<Diagnostic> {
    let id = file.id(db);
    let mut found = Vec::new();
    if !file.text(db).contains("extern") {
        return found;
    }
    // A walk in preorder, each node with the kinds of its parent and of
    // the parent's parent: the syntax tree does not point up.
    let mut stack = vec![(parse(db, file).syntax(), None, None)];
    while let Some((node, parent, owner)) = stack.pop() {
        let mut children: Vec<_> = node.children().collect();
        children.reverse();
        stack.extend(
            children
                .into_iter()
                .map(|child| (child, Some(node.kind()), parent)),
        );
        let Some(function) = ast::FunctionDecl::cast(node) else {
            continue;
        };
        let Some(name) = extern_name(&function) else {
            continue;
        };
        let at = Span::new(id, name.text_range());
        let name = name.text();
        let node = function.syntax();
        if let Some(place) = parent.and_then(|parent| not_namespace_level(parent, owner)) {
            found.push(
                Diagnostic::error(
                    codes::MR0454,
                    format!(
                        "`{name}` is declared `extern` {place}, where only a namespace may declare one"
                    ),
                    Label::new(at, "declared `extern` here"),
                )
                .with_note("an `extern` function is declared at namespace level (§13.9)"),
            );
            continue;
        }
        if import_of(node).is_none() {
            found.push(no_import(id, node, at, name));
        }
        if let Some(body) = body_of(&function) {
            found.push(
                Diagnostic::error(
                    codes::MR0453,
                    format!("`{name}` is an `extern` function, which has no body"),
                    Label::new(Span::new(id, body.shown), "a body here"),
                )
                .with_note("its code is the function its `@Import` names in the library (§13.9)")
                .with_fix(Fix::review(
                    "replace the body with `;`",
                    vec![TextEdit::replace(Span::new(id, body.removed), ";")],
                )),
            );
        }
    }
    found
}

/// Where a declaration in a node of the kind `parent`, itself in one of
/// the kind `owner`, is, when that is not at namespace level, as the
/// message of `MR0454` says it.
fn not_namespace_level(parent: SyntaxKind, owner: Option<SyntaxKind>) -> Option<&'static str> {
    match parent {
        SyntaxKind::SourceFile => None,
        SyntaxKind::LocalFunctionStmt => Some("inside a body"),
        SyntaxKind::MemberList if owner == Some(SyntaxKind::ExtensionDecl) => {
            Some("in an extension block")
        }
        _ => Some("in a type"),
    }
}

/// `MR0451` for the `extern` function `node`, named `name` at `at`.
fn no_import(id: FileId, node: &SyntaxNode, at: Span, name: &str) -> Diagnostic {
    let note = "an `extern` function names the library and the function it imports, \
                as `@Import(Lib = \"c\", Name = \"getpid\")`";
    let written = node
        .children()
        .filter_map(ast::Attribute::cast)
        .find(|attribute| attribute_name(*attribute).as_deref() == Some(IMPORT));
    let Some(written) = written else {
        return Diagnostic::error(
            codes::MR0451,
            format!("`{name}` is an `extern` function without `@Import`"),
            Label::new(at, "declared `extern` here"),
        )
        .with_note(note);
    };
    Diagnostic::error(
        codes::MR0451,
        format!("the `@Import` of `{name}` does not name a library and a function"),
        Label::new(at, "declared `extern` here"),
    )
    .with_secondary(Label::new(
        Span::new(id, written.syntax().text_range()),
        "`Lib` and `Name` are each given here as a plain string",
    ))
    .with_note(note)
}

/// The body of a function: what `MR0453` points at, and what its fix
/// replaces with `;`.
struct Body {
    /// The block, or `=> e`.
    shown: TextRange,
    /// From the end of what comes before the body, a comment included, so
    /// the space before it goes too, to its end, the `;` after `=> e`
    /// included.
    removed: TextRange,
}

fn body_of(function: &ast::FunctionDecl) -> Option<Body> {
    // A function has a `;` only after `=> e`, or in place of a body.
    let (shown, end) = match (function.block(), function.expr_body()) {
        (Some(block), _) => {
            let shown = block.syntax().text_range();
            (shown, shown.end())
        }
        (None, Some(body)) => {
            let shown = body.syntax().text_range();
            let end = function
                .semicolon_token()
                .map_or(shown.end(), |token| token.text_range().end());
            (shown, end)
        }
        (None, None) => return None,
    };
    // A comment before the body stays, and so does the line break that
    // ends a line comment, or the `;` would join the comment.
    let mut start = shown.start();
    let mut after_line_comment = false;
    for element in function
        .syntax()
        .children_with_tokens()
        .take_while(|element| element.text_range().start() < shown.start())
    {
        match element.kind() {
            SyntaxKind::Whitespace => {}
            SyntaxKind::Newline if !after_line_comment => {}
            kind => {
                start = element.text_range().end();
                after_line_comment =
                    matches!(kind, SyntaxKind::LineComment | SyntaxKind::DocComment);
            }
        }
    }
    Some(Body {
        shown,
        removed: TextRange::new(start, end),
    })
}

#[cfg(test)]
mod tests {
    use mora_diag::Diagnostic;

    use crate::test_db::{TestDb, messages};

    /// The diagnostics about `extern` functions that the standard library
    /// of the one file `src/Lib.mr` reports, with the text each points at.
    fn std_externs(text: &str) -> Vec<Diagnostic> {
        let db = TestDb::new();
        let std = db.std_project(&[("src/Lib.mr", text)]);
        crate::diagnostics(&db, std)
            .iter()
            .filter(|d| d.code.to_string().starts_with("MR045"))
            .cloned()
            .collect()
    }

    fn shown<'a>(text: &'a str, found: &[Diagnostic]) -> Vec<(String, &'a str)> {
        found
            .iter()
            .map(|d| (d.code.to_string(), &text[d.primary.span.range]))
            .collect()
    }

    #[test]
    fn an_extern_function_of_std_without_a_valid_import_is_mr0451() {
        let text = "extern NoImport(): int;\n\
                    @Import(Lib = \"c\") extern NoName();\n\
                    @Import(\"c\", \"v\") extern Positional();\n\
                    @Import(Lib = c, Name = \"e\") extern NotLiteral();\n\
                    @Import(Lib = \"c\"u8, Name = \"t\") extern Bytes();\n\
                    @Import(Lib = \"\", Name = \"t\") extern EmptyLib();\n\
                    @Import(Lib = \"c\", Name = \"\") extern EmptyName();\n\
                    @Import(Lib = \"c\", Name = \"getpid\") extern GetPid(): int;\n\
                    @Import(Lib = c, Name = \"e\") @Import(Lib = \"c\", Name = \"a\")\n\
                    extern SecondValid();\n";
        let found = std_externs(text);
        assert_eq!(
            shown(text, &found),
            [
                ("MR0451".into(), "NoImport"),
                ("MR0451".into(), "NoName"),
                ("MR0451".into(), "Positional"),
                ("MR0451".into(), "NotLiteral"),
                ("MR0451".into(), "Bytes"),
                ("MR0451".into(), "EmptyLib"),
                ("MR0451".into(), "EmptyName"),
            ]
        );
        assert_eq!(
            messages(&found[..2]),
            [
                "`NoImport` is an `extern` function without `@Import`",
                "the `@Import` of `NoName` does not name a library and a function",
            ]
        );
        // A malformed `@Import` is shown; a missing one is not there to show.
        assert!(found[0].secondary.is_empty());
        assert_eq!(
            &text[found[1].secondary[0].span.range],
            "@Import(Lib = \"c\")"
        );
        assert!(found.iter().all(|d| d.fixes.is_empty()));
    }

    #[test]
    fn an_extern_function_of_std_with_a_body_is_mr0453_with_a_fix_that_removes_it() {
        let text = "@Import(Lib = \"c\", Name = \"f\") extern F(): int { return 1; }\n\
                    @Import(Lib = \"c\", Name = \"g\") extern G(): int => 1;\n\
                    @Import(Lib = \"c\", Name = \"h\") extern H() {}\n\
                    extern K(): int => 2;\n\
                    @Import(Lib = \"c\", Name = \"b\") extern B() /* keep */ { }\n\
                    @Import(Lib = \"c\", Name = \"c\") extern C(): int // keep\n    => 3;\n\
                    @Import(Lib = \"c\", Name = \"d\") extern D(): int\n    => 4;\n";
        let found = std_externs(text);
        assert_eq!(
            shown(text, &found),
            [
                ("MR0453".into(), "{ return 1; }"),
                ("MR0453".into(), "=> 1"),
                ("MR0453".into(), "{}"),
                ("MR0451".into(), "K"),
                ("MR0453".into(), "=> 2"),
                ("MR0453".into(), "{ }"),
                ("MR0453".into(), "=> 3"),
                ("MR0453".into(), "=> 4"),
            ]
        );
        assert_eq!(
            messages(&found[..1]),
            ["`F` is an `extern` function, which has no body"]
        );
        let fixed = crate::test_support::apply_fixes(text, std_externs);
        assert_eq!(
            found[0].fixes[0].applicability,
            mora_diag::Applicability::Review
        );
        assert_eq!(
            fixed.text,
            "@Import(Lib = \"c\", Name = \"f\") extern F(): int;\n\
             @Import(Lib = \"c\", Name = \"g\") extern G(): int;\n\
             @Import(Lib = \"c\", Name = \"h\") extern H();\n\
             extern K(): int;\n\
             @Import(Lib = \"c\", Name = \"b\") extern B() /* keep */;\n\
             @Import(Lib = \"c\", Name = \"c\") extern C(): int // keep\n;\n\
             @Import(Lib = \"c\", Name = \"d\") extern D(): int;\n"
        );
        // A line break with no line comment before it goes with the body.
        assert_eq!(fixed.edits, 7);
        // `K` still lacks its `@Import`, which no fix can write.
        assert_eq!(fixed.remaining, ["extern K(): int;"]);
    }

    #[test]
    fn an_extern_function_of_std_not_at_namespace_level_is_mr0454() {
        let text = "struct S {\n    @Import(Lib = \"c\", Name = \"m\") public static extern M(): int;\n    \
                    extern N() {}\n}\n\
                    interface I {\n    extern J();\n}\n\
                    F() {\n    @Import(Lib = \"c\", Name = \"l\") extern L(): int;\n    extern Stop();\n}\n\
                    extension (v: int) {\n    extern E(): int;\n}\n";
        let found = std_externs(text);
        assert_eq!(
            shown(text, &found),
            [
                ("MR0454".into(), "M"),
                ("MR0454".into(), "N"),
                ("MR0454".into(), "J"),
                ("MR0454".into(), "L"),
                ("MR0454".into(), "Stop"),
                ("MR0454".into(), "E"),
            ]
        );
        assert_eq!(
            messages(&found[3..4]),
            ["`L` is declared `extern` inside a body, where only a namespace may declare one"]
        );
        assert_eq!(
            messages(&found[..1]),
            ["`M` is declared `extern` in a type, where only a namespace may declare one"]
        );
        assert_eq!(
            messages(&found[5..]),
            [
                "`E` is declared `extern` in an extension block, where only a namespace may declare one"
            ]
        );
    }

    #[test]
    fn outside_the_standard_library_an_extern_function_is_mr0452_alone() {
        let text = "extern NoImport(): int;\nextern F(): int => 1;\n\
                    struct S {\n    extern M();\n}\nG() {\n    extern L();\n}\n";
        let found: Vec<_> = crate::test_db::diagnostics_of(text)
            .into_iter()
            .filter(|d| d.code.to_string().starts_with("MR045"))
            .collect();
        assert_eq!(
            shown(text, &found),
            [
                ("MR0452".into(), "NoImport"),
                ("MR0452".into(), "F"),
                ("MR0452".into(), "M"),
                ("MR0452".into(), "L"),
            ]
        );
    }
}
