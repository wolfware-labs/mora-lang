//! The parser never panics, keeps every byte of its input, reports errors
//! inside the text, and builds a tree within `MAX_DEPTH` levels and
//! `MAX_NODE_DEPTH` nodes (spec §3.1, §14.4, §20.1).

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let parse = mora_syntax::parse(text);
    assert_eq!(parse.syntax().text(), text, "the tree lost or changed text");
    let len = mora_syntax::SyntaxNode::text_range(&parse.syntax()).end();
    for error in parse.errors() {
        assert!(error.range.end() <= len, "error past the end: {error:?}");
    }
    if let Err(message) = mora_syntax::check_depths(parse.syntax()) {
        panic!("depth bound exceeded: {message}");
    }
});
