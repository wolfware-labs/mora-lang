use mora_span::{FileId, ProjectKind, SourceText, Span};
use mora_target::RuntimeBuild;

use crate::{DebugInfo, Manifest};

const FILE: FileId = FileId::new(7);
const MINIMAL: &str = "[project]\nname = 'hello'\n";

fn parse(text: &str) -> Manifest {
    Manifest::parse(&SourceText::new(text.to_owned()).unwrap(), FILE).unwrap()
}

fn selected(text: &str, span: Span) -> &str {
    assert_eq!(span.file, FILE);
    let start = usize::from(span.range.start());
    let end = usize::from(span.range.end());
    &text[start..end]
}

fn only_error(text: &str, code: &str) -> mora_diag::Diagnostic {
    let errors = Manifest::parse(&SourceText::new(text.to_owned()).unwrap(), FILE).unwrap_err();
    assert_eq!(errors.len(), 1, "{text:?}: {errors:?}");
    let error = errors.into_iter().next().unwrap();
    assert_eq!(error.code.to_string(), code, "{text:?}");
    error
}

#[test]
fn minimal_project_defaults_to_an_app_and_its_program() {
    let parsed = parse(MINIMAL);
    assert_eq!(parsed.name, "hello");
    assert_eq!(selected(MINIMAL, parsed.name_span), "'hello'");
    assert_eq!(parsed.kind, ProjectKind::App);
    assert_eq!(parsed.entry, "src/Program.mr");
    assert_eq!(parsed.entry_span, None);
    assert_eq!(parsed.version, None);
    assert_eq!(parsed.namespace, None);
    assert_eq!(parsed.namespace_span, None);
    assert_eq!(parsed.dev, Default::default());
    assert_eq!(parsed.release, Default::default());
}

#[test]
fn project_fields_and_overrides_keep_the_written_values() {
    let text = "\u{feff}[\"project\"]\r\nname = '2d'\r\nversion = '1.2.3-rc.1+build'\r\n\
        kind = 'lib'\r\nnamespace = 'Cafe\u{301}.Graphics'\r\nentry = 'src/App/Main.mr'\r\n\
        [profile.dev]\r\noverflow-checks = false\r\nruntime = 'release'\r\ndebug-info = 'none'\r\n\
        [profile.release]\r\noverflow-checks = true\r\nruntime = 'debug'\r\ndebug-info = 'full'\r\n";
    let parsed = parse(text);
    assert_eq!(parsed.name, "2d");
    assert_eq!(selected(text, parsed.name_span), "'2d'");
    assert_eq!(parsed.version.unwrap().to_string(), "1.2.3-rc.1+build");
    assert_eq!(parsed.kind, ProjectKind::Lib);
    assert_eq!(parsed.namespace.as_deref(), Some("Cafe\u{301}.Graphics"));
    assert_eq!(
        selected(text, parsed.namespace_span.unwrap()),
        "'Cafe\u{301}.Graphics'"
    );
    assert_eq!(parsed.entry, "src/App/Main.mr");
    assert_eq!(
        selected(text, parsed.entry_span.unwrap()),
        "'src/App/Main.mr'"
    );
    assert_eq!(parsed.dev.overflow_checks, Some(false));
    assert_eq!(parsed.dev.runtime, Some(RuntimeBuild::Release));
    assert_eq!(parsed.dev.debug_info, Some(DebugInfo::None));
    assert_eq!(parsed.release.overflow_checks, Some(true));
    assert_eq!(parsed.release.runtime, Some(RuntimeBuild::Debug));
    assert_eq!(parsed.release.debug_info, Some(DebugInfo::Full));
}

#[test]
fn dotted_and_inline_tables_have_the_same_meaning() {
    for text in [
        "\"project\".\"name\" = \"hello\"\nprofile.release.debug-info = 'lines'",
        "project = { name = 'hello' }\nprofile = { release = { debug-info = 'lines' } }",
    ] {
        let parsed = parse(text);
        assert_eq!(parsed.name, "hello");
        assert_eq!(parsed.release.debug_info, Some(DebugInfo::Lines));
        assert_eq!(parsed.release.runtime, None);
        assert_eq!(parsed.release.overflow_checks, None);
    }
}

#[test]
fn all_unknown_keys_point_to_their_exact_spelling_in_source_order() {
    let text = "\u{feff}zeta = 1\r\nproject = { \"Name\" = 'mistake', name = 'hello', typ = 1 }\r\n\
        profile.test.runtime = 'debug'\r\nprofile.release = { \"Runtime\" = 'release', overflow = false }\r\n\
        [profile.dev]\r\nlast = true\r\n";
    let errors = Manifest::parse(&SourceText::new(text.to_owned()).unwrap(), FILE).unwrap_err();
    let got: Vec<_> = errors
        .iter()
        .map(|error| (error.code.to_string(), selected(text, error.primary.span)))
        .collect();
    assert_eq!(
        got,
        [
            "zeta",
            "\"Name\"",
            "typ",
            "test",
            "\"Runtime\"",
            "overflow",
            "last"
        ]
        .map(|key| ("MR0500".to_owned(), key))
    );
}

#[test]
fn missing_values_bad_types_and_invalid_toml_are_mr0506() {
    for text in [
        "",
        "[project]",
        "project = []",
        "[project]\nname = 1",
        "[project]\nname = 'hi'\nname = 'bye'",
        "[project]\nname = 'hi'\n[project]",
        "[project]\nname = 'hi'\0",
        "[project",
        "[project]\nname = 'hi'\nkind = 'App'",
        "[project]\nname = 'hi'\nkind = 1",
        "[project]\nname = 'hi'\nnamespace = []",
        "[project]\nname = 'hi'\nentry = true",
        "[project]\nname = 'hi'\nversion = '1.0'",
        "[project]\nname = 'hi'\nversion = 1",
        "[project]\nname = 'hi'\nversion = '01.0.0'",
        "[project]\nname = 'hi'\n[profile]\ndev = 3",
        "[project]\nname = 'hi'\n[profile.dev]\noverflow-checks = 'true'",
        "[project]\nname = 'hi'\n[profile.release]\nruntime = 'other'",
        "[project]\nname = 'hi'\n[profile.dev]\ndebug-info = false",
        "[project]\nname = 'hi'\n[profile.release]\ndebug-info = 'all'",
    ] {
        only_error(text, "MR0506");
    }
}

#[test]
fn invalid_project_names_point_at_the_written_value() {
    let over_limit = "a".repeat(65);
    for name in [
        "Users-Api",
        "-x",
        "x/y",
        r"x\y",
        "..",
        ".",
        "",
        "con",
        "com1",
        "com¹",
        "ﬀ",
        &over_limit,
    ] {
        let value = format!("'{name}'");
        let text = format!("[project]\nname = {value}\n");
        let error = only_error(&text, "MR0504");
        assert_eq!(selected(&text, error.primary.span), value);
    }
}

#[test]
fn entry_components_are_not_limited_to_the_length_of_a_project_name() {
    let entry = format!("src/{}/Program.mr", "a".repeat(65));
    let text = format!("{MINIMAL}entry = '{entry}'\n");
    assert_eq!(parse(&text).entry, entry);
}

#[test]
fn invalid_entry_paths_point_at_the_written_value_on_every_host() {
    for entry in [
        "''",
        "'/abs'",
        "'C:x'",
        r"'C:\x'",
        r"'\\server\x'",
        r"'src\x.mr'",
        "'src/../x.mr'",
        "'src/./x.mr'",
        "'./src/x.mr'",
        "'src//x.mr'",
        "'src/x.mr/'",
        "'x.mr'",
        "'src/x.MR'",
        r#""src/x\u0000.mr""#,
        "'src/C:x.mr'",
        "'src/con.mr'",
    ] {
        let text = format!("{MINIMAL}entry = {entry}\n");
        let error = only_error(&text, "MR0505");
        assert_eq!(selected(&text, error.primary.span), entry);
    }
}

#[test]
fn waiting_sections_name_their_milestone_and_point_at_the_key() {
    for (section, milestone) in [
        ("dependencies", "M3.14"),
        ("features", "M3.15"),
        ("lints", "M3.15"),
    ] {
        let text = format!("{MINIMAL}[{section}]\n");
        let error = only_error(&text, "MR0508");
        assert_eq!(selected(&text, error.primary.span), section);
        assert!(error.message.contains(milestone), "{}", error.message);
    }
}

#[test]
fn a_written_kind_is_read_as_app_or_lib() {
    assert_eq!(
        parse(&format!("{MINIMAL}kind = 'app'\n")).kind,
        ProjectKind::App
    );
    assert_eq!(
        parse(&format!("{MINIMAL}kind = 'lib'\n")).kind,
        ProjectKind::Lib
    );
}

/// `n` dotted key segments, `a1.a2...an`.
fn segments(n: usize) -> String {
    (1..=n)
        .map(|i| format!("a{i}"))
        .collect::<Vec<_>>()
        .join(".")
}

/// Whether parsing `text` refuses it for its nesting (`MR0506`). The cases put
/// their keys before `[project]`, at the top level, where they are unknown
/// keys (`MR0500`) when their nesting passes.
fn refused_for_nesting(text: &str) -> bool {
    Manifest::parse(&SourceText::new(text.to_owned()).unwrap(), FILE)
        .err()
        .is_some_and(|errors| {
            errors
                .iter()
                .any(|error| error.code.to_string() == "MR0506")
        })
}

/// Nesting is counted per construct and refused only above 64: each case
/// sits at the limit, or just past it.
#[test]
fn nesting_is_refused_only_past_the_limit_for_each_construct() {
    let accepted = [
        // A dotted key at the top level, 64 segments deep, and the key after
        // it starts again from the top.
        format!("{} = 0\nx.y = 0\n{MINIMAL}", segments(64)),
        // Under a header each header segment counts twice: `[t]` is 2, so a
        // key there may be 62 segments deep.
        format!("[t]\n{} = 0\n{MINIMAL}", segments(62)),
        // A second header starts from the top, whatever the first one held.
        format!("[{}]\n[b]\nk = 0\n{MINIMAL}", segments(32)),
        // A closed inline table no longer counts for the keys after it.
        format!("{} = {{}}\nx.y = 0\n{MINIMAL}", segments(62)),
        // A scalar ends the dotted key before it: the array after the inline
        // table counts from the outer array, so 62 nested arrays reach 64.
        format!(
            "x = [{{a.b.c = 1}}, {}{}]\n{MINIMAL}",
            "[".repeat(62),
            "]".repeat(62)
        ),
    ];
    for text in &accepted {
        assert!(!refused_for_nesting(text), "{text}");
    }
    let refused = [
        format!("{} = 0\n{MINIMAL}", segments(65)),
        format!("[t]\n{} = 0\n{MINIMAL}", segments(63)),
        // 32 header segments count 64, so any key under them is 65.
        format!("[{}]\nk = 0\n{MINIMAL}", segments(32)),
        // An inline table one below a 64-segment key is 65 deep.
        format!("{} = {{}}\n{MINIMAL}", segments(64)),
        // 33 header segments jump from 33 to 66 without passing 64.
        format!("[{}]\n{MINIMAL}", segments(33)),
        format!(
            "x = [{{a.b.c = 1}}, {}{}]\n{MINIMAL}",
            "[".repeat(63),
            "]".repeat(63)
        ),
    ];
    for text in &refused {
        only_error(text, "MR0506");
    }
}

#[test]
fn dotted_components_contribute_to_the_nesting_of_inline_tables() {
    let dotted = "nested.".repeat(20);
    let table = format!("{{ {dotted}key = ");
    let text = format!("{MINIMAL}deep = {}0{}", table.repeat(4), " }".repeat(4));
    only_error(&text, "MR0506");
}

#[test]
fn excessive_nesting_fails_and_punctuation_in_strings_and_comments_is_ignored() {
    for (open, close) in [("[", "]"), ("{ a = ", " }")] {
        let open = open.repeat(100_000);
        let close = close.repeat(100_000);
        for suffix in ["", &close] {
            only_error(&format!("{MINIMAL}too-deep = {open}0{suffix}"), "MR0506");
        }
    }
    let dotted = "nested.".repeat(100_000);
    for text in [
        format!("{MINIMAL}{dotted}end = 0"),
        format!("{MINIMAL}[{dotted}end]"),
    ] {
        only_error(&text, "MR0506");
    }
    let chars = "{[..]".repeat(1000);
    let text = format!("# {chars}\n{MINIMAL}namespace = '{chars}'\n");
    assert_eq!(parse(&text).namespace.as_deref(), Some(chars.as_str()));
}

#[test]
fn a_profile_value_must_be_a_table() {
    only_error(&format!("profile = true\n{MINIMAL}"), "MR0506");
}
