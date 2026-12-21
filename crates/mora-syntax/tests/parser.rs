// Test code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Parser snapshot tests (M1.3). Each `tests/parser/ok/*.mr` and
//! `tests/parser/err/*.mr` file sits next to a `.rast` file holding its tree
//! and its errors. `ok` files must parse without errors. To update the
//! snapshots after a deliberate change, run
//! `MORA_BLESS=1 cargo test -p mora-syntax --test parser` and review the diff.
//! The tests by grammar area are in `tests/grammar`.

use std::fmt::Write;
use std::path::Path;

use mora_diag::expectations::{Expects, MarkdownItem, extract, markdown_items};
use mora_syntax::parse;

mod common;

// The snapshots and every helper here that parses run it.
use common::assert_errors_hold_tokens;

fn render(text: &str) -> String {
    assert_errors_hold_tokens(text);
    let parse = parse(text);
    let mut out = parse.syntax().debug_tree();
    for error in parse.errors() {
        // Writing to a `String` cannot fail.
        let _ = writeln!(
            out,
            "error {} {:?}: {}",
            error.code, error.range, error.message
        );
    }
    out
}

#[test]
fn a_refused_character_in_a_comment_leaves_the_tree_as_it_was() {
    let text = "// \u{202e}\nlet x = 1;";
    let clean = "// \nlet x = 1;";
    let kinds = |source: &str| {
        assert_errors_hold_tokens(source);
        parse(source)
            .syntax()
            .descendants()
            .map(|n| n.kind())
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(text), kinds(clean));
    let parsed = parse(text);
    assert_eq!(parsed.errors().len(), 1);
    let error = &parsed.errors()[0];
    assert_eq!(error.code, mora_diag::codes::MR0017);
    assert_eq!(error.range, mora_span::TextRange::new(3.into(), 6.into()));
}

#[test]
fn snapshots() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parser");
    let bless = std::env::var_os("MORA_BLESS").is_some();
    let mut failures = Vec::new();
    let mut count = 0;
    for group in ["ok", "err"] {
        let mut files: Vec<_> = std::fs::read_dir(dir.join(group))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "mr"))
            .collect();
        files.sort();
        for path in files {
            count += 1;
            let text = std::fs::read_to_string(&path).unwrap();
            let parse = parse(&text);
            assert_eq!(
                parse.syntax().text(),
                text,
                "{}: not lossless",
                path.display()
            );
            let has_errors = !parse.errors().is_empty();
            if (group == "ok") == has_errors {
                failures.push(format!(
                    "{}: {}",
                    path.display(),
                    if has_errors {
                        "unexpected errors"
                    } else {
                        "expected errors"
                    }
                ));
            }
            let rendered = render(&text);
            let snapshot = path.with_extension("rast");
            if bless {
                std::fs::write(&snapshot, &rendered).unwrap();
            } else if std::fs::read_to_string(&snapshot).ok().as_deref() != Some(rendered.as_str())
            {
                failures.push(format!(
                    "{}: snapshot differs; run MORA_BLESS=1 cargo test -p mora-syntax --test parser\n{rendered}",
                    path.display()
                ));
            }
        }
    }
    assert!(count >= 10, "found only {count} parser tests");
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn every_spec_example_parses_without_panicking() {
    let root = mora_test_support::repo_root();
    let spec = std::fs::read_to_string(root.join("docs/design/mora.md")).unwrap();
    let mut count = 0;
    for item in markdown_items(&spec) {
        if let MarkdownItem::Block(block) = item
            && block.language == "mora"
        {
            let text = block.text;
            assert_eq!(parse(&text).syntax().text(), text);
            count += 1;
        }
    }
    assert!(count >= 20, "{count}");
}

/// Every runnable example in the spec and the error pages parses without errors.
#[test]
fn every_runnable_example_parses_cleanly() {
    let root = mora_test_support::repo_root();
    let mut docs = vec![root.join("docs/design/mora.md")];
    for entry in std::fs::read_dir(root.join("docs/errors")).unwrap() {
        let path = entry.unwrap().path();
        if path.file_name().is_some_and(|name| name != "README.md") {
            docs.push(path);
        }
    }
    let mut checked = 0;
    let mut failures = Vec::new();
    for doc in docs {
        let text = std::fs::read_to_string(&doc).unwrap();
        for example in extract(&doc.display().to_string(), None, &text) {
            if example.expects != Expects::Output {
                continue;
            }
            checked += 1;
            let errors: Vec<_> = parse(&example.text)
                .errors()
                .iter()
                .map(|error| error.message.clone())
                .collect();
            if !errors.is_empty() {
                failures.push(format!("{}: {errors:?}\n{}", example.at, example.text));
            }
        }
    }
    assert!(checked >= 10, "{checked}");
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
