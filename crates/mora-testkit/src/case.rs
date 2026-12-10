//! A case and its optional project manifest and source files (§20.1).

use mora_span::without_bom;

/// A case split into the project it describes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Case {
    /// The text of `mora.toml`, when the case writes one.
    pub manifest: Option<String>,
    /// The files, in the order of the case.
    pub files: Vec<CaseFile>,
}

/// One file of a case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaseFile {
    /// The path diagnostics show.
    pub shown: String,
    /// The explicit path in the project, or `None` for its entry file.
    pub path: Option<String>,
    /// The file's text.
    pub text: String,
}

const MANIFEST: &str = "//@ manifest";
const FILE: &str = "//@ file";

/// Splits the case `text`, found at `path`, into its project.
pub fn split(path: &str, text: &str) -> Result<Case, String> {
    let mut case = Case::default();
    let mut current: Option<CaseFile> = None;
    // A leading byte order mark is not part of the first line's directive; it
    // stays in the entry file's own text.
    let body = without_bom(text);
    let mut single = text[..text.len() - body.len()].to_owned();
    let mut preamble_has_code = false;
    for (number, line) in (1usize..).zip(body.split_inclusive('\n')) {
        let Some(directive) = line.trim_start().strip_prefix("//@") else {
            if let Some(file) = &mut current {
                file.text.push_str(line);
            } else {
                let content = line.trim();
                preamble_has_code |= !content.is_empty() && !content.starts_with("//");
                single.push_str(line);
            }
            continue;
        };
        let directive = directive.trim_start();
        let mut words = directive.split_whitespace();
        match words.next() {
            Some("file") => {
                if preamble_has_code {
                    return Err(format!("only comments come before the first `{FILE}`"));
                }
                let (Some(file), None) = (words.next(), words.next()) else {
                    return Err(format!("line {number}: `{FILE}` takes one path"));
                };
                if !file.starts_with("src/") || !file.ends_with(".mr") {
                    return Err(format!(
                        "line {number}: `{FILE}` takes a path such as `src/Store/UserStore.mr`"
                    ));
                }
                case.files.extend(current.take());
                if case.files.iter().any(|it| it.path.as_deref() == Some(file)) {
                    return Err(format!("line {number}: `{file}` is listed twice"));
                }
                current = Some(CaseFile {
                    shown: file.to_owned(),
                    path: Some(file.to_owned()),
                    text: String::new(),
                });
            }
            Some("manifest") => {
                if current.is_some() || preamble_has_code {
                    return Err(format!(
                        "line {number}: `{MANIFEST}` comes before the source files"
                    ));
                }
                let payload = &directive["manifest".len()..];
                let payload = payload.strip_prefix([' ', '\t']).unwrap_or(payload);
                case.manifest
                    .get_or_insert_with(String::new)
                    .push_str(payload);
                if line.ends_with("\r\n") {
                    single.push_str("\r\n");
                } else if line.ends_with('\n') {
                    single.push('\n');
                }
            }
            Some("project") => {
                return Err(format!(
                    "line {number}: use `{MANIFEST}` for the project manifest"
                ));
            }
            _ => {
                return Err(format!(
                    "line {number}: `//@` is followed by `manifest` or `file`"
                ));
            }
        }
    }
    case.files.push(current.unwrap_or_else(|| CaseFile {
        shown: path.to_owned(),
        path: None,
        text: single,
    }));
    Ok(case)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_explicit_manifest_can_precede_named_source_files() {
        let text = "// a comment\r\n//@ manifest [project]\r\n//@ manifest name = 'users-api'  \r\n\
                    //@ file src/Program.mr\nreturn 0;\n";
        let case = split("a.mr", text).unwrap();
        assert_eq!(
            case.manifest.as_deref(),
            Some("[project]\r\nname = 'users-api'  \r\n")
        );
        assert_eq!(case.files[0].text, "return 0;\n");
    }

    #[test]
    fn obsolete_project_directives_name_the_replacement() {
        let error = split("a.mr", "//@ project kind=lib\n").unwrap_err();
        assert!(error.contains("`//@ manifest`"), "{error}");
    }

    #[test]
    fn a_case_without_directives_is_one_implicit_file() {
        let case = split("tests/ui/a.mr", "let x = 1;\n").unwrap();
        assert_eq!(case.manifest, None);
        assert_eq!(
            case.files,
            [CaseFile {
                shown: "tests/ui/a.mr".into(),
                path: None,
                text: "let x = 1;\n".into(),
            }]
        );
    }

    #[test]
    fn file_lines_split_the_case() {
        let text = "// a comment\n//@ manifest project = { name = 'users-api', entry = 'src/Main.mr' }\n\
                    //@ file src/Main.mr\nlet x = 1;\n//@ file src/Store/A.mr\nclass A {}\n";
        let case = split("tests/ui/a.mr", text).unwrap();
        let files: Vec<_> = case
            .files
            .iter()
            .map(|file| (file.path.as_deref(), file.text.as_str()))
            .collect();
        assert_eq!(
            files,
            [
                (Some("src/Main.mr"), "let x = 1;\n"),
                (Some("src/Store/A.mr"), "class A {}\n")
            ]
        );
    }

    #[test]
    fn manifest_directives_leave_source_line_numbers_in_place() {
        let text =
            "// a comment\r\n//@ manifest [project]\r\n//@ manifest name = 'app'\r\nreturn 0;\r\n";
        let case = split("a.mr", text).unwrap();
        assert_eq!(case.files[0].text, "// a comment\r\n\r\n\r\nreturn 0;\r\n");
    }

    #[test]
    fn problems_name_their_line() {
        let error = split("a.mr", "// one\n// two\n//@ file A.mr\n").unwrap_err();
        assert!(error.starts_with("line 3: "), "{error}");
    }

    #[test]
    fn a_leading_bom_does_not_hide_the_first_directive() {
        // A manifest line first.
        let case = split("a.mr", "\u{FEFF}//@ manifest [project]\nlet x = 1;\n").unwrap();
        assert_eq!(case.manifest.as_deref(), Some("[project]\n"));

        // A file line first: the directive still opens the file.
        let case = split("a.mr", "\u{FEFF}//@ file src/A.mr\nclass A {}\n").unwrap();
        let files: Vec<_> = case
            .files
            .iter()
            .map(|f| (f.path.as_deref(), f.text.as_str()))
            .collect();
        assert_eq!(files, [(Some("src/A.mr"), "class A {}\n")]);

        // A manifest line, then a file line: the error blames the right line.
        let error = split(
            "a.mr",
            "\u{FEFF}//@ manifest [project]\n//@ file src/A.mr\n//@ manifest [x]\n",
        )
        .unwrap_err();
        assert!(error.starts_with("line 3: "), "{error}");
    }

    #[test]
    fn the_bom_stays_in_the_entry_files_own_text() {
        let text = "\u{FEFF}let x = 1;\n";
        let case = split("a.mr", text).unwrap();
        assert_eq!(case.files[0].text, text);
    }

    #[test]
    fn malformed_cases_are_rejected() {
        let bad = [
            ("let x = 1;\n//@ file src/A.mr\n", "only comments"),
            ("//@ file A.mr\n", "takes a path"),
            ("//@ file src/A.mr src/B.mr\n", "one path"),
            ("//@ file src/A.mr\n//@ file src/A.mr\n", "listed twice"),
            (
                "//@ file src/A.mr\n//@ manifest [project]\n",
                "comes before",
            ),
            ("return 0;\n//@ manifest [project]\n", "comes before"),
            ("//@ files src/A.mr\n", "followed by"),
        ];
        for (text, problem) in bad {
            let error = split("a.mr", text).unwrap_err();
            assert!(error.contains(problem), "{text:?}: {error}");
        }
    }
}
