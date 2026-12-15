//! `@Export` (§13.7, §13.9): [`export_diagnostics`] reports an attribute
//! that does not give a name C can see, `MR0455`, and one that does, which
//! this toolchain cannot act on until M5.19, `MR0508`.

use mora_diag::{Diagnostic, Label, codes};
use mora_span::{Db, SourceFile, Span};
use mora_syntax::ast::{self, AstNode};

use super::modifiers::written_range;
use crate::items::{EXPORT, attribute_name, parse, plain_string};
use crate::milestone::FOREIGN_FUNCTIONS;

/// What one `@Export` attribute reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Export {
    /// The diagnostic: `MR0455` when the name is refused, `MR0508` when
    /// it is not.
    pub(super) diagnostic: Diagnostic,
    /// Whether the name passed, so the diagnostic is the `MR0508` that the
    /// standard library, which declares no export yet, is spared.
    pub(super) named: bool,
}

/// `MR0455` for each `@Export` of `file` that does not give a name C can
/// see, and `MR0508` for each that does (§13.7): the attribute takes one
/// named argument, `Name`, a plain string that is a C identifier other than
/// a name C reserves, one that starts with `_`, `mora_` or `main`. An
/// attribute is checked wherever it is written, and each of a function's is
/// checked on its own; the name check comes first, so one attribute reports
/// one of the two.
///
/// A file whose text lacks `Export` is not walked: no other spelling of the
/// name is the same once normalized (§3.1), since the one letter that a
/// character other than itself normalizes to is `K`.
#[salsa::tracked(returns(ref))]
pub(super) fn export_diagnostics(db: &dyn Db, file: SourceFile) -> Vec<Export> {
    let id = file.id(db);
    let mut found = Vec::new();
    if !file.text(db).contains(EXPORT) {
        return found;
    }
    for node in parse(db, file).syntax().descendants() {
        let Some(attribute) = ast::Attribute::cast(node) else {
            continue;
        };
        // Any other attribute, in a file that says `Export` elsewhere, is
        // left alone; an attribute always has a written range.
        let (Some(EXPORT), Some(range)) = (
            attribute_name(attribute).as_deref(),
            written_range(attribute.syntax()),
        ) else {
            continue;
        };
        let at = Span::new(id, range);
        found.push(match name_of(attribute) {
            Ok(()) => Export {
                diagnostic: Diagnostic::error(
                    codes::MR0508,
                    format!("`@Export` is not supported until {FOREIGN_FUNCTIONS}"),
                    Label::new(at, "written here"),
                )
                .with_note(
                    "exporting a function under a name C sees (§13.9) comes with that \
                     milestone",
                ),
                named: true,
            },
            Err(reason) => Export {
                diagnostic: Diagnostic::error(
                    codes::MR0455,
                    format!("this `@Export` {reason}"),
                    Label::new(at, "written here"),
                )
                .with_note(
                    "`@Export(Name = \"...\")` takes a plain string that is a C identifier: \
                     ASCII letters, digits and `_`, not starting with a digit, and not a \
                     name that is reserved, one that starts with `_` or `mora_`, or `main` \
                     (§13.7)",
                ),
                named: false,
            },
        });
    }
    found
}

/// Whether `attribute` gives a name C can see, and why not when it does not,
/// as the rest of the sentence that starts `this `@Export``.
fn name_of(attribute: ast::Attribute) -> Result<(), String> {
    let args: Vec<_> = attribute
        .attribute_arg_list()
        .map(|list| list.attribute_args().collect())
        .unwrap_or_default();
    let [arg] = args.as_slice() else {
        return Err("takes one argument, `Name`, and no other".to_owned());
    };
    let key = arg.name_ref().and_then(|key| key.ident_token());
    if key.is_none_or(|key| key.text() != "Name") {
        return Err("takes its one argument by the name `Name`".to_owned());
    }
    let Some(name) = arg.expr().and_then(plain_string) else {
        return Err("needs `Name` to be a plain string, not raw, interpolated or `u8`".to_owned());
    };
    refusal(&name).map_or(Ok(()), Err)
}

/// Why `name` is not a name C can see, as the rest of the sentence that
/// starts `this `@Export``.
fn refusal(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    let Some(&first) = bytes.first() else {
        return Some("gives an empty `Name`".to_owned());
    };
    let identifier = (first.is_ascii_alphabetic() || first == b'_')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    if !identifier {
        return Some(format!("gives `{name}`, which is not a C identifier"));
    }
    let reserved = if first == b'_' {
        "names that start with `_` are reserved: C reserves them for the implementation, \
         and the toolchain and the platform's libraries use them (`_start`, `__mora_main`)"
    } else if name.starts_with("mora_") {
        "the runtime's names start with `mora_`"
    } else if name == "main" {
        "`main` is the program's entry point"
    } else {
        return None;
    };
    Some(format!(
        "gives `{name}`, a name that is reserved: {reserved}"
    ))
}

#[cfg(test)]
mod tests {
    use mora_diag::Diagnostic;

    use crate::test_db::{TestDb, messages};

    /// The `MR0455` and `MR0508` diagnostics of `text` as the one file of an
    /// application reports them, each with the text it points at.
    fn exports(text: &str) -> Vec<(String, String)> {
        let db = TestDb::new();
        let project = crate::test_support::app(&db, &[("src/Program.mr", text)]);
        shown(text, crate::diagnostics(&db, project))
    }

    /// The same for the one file of the standard library.
    fn std_exports(text: &str) -> Vec<(String, String)> {
        let db = TestDb::new();
        let std = db.std_project(&[("src/Lib.mr", text)]);
        shown(text, crate::diagnostics(&db, std))
    }

    fn shown(text: &str, found: &[Diagnostic]) -> Vec<(String, String)> {
        found
            .iter()
            .filter(|d| matches!(d.code.to_string().as_str(), "MR0455" | "MR0508"))
            .map(|d| (d.code.to_string(), text[d.primary.span.range].to_owned()))
            .collect()
    }

    /// `F() {}` under each attribute in `attributes`, one to a line.
    fn declarations(attributes: &[&str]) -> String {
        attributes
            .iter()
            .enumerate()
            .map(|(at, attribute)| format!("{attribute}\nF{at}() {{}}\n"))
            .collect()
    }

    /// Names a C program can see.
    const NAMES: [&str; 5] = [
        "@Export(Name = \"Greet\")",
        "@Export(Name = \"Main\")",
        "@Export(Name = \"MAIN\")",
        "@Export(Name = \"a1_B\")",
        "@Export(Name = \"mora\")",
    ];

    /// What `@Export` refuses, each with a name that would pass.
    const REFUSED: [&str; 26] = [
        "@Export",
        "@Export()",
        "@Export(\"Greet\")",
        "@Export(Name = \"A\", Name = \"B\")",
        "@Export(Name = \"A\", Other = 1)",
        "@Export(Other = \"A\")",
        "@Export(Name = A)",
        "@Export(Name = `A`)",
        "@Export(Name = \"A\"u8)",
        "@Export(Name = $\"A\")",
        "@Export(Name = \"\")",
        "@Export(Name = \"1A\")",
        "@Export(Name = \"a-b\")",
        "@Export(Name = \"a b\")",
        "@Export(Name = \"\u{e9}\")",
        "@Export(Name = \"_A\")",
        "@Export(Name = \"__a\")",
        "@Export(Name = \"_Z9\")",
        "@Export(Name = \"mora_x\")",
        "@Export(Name = \"mora_\")",
        "@Export(Name = \"main\")",
        "@Export(Name = \"__mora_main\")",
        "@Export(Name = \"_a\")",
        "@Export(Name = \"_\")",
        "@Export(Name = \"_1\")",
        "@Export(Name = \"_start\")",
    ];

    #[test]
    fn an_export_with_a_name_c_can_see_is_mr0508_until_m5_19() {
        let text = declarations(&NAMES);
        let found = exports(&text);
        assert_eq!(
            found,
            NAMES
                .iter()
                .map(|attribute| ("MR0508".to_owned(), (*attribute).to_owned()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_mr0508_of_an_export_says_what_waits_for_what() {
        let db = TestDb::new();
        let text = declarations(&NAMES[..1]);
        let project = crate::test_support::app(&db, &[("src/Program.mr", &text)]);
        let found: Vec<_> = crate::diagnostics(&db, project)
            .iter()
            .filter(|d| d.code.to_string() == "MR0508")
            .cloned()
            .collect();
        assert_eq!(messages(&found), ["`@Export` is not supported until M5.19"]);
    }

    #[test]
    fn an_export_that_gives_no_name_c_can_see_is_mr0455_and_never_both() {
        let text = declarations(&REFUSED);
        let found = exports(&text);
        assert_eq!(
            found,
            REFUSED
                .iter()
                .map(|attribute| ("MR0455".to_owned(), (*attribute).to_owned()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn another_attribute_in_a_file_that_says_export_is_left_alone() {
        let text = "// Export\n@Obsolete\nF() {}\n";
        assert_eq!(exports(text), Vec::<(String, String)>::new());
    }

    #[test]
    fn two_exports_on_one_function_are_each_checked() {
        let text = "@Export(Name = \"main\")\n@Export(Name = \"Greet\")\nF() {}\n";
        assert_eq!(
            exports(text),
            [
                ("MR0455".to_owned(), "@Export(Name = \"main\")".to_owned()),
                ("MR0508".to_owned(), "@Export(Name = \"Greet\")".to_owned()),
            ]
        );
    }

    #[test]
    fn the_standard_library_is_refused_a_bad_name_and_spared_a_good_one() {
        let text = declarations(&["@Export(Name = \"main\")", "@Export(Name = \"Greet\")"]);
        assert_eq!(
            std_exports(&text),
            [("MR0455".to_owned(), "@Export(Name = \"main\")".to_owned())]
        );
    }

    #[test]
    fn an_export_is_found_wherever_it_is_written() {
        let text = "struct S {\n    @Export(Name = \"main\")\n    public M() {}\n}\n\
                    F() {\n    @Export(Name = \"main\")\n    G() {}\n}\n";
        assert_eq!(exports(text).len(), 2, "{:?}", exports(text));
    }
}
