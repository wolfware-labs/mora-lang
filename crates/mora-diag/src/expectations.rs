//! The expectations written into Mora source and Markdown, read the same way
//! by the test harnesses and the repository checks: the `//~` annotations of
//! UI tests, the run expectations of run tests (§20.1), and the executable
//! examples of the spec and of the error pages (§20.4).
//!
//! An example is a `mora` code block whose first line is a run expectation,
//! `// error: MRnnnn` or `// warning: MRnnnn`. Its id is the number of the
//! section it is in, or the code of its page, and its position among the
//! examples there: `2.1#1`, `MR0300#2`.

use crate::{Code, Severity};

// The unit tests build the reader without the feature, so that a test run of
// this crate alone, as cargo-mutants makes, still checks it.
#[cfg(any(test, feature = "markdown"))]
mod markdown;

#[cfg(any(test, feature = "markdown"))]
pub use markdown::{CodeBlock, Example, Expects, MarkdownItem, expects, extract, markdown_items};

/// The marker of an expected line of standard output.
pub const EXPECT: &str = "// expect";

/// The marker of an expected line of standard error.
pub const STDERR: &str = "// stderr";

/// The marker of the expected exit code.
pub const EXIT: &str = "// exit";

/// The marker of an architecture on which to skip a run case.
pub const SKIP: &str = "// skip";

/// The annotations of one line, in order. Text after the code is a comment.
/// A `//~` that is not followed by `ERROR` or `WARNING` and a code gives an
/// error naming what it found.
pub fn line_annotations(line: &str) -> Vec<Result<(Severity, Code), String>> {
    line.match_indices("//~")
        .map(|(at, _)| {
            let mut words = line[at + 3..].split_whitespace();
            let severity = match words.next() {
                Some("ERROR") => Severity::Error,
                Some("WARNING") => Severity::Warning,
                other => {
                    return Err(format!(
                        "`//~` must be followed by ERROR or WARNING, not `{}`",
                        other.unwrap_or("")
                    ));
                }
            };
            let Some(code) = words.next() else {
                return Err("`//~` needs a code after the severity".to_owned());
            };
            code.parse::<Code>()
                .map(|code| (severity, code))
                .map_err(|error| error.to_string())
        })
        .collect()
}

/// The name in `marker[name]:` at the start of `line`, `None` for a plain
/// `marker:`, and the text after the colon; `None` for a line that starts
/// with neither.
pub fn split_marker<'a>(line: &'a str, marker: &str) -> Option<(Option<&'a str>, &'a str)> {
    let rest = line.strip_prefix(marker)?;
    if let Some(rest) = rest.strip_prefix(':') {
        return Some((None, rest));
    }
    let (name, rest) = rest.strip_prefix('[')?.split_once("]:")?;
    Some((Some(name), rest))
}

/// Whether `line` starts with the marker of a run expectation, plain or
/// marked for a profile, as `// expect:` or `// exit[debug]:`. A name that
/// is not a profile counts too, so that the run harness reports it.
pub fn is_expectation(line: &str) -> bool {
    let line = line.trim_start();
    [EXPECT, STDERR, EXIT]
        .iter()
        .any(|marker| split_marker(line, marker).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(text: &str) -> Code {
        text.parse().unwrap()
    }

    #[test]
    fn line_annotations_read_each_marker_on_the_line() {
        assert_eq!(
            line_annotations("f(b); //~ ERROR MR0320 moved //~ WARNING MR2002"),
            [
                Ok((Severity::Error, code("MR0320"))),
                Ok((Severity::Warning, code("MR2002"))),
            ]
        );
        assert_eq!(line_annotations("let a = 1;"), []);
        assert_eq!(
            line_annotations("a //~ NOTE MR0300 //~ ERROR MR300 //~"),
            [
                Err("`//~` must be followed by ERROR or WARNING, not `NOTE`".to_owned()),
                Err("`MR300` is not a diagnostic code like `MR0310`".to_owned()),
                Err("`//~` must be followed by ERROR or WARNING, not ``".to_owned()),
            ]
        );
        assert_eq!(
            line_annotations("a //~ WARNING"),
            [Err("`//~` needs a code after the severity".to_owned())]
        );
    }

    #[test]
    fn expectation_markers_are_plain_or_marked() {
        for line in [
            "// expect: a",
            "// stderr: a",
            "// exit: 1",
            "  // exit[debug]: 101",
            "// expect[release]: a",
            "// stderr[fast]: a",
        ] {
            assert!(is_expectation(line), "{line}");
        }
        for line in [
            "// expected: a",
            "// expect[debug] a",
            "// error: MR0300",
            "let x = 1;",
        ] {
            assert!(!is_expectation(line), "{line}");
        }
    }

    #[test]
    fn a_skip_marker_is_not_a_spec_expectation() {
        let line = "// skip[arch]: unsupported";
        assert_eq!(
            split_marker(line, SKIP),
            Some((Some("arch"), " unsupported"))
        );
        assert!(!is_expectation(line));
    }

    #[test]
    fn split_marker_gives_the_profile_name_and_the_text_after_the_colon() {
        assert_eq!(split_marker("// exit: 3", EXIT), Some((None, " 3")));
        assert_eq!(
            split_marker("// expect[debug]: a", EXPECT),
            Some((Some("debug"), " a"))
        );
        assert_eq!(split_marker("// expect: a", STDERR), None);
        assert_eq!(split_marker("// expect[debug a", EXPECT), None);
    }
}
