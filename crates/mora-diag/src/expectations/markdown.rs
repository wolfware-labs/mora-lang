//! Executable examples and fenced code blocks in the repository's Markdown.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, OffsetIter, Parser, Tag, TagEnd};

use super::is_expectation;
use crate::{Code, Severity};

/// An executable example.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Example {
    /// `2.1#1` in the spec, `MR0300#1` in an error page.
    pub id: String,
    /// `path:line` of the block's first line, relative to the repository root.
    pub at: String,
    /// What the first line says the example does.
    pub expects: Expects,
    /// The block, without its fences.
    pub text: String,
}

/// What an example's first line says it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expects {
    /// `// expect:`: the program runs and prints what its `// expect:` lines say.
    Output,
    /// `// error:` or `// warning:`: the compiler reports this code with this
    /// severity, and no error with another code.
    Diagnostic(Severity, Code),
}

/// A top-level ATX heading, a fenced code block or an indented one.
#[derive(Debug)]
pub enum MarkdownItem<'a> {
    /// The source line of a heading.
    Heading(&'a str),
    /// A fenced code block, including those ended by a container or EOF.
    Block(CodeBlock),
    /// An indented code block, which holds no example: only where it is.
    IndentedBlock {
        /// The one-based number of its first line.
        line: usize,
    },
}

/// A fenced code block.
#[derive(Debug)]
pub struct CodeBlock {
    /// The opening fence's info string.
    pub language: String,
    /// The one-based number of the line after the opening fence.
    pub first_line: usize,
    /// The code with a newline after each line.
    pub text: String,
    /// Whether the block has an explicit closing fence.
    pub closed: bool,
}

/// Reads top-level ATX headings and CommonMark code blocks.
pub fn markdown_items(source: &str) -> impl Iterator<Item = MarkdownItem<'_>> {
    let input = parser_input(source);
    let mut events = Parser::new(&input).into_offset_iter();
    let mut items = Vec::new();
    let mut containers = 0;
    let mut previous_opener = 0;
    let mut first_line = 2;
    while let Some((event, span)) = events.next() {
        if let Event::Start(Tag::CodeBlock(_)) = event {
            first_line += input[previous_opener..span.start].matches('\n').count();
            previous_opener = span.start;
        }
        match event {
            Event::Start(Tag::BlockQuote(_) | Tag::List(_)) => containers += 1,
            Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_)) => containers -= 1,
            Event::Start(Tag::Heading { .. }) if containers == 0 => {
                if let Some(line) = source[span]
                    .split(['\r', '\n'])
                    .next()
                    .filter(|line| line.starts_with('#'))
                {
                    items.push(MarkdownItem::Heading(line));
                }
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)) => {
                // `first_line` counts from the line after a fence; an
                // indented block starts on its first code line.
                items.push(MarkdownItem::IndentedBlock {
                    line: first_line - 1,
                });
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                let (text, closed) = fenced_body(source, &input, span, &mut events);
                items.push(MarkdownItem::Block(CodeBlock {
                    language: info.trim().to_owned(),
                    first_line,
                    text,
                    closed,
                }));
            }
            _ => {}
        }
    }
    items.into_iter()
}

/// Normalizes bare carriage returns and tabs after potential closers for
/// pulldown-cmark. Equal byte lengths preserve source offsets.
fn parser_input(source: &str) -> Cow<'_, str> {
    let mut input = Cow::Borrowed(source);
    let mut offset = 0;
    for line in source.split_inclusive(['\r', '\n']) {
        let end = offset + line.len();
        if line.ends_with('\r') && source.as_bytes().get(end) != Some(&b'\n') {
            input.to_mut().replace_range(end - 1..end, "\n");
        }
        let content = line.trim_end_matches(['\r', '\n']);
        let trimmed = content.trim_end_matches([' ', '\t']);
        let trailing = &content[trimmed.len()..];
        if trimmed.ends_with("```") || trimmed.ends_with("~~~") {
            input.to_mut().replace_range(
                offset + trimmed.len()..offset + content.len(),
                &" ".repeat(trailing.len()),
            );
        }
        offset = end;
    }
    input
}

/// Reads the code and checks for a fence after its last text span.
/// Each fragment is cut to the tabs of the original, since the parser's
/// input has them as spaces after a fence; the indentation it makes up has
/// an empty span and so no tab. A fragment that is not the input at its
/// span panics rather than cutting the wrong bytes.
fn fenced_body(
    source: &str,
    input: &str,
    span: Range<usize>,
    events: &mut OffsetIter<'_>,
) -> (String, bool) {
    let block = &input[span.clone()];
    let mut content_end = span.start + block.split_inclusive('\n').next().map_or(0, str::len);
    let mut body = String::new();
    for (event, text_span) in events {
        match event {
            Event::Text(text) => {
                assert!(
                    text_span.is_empty() || *text == input[text_span.clone()],
                    "code text {text:?} is not the input at {text_span:?}"
                );
                let mut from = 0;
                for (tab, _) in source[text_span.clone()].match_indices('\t') {
                    body.push_str(&text[from..tab]);
                    body.push('\t');
                    from = tab + 1;
                }
                body.push_str(&text[from..]);
            }
            Event::End(TagEnd::CodeBlock) => break,
            _ => continue,
        }
        content_end = text_span.end;
    }
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    let marker = char::from(block.as_bytes()[0]);
    let closed = input[content_end..span.end]
        .trim_end_matches([' ', '\t', '\r', '\n'])
        .ends_with(marker);
    (body, closed)
}

/// The examples of one Markdown file. An error page passes its code as
/// `page`, which names all of its examples. Otherwise numbered headings name
/// them, and `0` names those before the first one.
pub fn extract(path: &str, page: Option<&str>, text: &str) -> Vec<Example> {
    let mut examples = Vec::new();
    let mut section = page.unwrap_or("0").to_owned();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for item in markdown_items(text) {
        let block = match item {
            MarkdownItem::Heading(line) => {
                if let Some(number) = section_number(line).filter(|_| page.is_none()) {
                    section = number.to_owned();
                }
                continue;
            }
            MarkdownItem::Block(block) if block.language == "mora" => block,
            MarkdownItem::Block(_) | MarkdownItem::IndentedBlock { .. } => continue,
        };
        let Some(expects) = block.text.lines().next().and_then(expects) else {
            continue;
        };
        let count = counts.entry(section.clone()).or_default();
        *count += 1;
        examples.push(Example {
            id: format!("{section}#{count}"),
            at: format!("{path}:{}", block.first_line),
            expects,
            text: block.text,
        });
    }
    examples
}

/// The number of a numbered heading such as `### 10.4 Borrowing` or
/// `## 2. A tour`.
fn section_number(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches('#');
    if rest.len() == line.len() {
        return None;
    }
    let number = rest
        .strip_prefix([' ', '\t'])?
        .split([' ', '\t'])
        .find(|part| !part.is_empty())?;
    let number = number.strip_suffix('.').unwrap_or(number);
    let numbered = number
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    numbered.then_some(number)
}

/// What an example's first line says it does, if it is an example: a run
/// expectation of §20.1, plain or marked for a profile, makes it a program
/// to run.
pub fn expects(first: &str) -> Option<Expects> {
    let first = first.trim();
    if is_expectation(first) {
        return Some(Expects::Output);
    }
    let markers = [
        ("// error:", Severity::Error),
        ("// warning:", Severity::Warning),
    ];
    markers.iter().find_map(|(marker, severity)| {
        let code = first.strip_prefix(marker)?.split_whitespace().next()?;
        Some(Expects::Diagnostic(*severity, code.parse().ok()?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "\
# Title

```mora
// expect: before any section
```

## 2. Tour

### 2.1 Hello

```mora
// expect: Hello
Console.WriteLine(\"Hello\");
```

```mora
// not an example
```

```rust
// expect: not Mora
```

```sh
# 9.9 a shell comment, not a heading
```

```mora
// error: MR0300 used after a move
var b = a;
Use(a);
```

### 2.2 More

```mora
// warning: MR2002
F();
```
";

    #[test]
    fn examples_are_numbered_within_their_section() {
        let examples = extract("doc.md", None, DOC);
        let ids: Vec<_> = examples
            .iter()
            .map(|e| (e.id.as_str(), e.at.as_str()))
            .collect();
        assert_eq!(
            ids,
            [
                ("0#1", "doc.md:4"),
                ("2.1#1", "doc.md:12"),
                ("2.1#2", "doc.md:29"),
                ("2.2#1", "doc.md:37"),
            ]
        );
        assert_eq!(
            examples[1].text,
            "// expect: Hello\nConsole.WriteLine(\"Hello\");\n"
        );
        assert_eq!(examples[1].expects, Expects::Output);
        assert_eq!(
            examples[2].expects,
            Expects::Diagnostic(Severity::Error, "MR0300".parse().unwrap())
        );
        assert_eq!(
            examples[3].expects,
            Expects::Diagnostic(Severity::Warning, "MR2002".parse().unwrap())
        );
    }

    #[test]
    fn an_indented_block_is_reported_by_its_first_line() {
        // A fenced block's indented lines are its code, not a block.
        let text = "```mora\n    x\n```\n\n    let y = 1;\n\n> a\n>\n>     z\n";
        let items: Vec<_> = markdown_items(text).collect();
        let [
            MarkdownItem::Block(fenced),
            MarkdownItem::IndentedBlock { line: indented },
            MarkdownItem::IndentedBlock { line: quoted },
        ] = items.as_slice()
        else {
            panic!("{items:?}");
        };
        assert_eq!(fenced.first_line, 2);
        assert_eq!((*indented, *quoted), (5, 9));
    }

    #[test]
    fn a_tab_ending_a_code_line_stays_a_tab() {
        // The quote takes one column of the tab, so the rest is rebuilt
        // as spaces: the text is not a slice of the source.
        let items: Vec<_> = markdown_items("> ```mora\n>\t// expect: x\t\n> ```\n").collect();
        let [MarkdownItem::Block(block)] = items.as_slice() else {
            panic!("{items:?}");
        };
        assert_eq!(block.text, "  // expect: x\t\n");
        assert!(block.closed);
    }

    #[test]
    fn a_block_without_code_is_closed_by_its_fence_alone() {
        for (text, closed) in [
            ("```mora\n```\n", true),
            ("```\n", false),
            // The info string ends in the fence character.
            ("~~~ a~\n", false),
        ] {
            let items: Vec<_> = markdown_items(text).collect();
            let [MarkdownItem::Block(block)] = items.as_slice() else {
                panic!("{text:?}: {items:?}");
            };
            assert_eq!(block.text, "", "{text:?}");
            assert_eq!(block.closed, closed, "{text:?}");
        }
    }

    #[test]
    fn any_run_expectation_starts_a_program_example() {
        for first in [
            "// expect: a",
            "// stderr: a",
            "// exit: 3",
            "// exit[debug]: 101",
            "// expect[release]: a",
        ] {
            assert_eq!(expects(first), Some(Expects::Output), "{first}");
        }
        assert_eq!(expects("// expected: a"), None);
        assert_eq!(expects("let x = 1;"), None);
    }

    #[test]
    fn pages_name_examples_after_their_code() {
        let page = "# MR0300: x\n\n## 1. Failing example\n\n```mora\n// error: MR0300\n```\n\n## 2. Fixed example\n\n```mora\n// expect: ok\n```\n";
        let examples = extract("docs/errors/MR0300.md", Some("MR0300"), page);
        let ids: Vec<_> = examples.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["MR0300#1", "MR0300#2"]);
    }

    #[test]
    fn headings_need_a_number_to_start_a_section() {
        assert_eq!(section_number("### 10.4 Borrowing"), Some("10.4"));
        assert_eq!(section_number("## 2. Tour"), Some("2"));
        assert_eq!(section_number("## Appendix"), None);
        assert_eq!(section_number("10.4 not a heading"), None);
    }

    #[test]
    fn spaces_and_tabs_separate_the_section_number_from_its_heading() {
        for heading in [
            "## 2.4 Tour",
            "##  2.4  Tour",
            "##\t2.4 Tour",
            "## 2.4\tTour",
            "## \t2.4. \tTour",
        ] {
            let text = format!("{heading}\n\n## Appendix\n\n```mora\n// expect: x\n```\n");
            let examples = extract("doc.md", None, &text);
            assert_eq!(examples.len(), 1, "{heading:?}");
            assert_eq!(examples[0].id, "2.4#1", "{heading:?}");
        }
    }

    #[test]
    fn only_well_formed_numbers_change_the_section() {
        for heading in [
            "##",
            "## \t. Empty",
            "## .2 First part missing",
            "## 2..4 Middle part missing",
            "## 2.4.. Final part missing",
            "## 2.4b Not a number",
            "##2.4 Missing space\n--------------------",
        ] {
            let text = format!("## 1. Tour\n\n{heading}\n\n```mora\n// expect: x\n```\n");
            let examples = extract("doc.md", None, &text);
            assert_eq!(examples.len(), 1, "{heading:?}");
            assert_eq!(examples[0].id, "1#1", "{heading:?}");
        }
    }

    #[test]
    fn other_languages_end_only_at_their_fence() {
        let text = "```sh\necho\n# 9.9 a shell comment\n```\n\n```mora\n// expect: x\n```\n";
        let examples = extract("doc.md", None, text);
        let ids: Vec<_> = examples.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["0#1"]);
    }

    #[test]
    fn standalone_mora_fences_include_an_annotated_block_at_eof() {
        let text = concat!(
            "````markdown\n```mora\n// expect: template\n```\n````\n",
            "~~~mora\n// expect: tilde\n~~~\n",
            "````mora\n// expect: wide\n````\n",
            "```mora\n// expect: eof\nEof();",
        );
        let found = extract("doc.md", None, text);
        let examples: Vec<_> = found
            .iter()
            .map(|example| {
                (
                    example.id.as_str(),
                    example.at.as_str(),
                    example.text.as_str(),
                )
            })
            .collect();
        assert_eq!(
            examples,
            [
                ("0#1", "doc.md:7", "// expect: tilde\n"),
                ("0#2", "doc.md:10", "// expect: wide\n"),
                ("0#3", "doc.md:13", "// expect: eof\nEof();\n"),
            ]
        );
    }

    #[test]
    fn an_example_in_a_two_digit_ordered_list_is_extracted() {
        let text = concat!(
            "## 2. Tour\n\n",
            "10. Example\n\n",
            "    ```mora\n",
            "    // expect: listed\n",
            "    Console.WriteLine(\"listed\");\n",
            "    ```\n",
        );
        assert_eq!(
            extract("doc.md", None, text),
            [Example {
                id: "2#1".into(),
                at: "doc.md:6".into(),
                expects: Expects::Output,
                text: "// expect: listed\nConsole.WriteLine(\"listed\");\n".into(),
            }]
        );
    }

    #[test]
    fn nested_containers_preserve_code_indentation_and_normalize_crlf() {
        let text = concat!(
            "> 10. Example\r\n",
            ">\r\n",
            ">      ~~~~mora\r\n",
            ">     // stderr: first\r\n",
            ">       Call();\r\n",
            ">     \tTabbed();\r\n",
            ">     ~~~\r\n",
            ">     ~~~~~ \r\n",
        );
        assert_eq!(
            extract("doc.md", None, text),
            [Example {
                id: "0#1".into(),
                at: "doc.md:4".into(),
                expects: Expects::Output,
                text: "// stderr: first\n Call();\n Tabbed();\n~~~\n".into(),
            }]
        );
    }

    #[test]
    fn an_implicit_quote_end_keeps_the_example_and_the_next_heading() {
        let text = concat!(
            "> ```mora\n",
            "> // expect: quoted\n",
            "> Call();\n",
            "## 3. Next\n",
            "```mora\n",
            "// expect: next\n",
            "```\n",
        );
        let found = extract("doc.md", None, text);
        assert_eq!(
            found,
            [
                Example {
                    id: "0#1".into(),
                    at: "doc.md:2".into(),
                    expects: Expects::Output,
                    text: "// expect: quoted\nCall();\n".into(),
                },
                Example {
                    id: "3#1".into(),
                    at: "doc.md:6".into(),
                    expects: Expects::Output,
                    text: "// expect: next\n".into(),
                },
            ]
        );
    }

    #[test]
    fn a_literal_fence_and_a_commented_heading_are_ignored() {
        let text = concat!(
            "## 2. Real heading\n\n",
            "    ```mora\n",
            "    // expect: indented code\n",
            "    ```\n\n",
            "<!--\n",
            "## 9. Commented heading\n",
            "```mora\n",
            "// expect: in a comment\n",
            "```\n",
            "-->\n\n",
            "```mora\n",
            "// expect: example\n",
            "```\n",
        );
        assert_eq!(
            extract("doc.md", None, text),
            [Example {
                id: "2#1".into(),
                at: "doc.md:15".into(),
                expects: Expects::Output,
                text: "// expect: example\n".into(),
            }]
        );
    }

    #[test]
    fn indented_top_level_headings_name_examples_inside_containers() {
        let text = concat!(
            "  ## 2. Tour\n\n",
            "> ## 8. Quoted heading\n\n",
            "10. Example\n\n",
            "    ## 9. List heading\n\n",
            "    ```mora\n",
            "    // expect: listed\n",
            "    Call();\n",
            "    ```\n",
        );
        assert_eq!(
            extract("doc.md", None, text),
            [Example {
                id: "2#1".into(),
                at: "doc.md:10".into(),
                expects: Expects::Output,
                text: "// expect: listed\nCall();\n".into(),
            }]
        );
    }

    #[test]
    fn bare_carriage_returns_separate_markdown_lines() {
        let text = concat!(
            "## 2. Tour\r\r",
            "10. Example\r\r",
            "    ```mora\r",
            "    // expect: listed\r",
            "    Call();\r",
            "    ```\r",
        );
        assert_eq!(
            extract("doc.md", None, text),
            [Example {
                id: "2#1".into(),
                at: "doc.md:6".into(),
                expects: Expects::Output,
                text: "// expect: listed\nCall();\n".into(),
            }]
        );
    }

    #[test]
    fn mixed_line_endings_preserve_line_numbers_and_literal_tabs() {
        let text = concat!(
            "  ## 3. Mixed\r\n\r",
            "10. Example\n\r\n",
            "    ````mora\r",
            "    // stderr: first\r\n",
            "    ```\t\n",
            "      Call();\r",
            "    ````\t\r",
            "## 4. Next\n",
            "```mora\n",
            "// expect: next\r",
            "Next();",
        );
        assert_eq!(
            extract("doc.md", None, text),
            [
                Example {
                    id: "3#1".into(),
                    at: "doc.md:6".into(),
                    expects: Expects::Output,
                    text: "// stderr: first\n```\t\n  Call();\n".into(),
                },
                Example {
                    id: "4#1".into(),
                    at: "doc.md:12".into(),
                    expects: Expects::Output,
                    text: "// expect: next\nNext();\n".into(),
                },
            ]
        );
    }

    #[test]
    fn only_an_explicit_fence_closes_a_block() {
        for (text, closed, body) in [
            ("## Section\n\n```text\n```", true, ""),
            ("```text", false, ""),
            ("> ```text\n> FF\n> ```` ", true, "FF\n"),
            ("> ```text\n> FF\n> ```` extra", false, "FF\n```` extra\n"),
            ("> ```text\n> FF\n>   ", false, "FF\n"),
            ("~~~text\nFF\n~~~~\t\n", true, "FF\n"),
            ("````text\nFF\n```\t\n````\t", true, "FF\n```\t\n"),
            ("```text\nFF\n~~~~\t", false, "FF\n~~~~\t\n"),
            ("> ```text\n> FF\n\n```", false, "FF\n"),
            ("````text\nFF\n```", false, "FF\n```\n"),
            ("```text\nFF\n    ```", false, "FF\n    ```\n"),
        ] {
            let block = markdown_items(text)
                .find_map(|item| match item {
                    MarkdownItem::Block(block) => Some(block),
                    _ => None,
                })
                .unwrap();
            assert_eq!(block.closed, closed, "{text:?}");
            assert_eq!(block.text, body, "{text:?}");
        }
    }

    #[test]
    fn a_fence_on_the_last_line_holds_no_example() {
        assert_eq!(extract("doc.md", None, "# 1. One\n\n```mora\n"), []);
    }
}
