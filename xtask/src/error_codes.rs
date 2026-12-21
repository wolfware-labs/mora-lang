//! `cargo xtask error-codes`: checks the code registry against the spec,
//! the error pages and every place that uses a code (§17.6, §20.4).
//!
//! A code is *used* when a crate refers to `codes::MRnnnn`, a UI test
//! expects it with `//~ ERROR MRnnnn` or `//~ WARNING MRnnnn`, or a `mora`
//! example in the spec or a page starts with `// error: MRnnnn` or
//! `// warning: MRnnnn`. Every used code needs a registry entry and a page.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use mora_diag::expectations::{self, CodeBlock, Expects, MarkdownItem};
use mora_diag::registry::{CodeRange, Entry};
use mora_diag::{Code, codes};

use crate::paths::{self, PAGE_TEMPLATE, PAGES, SPEC};

/// A code at a place in the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    /// The code used.
    pub code: Code,
    /// `path:line`, relative to the repository root.
    pub at: String,
}

/// The parts of the repository the check reads.
#[derive(Debug, Default)]
pub struct Repo {
    /// The text of `docs/design/mora.md`.
    pub spec: String,
    /// File name and text of every file in `docs/errors/`.
    pub pages: Vec<(String, String)>,
    /// Every code that crate sources, UI tests and executable examples use.
    pub uses: Vec<Use>,
    /// Lines in crate sources that name a code in a way the check cannot
    /// follow, with the reason.
    pub bypasses: Vec<(String, &'static str)>,
}

impl Repo {
    /// The pages, without the template.
    pub fn code_pages(&self) -> impl Iterator<Item = &(String, String)> {
        self.pages.iter().filter(|(file, _)| file != PAGE_TEMPLATE)
    }
}

/// The crate that owns the registry, where constructing codes is allowed.
const REGISTRY_CRATE: &str = "mora-diag";

/// Ways of naming a code that would hide a use from the check.
const BYPASSES: &[(&str, &str)] = &[
    (
        "Code::new(",
        "report registered codes as `codes::MRnnnn`, not `Code::new`",
    ),
    (
        "codes::{",
        "name each code as `codes::MRnnnn`; a braced import hides the use",
    ),
    (
        "codes::*",
        "name each code as `codes::MRnnnn`; a glob import hides the use",
    ),
];

/// What the check found wrong, one problem per place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The range table of §17.6 and the registry's ranges differ.
    RangeTable {
        spec: Vec<String>,
        registry: Vec<String>,
    },
    /// A registered code that does not come after the one before it.
    Unsorted { code: Code },
    /// A registered code outside every range.
    OutOfRange { code: Code, at: String },
    /// A code the spec or a use names, missing from the registry.
    Unregistered { code: Code, at: String },
    /// A registered code the spec never mentions.
    NotInSpec { code: Code },
    /// A used code without a page in `docs/errors/`.
    MissingPage { code: Code, at: String },
    /// A file in `docs/errors/` that is not a page for a registered code.
    StrayPage { file: String },
    /// A page whose title, sections or examples do not follow the template.
    BadPage { file: String, reason: String },
    /// A crate names a code in a way that hides the use.
    Bypass { at: String, reason: &'static str },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::RangeTable { spec, registry } => write!(
                f,
                "{SPEC}: the §17.6 range table does not match RANGES in crates/mora-diag/src/registry.rs\n  spec:     {}\n  registry: {}",
                spec.join("; "),
                registry.join("; ")
            ),
            Problem::Unsorted { code } => {
                write!(f, "registry: {code} is out of order or listed twice")
            }
            Problem::OutOfRange { code, at } => {
                write!(f, "{at}: {code} is outside every range of §17.6")
            }
            Problem::Unregistered { code, at } => {
                write!(f, "{at}: {code} is not in crates/mora-diag/src/registry.rs")
            }
            Problem::NotInSpec { code } => write!(
                f,
                "registry: {code} is registered but {SPEC} never mentions it"
            ),
            Problem::MissingPage { code, at } => {
                write!(
                    f,
                    "{at}: {code} is used but {PAGES}/{code}.md does not exist"
                )
            }
            Problem::StrayPage { file } => write!(
                f,
                "{PAGES}/{file}: not {PAGE_TEMPLATE} or a page for a registered code"
            ),
            Problem::BadPage { file, reason } => write!(f, "{PAGES}/{file}: {reason}"),
            Problem::Bypass { at, reason } => write!(f, "{at}: {reason}"),
        }
    }
}

/// The codes whose failing inputs are properties of the file or source tree.
/// Their pages show the input in a `text` block (§20.4).
pub const NOT_TEXT: &[Code] = &[codes::MR0001, codes::MR0003, codes::MR0507, codes::MR0509];

/// Checks a repository against a registry; `not_text` lists the codes whose
/// failing example is a `text` block ([`NOT_TEXT`]).
pub fn check(
    repo: &Repo,
    ranges: &[CodeRange],
    codes: &[Entry],
    not_text: &[Code],
) -> Vec<Problem> {
    let mut problems = Vec::new();
    let lookup = |code: Code| codes.iter().find(|entry| entry.code == code).copied();
    let in_range = |code: Code| ranges.iter().any(|range| range.contains(code));

    let spec_ranges = range_rows(&repo.spec);
    let registry_ranges: Vec<String> = ranges
        .iter()
        .map(|r| range_text(r.first, r.last, r.kind))
        .collect();
    if spec_ranges != registry_ranges {
        problems.push(Problem::RangeTable {
            spec: spec_ranges,
            registry: registry_ranges,
        });
    }

    for pair in codes.windows(2) {
        if pair[0].code >= pair[1].code {
            problems.push(Problem::Unsorted { code: pair[1].code });
        }
    }
    for entry in codes {
        if !in_range(entry.code) {
            problems.push(Problem::OutOfRange {
                code: entry.code,
                at: "registry".into(),
            });
        }
    }

    let mentions = spec_mentions(&repo.spec);
    for mention in &mentions {
        if !in_range(mention.code) {
            problems.push(Problem::OutOfRange {
                code: mention.code,
                at: mention.at.clone(),
            });
        } else if lookup(mention.code).is_none() {
            problems.push(Problem::Unregistered {
                code: mention.code,
                at: mention.at.clone(),
            });
        }
    }
    for entry in codes {
        if !mentions.iter().any(|m| m.code == entry.code) {
            problems.push(Problem::NotInSpec { code: entry.code });
        }
    }

    let page_codes: Vec<Code> = repo
        .pages
        .iter()
        .filter_map(|(file, _)| page_code(file))
        .collect();
    let mut uses = repo.uses.clone();
    uses.extend(examples(SPEC, &repo.spec));
    // The template holds placeholder examples, not uses.
    for (file, text) in repo.code_pages() {
        uses.extend(examples(&format!("{PAGES}/{file}"), text));
    }
    for used in &uses {
        if lookup(used.code).is_none() {
            problems.push(Problem::Unregistered {
                code: used.code,
                at: used.at.clone(),
            });
        } else if !page_codes.contains(&used.code) {
            problems.push(Problem::MissingPage {
                code: used.code,
                at: used.at.clone(),
            });
        }
    }

    for (file, text) in repo.code_pages() {
        match page_code(file).and_then(lookup) {
            Some(entry) => {
                if let Err(reason) = check_page(entry, text, not_text.contains(&entry.code)) {
                    problems.push(Problem::BadPage {
                        file: file.clone(),
                        reason,
                    });
                }
            }
            None => problems.push(Problem::StrayPage { file: file.clone() }),
        }
    }
    for (at, reason) in &repo.bypasses {
        problems.push(Problem::Bypass {
            at: at.clone(),
            reason,
        });
    }
    problems.dedup();
    problems
}

/// The code a page file name stands for: `MR0310.md` gives `MR0310`.
fn page_code(file: &str) -> Option<Code> {
    file.strip_suffix(".md")?.parse().ok()
}

/// The rows of the §17.6 range table as [`range_text`] shows them.
fn range_rows(spec: &str) -> Vec<String> {
    spec.lines()
        .filter_map(range_row)
        .map(|(first, last, kind)| range_text(first, last, kind))
        .collect()
}

/// A range as the range-table problem shows it: `MR0001-MR0099 Lexical`.
fn range_text(first: Code, last: Code, kind: &str) -> String {
    format!("{first}-{last} {kind}")
}

/// The first code, last code and kind of a row of the §17.6 range table.
fn range_row(line: &str) -> Option<(Code, Code, &str)> {
    let rest = line.strip_prefix("| `")?;
    let (first, rest) = rest.split_once("`-`")?;
    let (last, rest) = rest.split_once("` | ")?;
    let kind = rest.strip_suffix(" |")?;
    Some((first.parse().ok()?, last.parse().ok()?, kind))
}

/// Every code the spec names outside the range table.
fn spec_mentions(spec: &str) -> Vec<Use> {
    let mut mentions = Vec::new();
    for (number, line) in (1usize..).zip(spec.lines()) {
        if range_row(line).is_some() {
            continue;
        }
        for code in codes_in(line) {
            mentions.push(Use {
                code,
                at: format!("{SPEC}:{number}"),
            });
        }
    }
    mentions
}

/// Every `MR` followed by exactly four digits, with no letter or digit
/// on either side.
pub fn codes_in(line: &str) -> Vec<Code> {
    let bytes = line.as_bytes();
    let mut codes = Vec::new();
    let mut start = 0;
    while let Some(found) = line[start..].find("MR") {
        let at = start + found;
        start = at + 2;
        let end = at + 6;
        let before_ok = at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
        let after_ok = bytes.get(end).is_none_or(|b| !b.is_ascii_alphanumeric());
        if before_ok
            && after_ok
            && let Some(code) = line.get(at..end).and_then(|text| text.parse().ok())
        {
            codes.push(code);
        }
    }
    codes
}

/// Codes expected by the executable examples of a Markdown file: `mora`
/// blocks whose first line is `// error: MRnnnn` or `// warning: MRnnnn`.
fn examples(path: &str, text: &str) -> Vec<Use> {
    expectations::extract(path, None, text)
        .into_iter()
        .filter_map(|example| match example.expects {
            Expects::Diagnostic(_, code) => Some(Use {
                code,
                at: example.at,
            }),
            Expects::Output => None,
        })
        .collect()
}

/// The template sections of `docs/errors/README.md`, in order.
const SECTIONS: &[&str] = &["Failing example", "Fixed example"];

/// A page has its code and summary as the title, the [`SECTIONS`] in
/// order, only fenced code blocks, each closed by its fence, and an
/// executable example in each example section, except that the failing
/// example of a code whose input is `not_text` is a `text` block and no
/// `mora` one. No other page has a `text` block in its failing example.
fn check_page(entry: Entry, text: &str, not_text: bool) -> Result<(), String> {
    let Entry { code, summary } = entry;
    let title = format!("# {code}: {summary}");
    if text.lines().next() != Some(title.as_str()) {
        return Err(format!("the first line must be `{title}`"));
    }
    let items: Vec<MarkdownItem<'_>> = expectations::markdown_items(text).collect();
    for item in &items {
        match item {
            // `first_line` is the line after the opening fence.
            MarkdownItem::Block(block) if !block.closed => {
                return Err(format!(
                    "the code block on line {} has no closing fence",
                    block.first_line - 1
                ));
            }
            MarkdownItem::IndentedBlock { line } => {
                return Err(format!(
                    "the code block on line {line} is indented; use a fenced block"
                ));
            }
            MarkdownItem::Heading(_) | MarkdownItem::Block(_) => {}
        }
    }
    let sections = sections(items);
    let headings: Vec<&str> = sections.iter().map(|(heading, _)| *heading).collect();
    if headings != SECTIONS {
        return Err(format!(
            "the sections must be `## {}`, in that order",
            SECTIONS.join("`, `## ")
        ));
    }
    let failing_section = &sections[0].1;
    let failing = failing_section
        .iter()
        .find(|block| block.language == "mora");
    let text_blocks = || {
        failing_section
            .iter()
            .filter(|block| block.language == "text")
    };
    if not_text {
        let shown_as_text = text_blocks().any(|block| !block.text.trim().is_empty());
        if !shown_as_text || failing.is_some() {
            return Err(format!(
                "{code}'s input cannot be text: the failing example must be a `text` block showing it, and no `mora` block"
            ));
        }
    } else if text_blocks().next().is_some() {
        return Err(format!(
            "only the codes of `NOT_TEXT` in xtask/src/error_codes.rs may have a `text` block in the failing example; {code} needs a `mora` one and no `text` one"
        ));
    }
    if !not_text
        && !matches!(
            failing
                .and_then(|block| block.text.lines().next())
                .and_then(expectations::expects),
            Some(Expects::Diagnostic(_, found)) if found == code
        )
    {
        return Err(format!(
            "the failing example must be a `mora` block whose first line is `// error: {code}` or `// warning: {code}`"
        ));
    }
    let fixed = sections[1]
        .1
        .iter()
        .find(|block| block.language == "mora")
        .and_then(|block| block.text.lines().next());
    if !fixed.is_some_and(|line| line.starts_with("// expect:")) {
        return Err(
            "the fixed example must be a `mora` block whose first line is `// expect:`".into(),
        );
    }
    Ok(())
}

/// The `## ` sections of a Markdown text's items, with all fenced code
/// blocks in each; blocks before the first section are dropped.
fn sections(items: Vec<MarkdownItem<'_>>) -> Vec<(&str, Vec<CodeBlock>)> {
    let mut sections: Vec<(&str, Vec<CodeBlock>)> = Vec::new();
    for item in items {
        match item {
            MarkdownItem::Heading(line) => {
                if let Some(heading) = line.strip_prefix("## ") {
                    sections.push((heading, Vec::new()));
                }
            }
            MarkdownItem::Block(block) => {
                if let Some((_, blocks)) = sections.last_mut() {
                    blocks.push(block);
                }
            }
            MarkdownItem::IndentedBlock { .. } => {}
        }
    }
    sections
}

/// Reads the spec, the pages and the uses in crate sources and UI tests.
pub fn load(root: &Path) -> io::Result<Repo> {
    let spec = fs::read_to_string(root.join(SPEC))?;
    let pages = read_pages(root)?;

    let mut uses = Vec::new();
    let mut bypasses = Vec::new();
    let crates = root.join("crates");
    for file in paths::files_with_extension(&crates, "rs")? {
        let Some(crate_name) = source_crate(&crates, &file) else {
            continue;
        };
        let at = paths::relative(root, &file);
        let text = fs::read_to_string(&file)?;
        if crate_name != REGISTRY_CRATE {
            for (number, line) in (1usize..).zip(text.lines()) {
                for (pattern, reason) in BYPASSES {
                    if path_matches(line, pattern).next().is_some() {
                        bypasses.push((format!("{at}:{number}"), *reason));
                    }
                }
            }
        }
        scan(&at, &text, &mut uses, |line| {
            path_matches(line, "codes::")
                .filter_map(|rest| {
                    let boundary = rest
                        .as_bytes()
                        .get(6)
                        .is_none_or(|b| !b.is_ascii_alphanumeric());
                    rest.get(..6).filter(|_| boundary)?.parse().ok()
                })
                .collect()
        });
    }
    for file in paths::files_with_extension(&root.join("tests").join("ui"), "mr")? {
        let text = fs::read_to_string(&file)?;
        scan(&paths::relative(root, &file), &text, &mut uses, |line| {
            expectations::line_annotations(line)
                .into_iter()
                .filter_map(|annotation| annotation.ok().map(|(_, code)| code))
                .collect()
        });
    }
    Ok(Repo {
        spec,
        pages,
        uses,
        bypasses,
    })
}

/// File name and text of every file in `docs/errors/`, sorted by name; none
/// when the directory does not exist. The spec-example check keeps its own
/// copy, `read_pages` in `crates/mora-testkit/src/spec_examples.rs`, since
/// xtask builds without the test kit.
pub fn read_pages(root: &Path) -> io::Result<Vec<(String, String)>> {
    let mut pages = Vec::new();
    let dir = root.join(PAGES);
    if dir.is_dir() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_file()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                pages.push((name.to_owned(), fs::read_to_string(&path)?));
            }
        }
    }
    pages.sort();
    Ok(pages)
}

/// The crate a file belongs to when it is in that crate's `src`
/// directory: `crates/<name>/src/...`. Only the path below `crates` counts,
/// so a checkout inside a directory named `src` changes nothing.
fn source_crate<'a>(crates: &Path, file: &'a Path) -> Option<&'a str> {
    let mut components = file.strip_prefix(crates).ok()?.components();
    let name = components.next()?.as_os_str().to_str()?;
    (components.next()?.as_os_str() == "src").then_some(name)
}

/// The text after each match of `pattern` in `line` that starts a path
/// segment: `codes::` in `mora_diag::codes::MR0001`, but not in
/// `barcodes::X`.
fn path_matches<'a>(line: &'a str, pattern: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    line.match_indices(pattern)
        .filter_map(move |(index, found)| {
            let before = line[..index].chars().next_back();
            let starts_segment = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            starts_segment.then(|| &line[index + found.len()..])
        })
}

/// Adds to `uses` the codes that `codes` finds on each line of `text`, the
/// file at `at`.
fn scan(at: &str, text: &str, uses: &mut Vec<Use>, codes: impl Fn(&str) -> Vec<Code>) {
    for (number, line) in (1usize..).zip(text.lines()) {
        for code in codes(line) {
            uses.push(Use {
                code,
                at: format!("{at}:{number}"),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mora_diag::registry::{CODES, RANGES};

    use super::*;

    const LEXICAL: &[CodeRange] = &[CodeRange::new(1, 99, "Lexical")];

    const MR0001: Entry = Entry {
        code: Code::new(1),
        summary: "a source file is not UTF-8",
    };

    const SPEC_TEXT: &str = "\
| `MR0001`-`MR0099` | Lexical |

A file that is not UTF-8 is error `MR0001`.
";

    const PAGE: &str = include_str!("../fixtures/error-codes/unregistered/docs/errors/MR0001.md");

    #[test]
    fn pages_are_the_files_in_the_pages_directory() {
        let root = paths::scratch("read-pages");
        assert_eq!(read_pages(&root).unwrap(), Vec::<(String, String)>::new());
        let pages = root.join(PAGES);
        fs::create_dir_all(pages.join("dir.md")).unwrap();
        fs::write(pages.join("MR0002.md"), "two").unwrap();
        fs::write(pages.join("MR0001.md"), "one").unwrap();
        assert_eq!(
            read_pages(&root).unwrap(),
            [
                ("MR0001.md".to_owned(), "one".to_owned()),
                ("MR0002.md".to_owned(), "two".to_owned()),
            ]
        );
    }

    fn repo(spec: &str, pages: &[(&str, &str)], uses: &[(u16, &str)]) -> Repo {
        Repo {
            spec: spec.into(),
            pages: pages
                .iter()
                .map(|(file, text)| ((*file).into(), (*text).into()))
                .collect(),
            uses: uses
                .iter()
                .map(|(code, at)| Use {
                    code: Code::new(*code),
                    at: (*at).into(),
                })
                .collect(),
            ..Repo::default()
        }
    }

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/error-codes/unregistered")
    }

    #[test]
    fn fixture_with_an_unregistered_code_fails() {
        let repo = load(&fixture()).unwrap();
        let problems: Vec<String> = check(&repo, LEXICAL, &[MR0001], &[])
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            problems,
            [
                "docs/design/mora.md:7: MR0004 is not in crates/mora-diag/src/registry.rs",
                "tests/ui/encoding.mr:2: MR2002 is not in crates/mora-diag/src/registry.rs",
                "tests/ui/nested/unknown.mr:2: MR0042 is not in crates/mora-diag/src/registry.rs",
                "crates/demo/src/bypass.rs:1: name each code as `codes::MRnnnn`; a braced import hides the use",
                "crates/demo/src/bypass.rs:2: name each code as `codes::MRnnnn`; a glob import hides the use",
                "crates/demo/src/bypass.rs:5: report registered codes as `codes::MRnnnn`, not `Code::new`",
            ]
        );
    }

    #[test]
    fn fixture_uses_come_from_sources_and_ui_tests_only() {
        let repo = load(&fixture()).unwrap();
        let uses: Vec<String> = repo
            .uses
            .iter()
            .map(|u| format!("{} {}", u.at, u.code))
            .collect();
        assert_eq!(
            uses,
            [
                "crates/demo/src/lib.rs:2 MR0001",
                "crates/demo/src/lib.rs:7 MR0001",
                "tests/ui/encoding.mr:1 MR0001",
                "tests/ui/encoding.mr:2 MR0001",
                "tests/ui/encoding.mr:2 MR2002",
                "tests/ui/nested/unknown.mr:2 MR0042",
            ]
        );
    }

    #[test]
    fn only_paths_below_crates_decide_what_is_a_source() {
        let crates = Path::new("/home/dev/src/mora/crates");
        let file = |rest: &str| crates.join(rest);
        assert_eq!(source_crate(crates, &file("demo/src/lib.rs")), Some("demo"));
        assert_eq!(source_crate(crates, &file("demo/src/a/b.rs")), Some("demo"));
        assert_eq!(source_crate(crates, &file("demo/tests/t.rs")), None);
        assert_eq!(source_crate(crates, &file("demo/benches/src/x.rs")), None);
        assert_eq!(source_crate(crates, &file("lib.rs")), None);
    }

    #[test]
    fn patterns_must_start_a_path_segment() {
        let after = |line: &'static str, pattern: &'static str| -> Vec<&'static str> {
            path_matches(line, pattern).collect()
        };
        assert_eq!(after("mora_diag::codes::MR0001;", "codes::"), ["MR0001;"]);
        assert_eq!(after("codes::MR0001", "codes::"), ["MR0001"]);
        assert_eq!(
            after("barcodes::{A} my_codes::B", "codes::"),
            Vec::<&str>::new()
        );
        assert_eq!(
            after("ErrorCode::new(1) Code::new(2)", "Code::new("),
            ["2)"]
        );
        assert_eq!(after("mora_diag::Code::new(3)", "Code::new("), ["3)"]);
    }

    #[test]
    fn clean_repo_passes() {
        let repo = repo(SPEC_TEXT, &[("MR0001.md", PAGE)], &[(1, "src/lib.rs:3")]);
        assert_eq!(check(&repo, LEXICAL, &[MR0001], &[]), []);
    }

    #[test]
    fn used_code_without_a_page_fails() {
        let repo = repo(SPEC_TEXT, &[], &[(1, "src/lib.rs:3")]);
        assert_eq!(
            check(&repo, LEXICAL, &[MR0001], &[]),
            [Problem::MissingPage {
                code: Code::new(1),
                at: "src/lib.rs:3".into()
            }]
        );
    }

    #[test]
    fn example_in_the_spec_counts_as_a_use() {
        let spec = format!("{SPEC_TEXT}\n```mora\n// error: MR0001\nlet x = 1;\n```\n");
        let problems = check(&repo(&spec, &[], &[]), LEXICAL, &[MR0001], &[]);
        assert_eq!(
            problems,
            [Problem::MissingPage {
                code: Code::new(1),
                at: "docs/design/mora.md:6".into()
            }]
        );
    }

    #[test]
    fn page_without_a_registered_code_fails() {
        let repo = repo(
            SPEC_TEXT,
            &[
                ("MR0001.md", PAGE),
                ("MR0002.md", PAGE),
                ("notes.md", ""),
                ("README.md", ""),
            ],
            &[],
        );
        assert_eq!(
            check(&repo, LEXICAL, &[MR0001], &[]),
            [
                Problem::StrayPage {
                    file: "MR0002.md".into()
                },
                Problem::StrayPage {
                    file: "notes.md".into()
                },
            ]
        );
    }

    #[test]
    fn code_outside_its_range_fails() {
        let spec = format!("{SPEC_TEXT}Unknown escape is `MR0150`.\n");
        let stray = Entry {
            code: Code::new(150),
            summary: "x",
        };
        let problems = check(&repo(&spec, &[], &[]), LEXICAL, &[MR0001, stray], &[]);
        assert_eq!(
            problems,
            [
                Problem::OutOfRange {
                    code: Code::new(150),
                    at: "registry".into()
                },
                Problem::OutOfRange {
                    code: Code::new(150),
                    at: "docs/design/mora.md:4".into()
                },
            ]
        );
    }

    #[test]
    fn registry_and_spec_must_agree() {
        let unsorted = [
            MR0001,
            Entry {
                code: Code::new(5),
                summary: "x",
            },
            MR0001,
        ];
        let problems = check(
            &repo("| `MR0001`-`MR0050` | Lexical |\n", &[], &[]),
            LEXICAL,
            &unsorted,
            &[],
        );
        assert!(
            matches!(problems[0], Problem::RangeTable { .. }),
            "{problems:?}"
        );
        assert!(problems.contains(&Problem::Unsorted { code: Code::new(1) }));
        assert!(problems.contains(&Problem::NotInSpec { code: Code::new(5) }));
    }

    #[test]
    fn malformed_pages_are_reported() {
        let cases = [
            (PAGE.replace("# MR0001:", "# MR0002:"), "first line"),
            (
                PAGE.replace(MR0001.summary, "a different summary"),
                "first line",
            ),
            (PAGE.replace("## Failing example", "## Example"), "sections"),
            (
                PAGE.replace("// error: MR0001", "// note: MR0001"),
                "failing example",
            ),
            (PAGE.replace("// expect:", "// output:"), "fixed example"),
        ];
        for (page, expected) in cases {
            let problems = check(
                &repo(SPEC_TEXT, &[("MR0001.md", &page)], &[]),
                LEXICAL,
                &[MR0001],
                &[],
            );
            let [Problem::BadPage { reason, .. }] = problems.as_slice() else {
                panic!("{expected}: {problems:?}");
            };
            assert!(reason.contains(expected), "{reason}");
        }
    }

    /// A failing input given as bytes, as a page of a code whose input
    /// cannot be text shows it.
    const BYTES: &str = "The bytes of `src/Program.mr`:\n\n```text\n6C 65 74 20 FF\n```\n\n";

    /// [`PAGE`] with its failing example given as [`BYTES`].
    fn not_text_page() -> String {
        let failing = PAGE.find("## Failing example").unwrap();
        let fixed = PAGE.find("## Fixed example").unwrap();
        format!(
            "{}## Failing example\n\n{BYTES}{}",
            &PAGE[..failing],
            &PAGE[fixed..]
        )
    }

    #[test]
    fn a_listed_code_shows_its_failing_input_as_text() {
        let repo = repo(SPEC_TEXT, &[("MR0001.md", &not_text_page())], &[]);
        assert_eq!(check(&repo, LEXICAL, &[MR0001], &[MR0001.code]), []);
    }

    #[test]
    fn a_listed_code_requires_a_closed_nonempty_text_block() {
        for example in [
            "Only prose ending with ```text\n",
            "```text\n  \n```\n",
            "```text\n6C 65 74 20 FF\n",
            "````markdown\n```text\n6C 65 74 20 FF\n```\n````\n",
        ] {
            let page = not_text_page().replace(BYTES, example);
            let repo = repo(SPEC_TEXT, &[("MR0001.md", &page)], &[]);
            let problems = check(&repo, LEXICAL, &[MR0001], &[MR0001.code]);
            assert!(
                matches!(problems.as_slice(), [Problem::BadPage { .. }]),
                "{example:?}: {problems:?}"
            );
        }
    }

    #[test]
    fn failing_sections_validate_quoted_text_and_mora_blocks() {
        const TEXT: &str = "> ```text\n> 6C 65 74 20 FF\n";
        const MORA: &str = "> ```mora\n> // error: MR0001\n";
        const CLOSE: &str = "> ```\n";

        let page = not_text_page();
        for (example, valid_for_bytes, valid_for_source) in [
            (format!("{TEXT}{CLOSE}\n"), true, false),
            (format!("{TEXT}\n"), false, false),
            (format!("{MORA}{CLOSE}\n"), false, true),
            (format!("{MORA}\n"), false, false),
            // A `text` block beside a `mora` one is refused for source too.
            (format!("{BYTES}{MORA}{CLOSE}\n"), false, false),
            (format!("{BYTES}{MORA}\n"), false, false),
        ] {
            let page = page.replace(BYTES, &example);
            for (not_text, valid) in [(true, valid_for_bytes), (false, valid_for_source)] {
                let result = check_page(MR0001, &page, not_text);
                assert_eq!(
                    result.is_ok(),
                    valid,
                    "{example:?} bytes={not_text}: {result:?}"
                );
            }
        }
    }

    /// The reason a page gives for the unclosed block whose opening fence
    /// is the last `opener` in `page`.
    fn unclosed_reason(page: &str, opener: &str) -> String {
        let line = page[..page.rfind(opener).unwrap()].lines().count() + 1;
        format!("the code block on line {line} has no closing fence")
    }

    #[test]
    fn an_unclosed_block_anywhere_on_the_page_fails_it() {
        // A quote ends its fenced block without a closing fence, so the
        // next heading is still read.
        let unclosed = "> ```text\n> 6C 65 74 20 FF\n\n";
        let title = PAGE.find('\n').unwrap() + 1;
        let closer = PAGE.find("```\n").unwrap() + "```\n".len();
        let pages = [
            // Before the first section, which no section holds.
            format!("{}\n{unclosed}{}", &PAGE[..title], &PAGE[title..]),
            // In the failing example, after its closed block.
            format!("{}\n{unclosed}{}", &PAGE[..closer], &PAGE[closer..]),
            // In the fixed example.
            format!("{}\n{unclosed}", PAGE),
        ];
        for page in pages {
            assert_eq!(
                check_page(MR0001, &page, false),
                Err(unclosed_reason(&page, "> ```text")),
                "{page:?}"
            );
        }
    }

    #[test]
    fn an_indented_block_anywhere_on_the_page_fails_it() {
        let indented = "    let x = 1;\n\n";
        let title = PAGE.find('\n').unwrap() + 1;
        let closer = PAGE.find("```\n").unwrap() + "```\n".len();
        let pages = [
            format!("{}\n{indented}{}", &PAGE[..title], &PAGE[title..]),
            format!("{}\n{indented}{}", &PAGE[..closer], &PAGE[closer..]),
            format!("{}\n{indented}", PAGE),
        ];
        for page in pages {
            let line = page[..page.find(indented).unwrap()].lines().count() + 1;
            assert_eq!(
                check_page(MR0001, &page, false),
                Err(format!(
                    "the code block on line {line} is indented; use a fenced block"
                )),
                "{page:?}"
            );
        }
    }

    #[test]
    fn a_fixed_example_needs_its_closing_fence() {
        let page = not_text_page();
        let unclosed = page.trim_end().strip_suffix("```").unwrap();
        let repo = repo(SPEC_TEXT, &[("MR0001.md", unclosed)], &[]);
        let problems = check(&repo, LEXICAL, &[MR0001], &[MR0001.code]);
        let expected = unclosed_reason(unclosed, "```mora");
        assert!(
            matches!(problems.as_slice(), [Problem::BadPage { reason, .. }]
                if *reason == expected),
            "{problems:?}"
        );
    }

    /// [`PAGE`] with [`BYTES`] added to its failing example, which keeps
    /// its `mora` block.
    fn both_blocks_page() -> String {
        let heading = "## Failing example\n\n";
        let at = PAGE.find(heading).unwrap() + heading.len();
        format!("{}{BYTES}{}", &PAGE[..at], &PAGE[at..])
    }

    #[test]
    fn a_listed_code_with_a_text_and_a_mora_failing_example_fails() {
        let repo = repo(SPEC_TEXT, &[("MR0001.md", &both_blocks_page())], &[]);
        let problems = check(&repo, LEXICAL, &[MR0001], &[MR0001.code]);
        assert!(
            matches!(problems.as_slice(), [Problem::BadPage { reason, .. }]
                if reason.contains("`text` block")),
            "{problems:?}"
        );
    }

    #[test]
    fn an_unlisted_code_with_a_text_and_a_mora_failing_example_fails() {
        let repo = repo(SPEC_TEXT, &[("MR0001.md", &both_blocks_page())], &[]);
        let problems = check(&repo, LEXICAL, &[MR0001], &[]);
        assert!(
            matches!(problems.as_slice(), [Problem::BadPage { reason, .. }]
                if reason.contains("only the codes of `NOT_TEXT`")),
            "{problems:?}"
        );
    }

    #[test]
    fn an_unlisted_code_with_an_empty_text_block_beside_its_mora_example_fails() {
        let page = both_blocks_page().replace("6C 65 74 20 FF\n", "  \n");
        let repo = repo(SPEC_TEXT, &[("MR0001.md", &page)], &[]);
        let problems = check(&repo, LEXICAL, &[MR0001], &[]);
        assert!(
            matches!(problems.as_slice(), [Problem::BadPage { reason, .. }]
                if reason.contains("only the codes of `NOT_TEXT`")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_listed_code_has_no_mora_failing_example() {
        let repo = repo(SPEC_TEXT, &[("MR0001.md", PAGE)], &[]);
        let problems = check(&repo, LEXICAL, &[MR0001], &[MR0001.code]);
        assert!(
            matches!(problems.as_slice(), [Problem::BadPage { reason, .. }]
                if reason.contains("`text` block")),
            "{problems:?}"
        );
    }

    #[test]
    fn only_a_listed_code_shows_its_failing_input_as_text() {
        let repo = repo(SPEC_TEXT, &[("MR0001.md", &not_text_page())], &[]);
        let problems = check(&repo, LEXICAL, &[MR0001], &[]);
        assert!(
            matches!(problems.as_slice(), [Problem::BadPage { reason, .. }]
                if reason.contains("only the codes of `NOT_TEXT`")),
            "{problems:?}"
        );
    }

    #[test]
    fn the_page_template_is_not_a_use() {
        let template = "# MRnnnn: title\n\n```mora\n// error: MR0002\n```\n";
        let repo = repo(
            SPEC_TEXT,
            &[("MR0001.md", PAGE), ("README.md", template)],
            &[],
        );
        assert_eq!(check(&repo, LEXICAL, &[MR0001], &[]), []);
    }

    #[test]
    fn codes_need_word_boundaries() {
        let found: Vec<String> = codes_in("MR0001, `MR0310`; xMR0002 MR00030 MR12 MR9999")
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(found, ["MR0001", "MR0310", "MR9999"]);
    }

    #[test]
    fn repository_passes() {
        let repo = load(&paths::root()).unwrap();
        let problems = check(&repo, RANGES, CODES, NOT_TEXT);
        assert!(problems.is_empty(), "{problems:#?}");
    }
}
