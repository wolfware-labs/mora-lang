//! Check that each mutation exclusion names exactly one mutant (§20.5).

use std::fmt;
use std::path::Path;
use std::process::Command;

use regex::Regex;
use toml::de::DeTable;

use crate::paths::MUTANTS_CONFIG;
use crate::tools;

/// One pattern in the top-level `exclude_re` array.
#[derive(Debug)]
pub struct Entry {
    /// The first line of the string in the configuration, starting at one.
    line: usize,
    /// The expression after TOML has decoded the string.
    pattern: String,
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset].matches('\n').count() + 1
}

/// Read position patterns and retain the source line of each one.
pub fn entries(text: &str) -> Result<Vec<Entry>, String> {
    let table = DeTable::parse(text).map_err(|error| format!("{MUTANTS_CONFIG}: {error}"))?;
    let table = table.get_ref();
    if let Some(value) = table.get("examine_re") {
        let line = line_of(text, value.span().start);
        return Err(format!(
            "{MUTANTS_CONFIG}:{line}: examine_re is not checked; give it a rule in \
             cargo xtask mutants-exclusions first"
        ));
    }
    let Some(value) = table.get("exclude_re") else {
        return Ok(Vec::new());
    };
    let items = value.get_ref().as_array().ok_or_else(|| {
        let line = line_of(text, value.span().start);
        format!("{MUTANTS_CONFIG}:{line}: exclude_re must be an array of strings")
    })?;
    items
        .iter()
        .map(|item| {
            let line = line_of(text, item.span().start);
            let pattern = item.get_ref().as_str().ok_or_else(|| {
                format!("{MUTANTS_CONFIG}:{line}: exclude_re entry must be a string")
            })?;
            Ok(Entry {
                line,
                pattern: pattern.to_owned(),
            })
        })
        .collect()
}

const LISTING_ARGS: [&str; 5] = ["mutants", "--list", "--no-config", "--line-col", "true"];

/// A listing that prevents the check from judging any entry.
#[derive(Debug)]
pub struct Unreadable {
    /// Why the listing is empty or malformed.
    reason: String,
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cargo {} printed no listing this check can read: {}",
            LISTING_ARGS.join(" "),
            self.reason
        )
    }
}

/// A pattern that fails the check.
#[derive(Debug)]
pub enum Problem<'a> {
    /// The pattern did not compile.
    NotRegex {
        entry: &'a Entry,
        error: regex::Error,
    },
    /// The exclusion no longer names a mutant.
    NoMatch { entry: &'a Entry },
    /// The exclusion names several mutants, in listing order.
    Several {
        entry: &'a Entry,
        mutants: Vec<&'a str>,
    },
}

impl fmt::Display for Problem<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRegex { entry, error } => write!(
                f,
                "{MUTANTS_CONFIG}:{}: exclude_re entry is not a valid regex: {}{}",
                entry.line,
                entry.pattern,
                indented(error.to_string().lines())
            ),
            Self::NoMatch { entry } => write!(
                f,
                "{MUTANTS_CONFIG}:{}: exclude_re entry matches no mutant: {}",
                entry.line, entry.pattern
            ),
            Self::Several { entry, mutants } => write!(
                f,
                "{MUTANTS_CONFIG}:{}: exclude_re entry matches {} mutants: {}{}",
                entry.line,
                mutants.len(),
                entry.pattern,
                indented(mutants)
            ),
        }
    }
}

/// Each item on a line of its own after the message, indented by four spaces.
fn indented<T: fmt::Display>(items: impl IntoIterator<Item = T>) -> String {
    items
        .into_iter()
        .map(|item| format!("\n    {item}"))
        .collect()
}

fn unrecognized_line(listing: &str) -> Option<String> {
    if listing.lines().all(str::is_empty) {
        return Some("it printed nothing".to_owned());
    }
    let form = Regex::new(r"^[^:\s][^:]*:[0-9]+:[0-9]+: .+$").unwrap();
    (1usize..).zip(listing.lines()).find_map(|(number, line)| {
        (line.contains('\x1b') || !form.is_match(line))
            .then(|| format!("line {number} is not <path>:<line>:<col>: <text>: {line:?}"))
    })
}

/// Validate the listing before judging any pattern. Report all bad entries
/// in configuration order.
pub fn check<'a>(entries: &'a [Entry], listing: &'a str) -> Result<Vec<Problem<'a>>, Unreadable> {
    if let Some(reason) = unrecognized_line(listing) {
        return Err(Unreadable { reason });
    }
    let mut problems = Vec::new();
    for entry in entries {
        let pattern = match Regex::new(&entry.pattern) {
            Ok(pattern) => pattern,
            Err(error) => {
                problems.push(Problem::NotRegex { entry, error });
                continue;
            }
        };
        let mutants: Vec<_> = listing
            .lines()
            .filter(|line| pattern.is_match(line))
            .collect();
        match mutants.len() {
            0 => problems.push(Problem::NoMatch { entry }),
            1 => {}
            _ => problems.push(Problem::Several { entry, mutants }),
        }
    }
    Ok(problems)
}

/// List the full names cargo-mutants filters, including the excluded ones.
pub fn listing_command(root: &Path) -> Command {
    let mut command = Command::new(tools::cargo());
    command
        .args(LISTING_ARGS)
        .current_dir(root)
        .env("NO_COLOR", "1");
    command
}

/// Ask the same tool for the version to include in the report.
pub fn version_command(root: &Path) -> Command {
    let mut command = Command::new(tools::cargo());
    command.args(["mutants", "--version"]).current_dir(root);
    command
}

/// The first line of `cargo mutants --version`.
pub fn version_line(stdout: &str) -> String {
    stdout
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .unwrap_or("cargo-mutants (no version printed)")
        .to_owned()
}

/// The final line when every entry matches once.
pub fn ok_summary(entries: usize, mutants: usize, version: &str) -> String {
    format!(
        "mutants-exclusions: {entries} exclude_re entries, each names one of {mutants} mutants \
         ({version}), ok"
    )
}

/// The final line when the check cannot read the listing.
pub fn unreadable_summary(version: &str) -> String {
    format!(
        "mutants-exclusions: cargo-mutants printed no listing this check can read \
         ({version}); check its version and environment, the entries were not judged"
    )
}

/// The final line when one or more entries fail the check.
pub fn failed_summary(problems: &[Problem<'_>], version: &str) -> String {
    format!(
        "mutants-exclusions: {} problem(s) in {MUTANTS_CONFIG} ({version}); \
         repoint each entry from `cargo {}`",
        problems.len(),
        LISTING_ARGS.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;

    use crate::{paths, tools};

    const DWARF: &str = "crates/mora-codegen/src/cranelift/dwarf.rs:68:9: replace \
        <impl Writer for Section>::endian -> LittleEndian with Default::default()";
    const EXCLUSION: &str = concat!(
        r"^crates/mora-codegen/src/cranelift/dwarf\.rs:68:9: replace ",
        r"<impl Writer for Section>::endian -> LittleEndian with Default::default\(\)$"
    );
    const VERSION: &str = "cargo-mutants 27.1.0";

    #[test]
    fn an_entry_naming_one_mutant_passes() {
        let entries = super::entries(&format!("exclude_re = ['{EXCLUSION}']")).unwrap();
        assert!(
            super::check(&entries, &format!("{DWARF}\na.rs:2:3: other\n"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_entry_shifted_by_a_line_matches_no_mutant() {
        let entries = super::entries(&format!("exclude_re = [\n'{EXCLUSION}']")).unwrap();
        let listing = DWARF.replace(":68:", ":69:");
        let problems = super::check(&entries, &listing).unwrap();
        assert!(matches!(
            problems.as_slice(),
            [super::Problem::NoMatch { .. }]
        ));
        assert_eq!(
            problems[0].to_string(),
            format!(".cargo/mutants.toml:2: exclude_re entry matches no mutant: {EXCLUSION}")
        );
    }

    #[test]
    fn a_loose_entry_lists_every_mutant_it_matches() {
        let entries = super::entries("exclude_re = ['replace']").unwrap();
        let listing = "b.rs:2:1: replace b\nc.rs:3:1: delete c\na.rs:1:1: replace a";
        let problems = super::check(&entries, listing).unwrap();
        assert!(matches!(
            problems.as_slice(),
            [super::Problem::Several { .. }]
        ));
        assert_eq!(
            problems[0].to_string(),
            concat!(
                ".cargo/mutants.toml:1: exclude_re entry matches 2 mutants: replace",
                "\n    b.rs:2:1: replace b",
                "\n    a.rs:1:1: replace a"
            )
        );
    }

    #[test]
    fn an_entry_that_is_no_regex_is_reported() {
        let entries = super::entries("exclude_re = ['^a(b$']").unwrap();
        let problems = super::check(&entries, DWARF).unwrap();
        assert!(matches!(
            problems.as_slice(),
            [super::Problem::NotRegex { .. }]
        ));
        let message = problems[0].to_string();
        let (first, error) = message.split_once('\n').unwrap();
        assert_eq!(
            first,
            ".cargo/mutants.toml:1: exclude_re entry is not a valid regex: ^a(b$"
        );
        assert!(error.contains("unclosed group"));
        assert!(error.lines().all(|line| line.starts_with("    ")));
        let pattern = "^a(b$";
        let detail = regex::Regex::new(pattern).unwrap_err().to_string();
        let expected = std::iter::once(
            ".cargo/mutants.toml:1: exclude_re entry is not a valid regex: ^a(b$".to_owned(),
        )
        .chain(detail.lines().map(|line| format!("    {line}")))
        .collect::<Vec<_>>()
        .join("\n");
        assert_eq!(message, expected);
    }

    #[test]
    fn a_colored_listing_is_refused() {
        let line = "crates/mora-codegen/src/cranelift/dwarf.rs:68:9: replace \
            \x1b[38;5;13m<impl Writer for Section>::endian\x1b[0m \
            \x1b[35m-> LittleEndian\x1b[0m with \x1b[33mDefault::default()\x1b[0m";
        let entries = super::entries(&format!("exclude_re = ['{EXCLUSION}']")).unwrap();
        let error: super::Unreadable = super::check(&entries, line).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "cargo mutants --list --no-config --line-col true printed no listing \
                this check can read: line 1 is not <path>:<line>:<col>: <text>: {line:?}"
            )
        );
    }

    #[test]
    fn an_empty_listing_is_refused() {
        for listing in ["", "\n"] {
            let error = super::check(&[], listing).unwrap_err();
            assert_eq!(
                error.to_string(),
                "cargo mutants --list --no-config --line-col true printed no listing \
                    this check can read: it printed nothing"
            );
        }
    }

    #[test]
    fn a_listing_line_without_a_position_is_refused() {
        let line = DWARF.replace(":68:9:", ":");
        let listing = format!("{DWARF}\n{line}");
        let error = super::check(&[], &listing).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "cargo mutants --list --no-config --line-col true printed no listing \
                this check can read: line 2 is not <path>:<line>:<col>: <text>: {line:?}"
            )
        );
        for bad in [
            "file:1: x",
            "file:1:2: ",
            "file:a:1: x",
            " x:1:1: y",
            "x:1:a: y",
            "",
        ] {
            let error = super::check(&[], &format!("{DWARF}\n{bad}\n")).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "cargo mutants --list --no-config --line-col true printed no listing \
                    this check can read: line 2 is not <path>:<line>:<col>: <text>: {bad:?}"
                )
            );
        }
    }

    #[test]
    fn comments_and_blank_lines_are_no_entries() {
        let text = "exclude_re = [\r\n# 'ignore',\r\n\r\n'x',\r\n\r\n'y',\r\n]";
        let entries = super::entries(text).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!((entries[0].line, entries[0].pattern.as_str()), (4, "x"));
        assert_eq!((entries[1].line, entries[1].pattern.as_str()), (6, "y"));
    }

    #[test]
    fn a_basic_string_entry_reads_as_its_literal_twin() {
        let entries = super::entries(r#"exclude_re = ["^a\\.rs$", '^a\.rs$']"#).unwrap();
        assert_eq!(entries[0].pattern, r"^a\.rs$");
        assert_eq!(entries[1].pattern, entries[0].pattern);
    }

    #[test]
    fn a_file_without_exclude_re_has_no_entries() {
        assert!(
            super::entries("exclude_globs = ['src/*']")
                .unwrap()
                .is_empty()
        );
        assert!(
            super::entries("[other]\nexclude_re = ['x']")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn an_exclude_re_that_is_no_array_of_strings_is_refused() {
        assert_eq!(
            super::entries("\nexclude_re = 'x'").unwrap_err(),
            ".cargo/mutants.toml:2: exclude_re must be an array of strings"
        );
        assert_eq!(
            super::entries("exclude_re = [\n'x',\n42]").unwrap_err(),
            ".cargo/mutants.toml:3: exclude_re entry must be a string"
        );
    }

    #[test]
    fn an_examine_re_is_refused_until_it_has_a_rule() {
        assert_eq!(
            super::entries("examine_re = ['x']").unwrap_err(),
            ".cargo/mutants.toml:1: examine_re is not checked; give it a rule in \
                cargo xtask mutants-exclusions first"
        );
        assert_eq!(
            super::entries("exclude_re = ['x']\nexamine_re = ['x']").unwrap_err(),
            ".cargo/mutants.toml:2: examine_re is not checked; give it a rule in \
                cargo xtask mutants-exclusions first"
        );
    }

    #[test]
    fn a_file_that_is_no_toml_is_refused() {
        let error = super::entries("exclude_re = [").unwrap_err();
        assert!(error.starts_with(".cargo/mutants.toml: "), "{error}");
    }

    #[test]
    fn the_summaries_count_entries_mutants_and_problems_and_name_the_version() {
        assert_eq!(
            super::ok_summary(2, 5, VERSION),
            "mutants-exclusions: 2 exclude_re entries, each names one of 5 mutants \
                (cargo-mutants 27.1.0), ok"
        );
        let entries = super::entries("exclude_re = ['missing', 'replace', 'absent']").unwrap();
        let problems = super::check(&entries, DWARF).unwrap();
        assert_eq!(problems.len(), 2);
        assert!(problems[0].to_string().ends_with(": missing"));
        assert!(problems[1].to_string().ends_with(": absent"));
        assert_eq!(
            super::failed_summary(&problems, VERSION),
            "mutants-exclusions: 2 problem(s) in .cargo/mutants.toml (cargo-mutants 27.1.0); \
                repoint each entry from `cargo mutants --list --no-config --line-col true`"
        );
    }

    #[test]
    fn the_unreadable_summary_names_the_version() {
        assert_eq!(
            super::unreadable_summary(VERSION),
            "mutants-exclusions: cargo-mutants printed no listing this check can read \
                (cargo-mutants 27.1.0); check its version and environment, \
                the entries were not judged"
        );
    }

    #[test]
    fn the_version_is_the_first_line_printed() {
        assert_eq!(
            super::version_line(" cargo-mutants 27.1.0 \nmore\n"),
            VERSION
        );
        assert_eq!(super::version_line("cargo-mutants 27.1.0\nmore\n"), VERSION);
        assert_eq!(
            super::version_line(""),
            "cargo-mutants (no version printed)"
        );
        assert_eq!(
            super::version_line("\n"),
            "cargo-mutants (no version printed)"
        );
        assert_eq!(
            super::version_line("  \ncargo-mutants 27.1.0\n"),
            "cargo-mutants (no version printed)"
        );
    }

    #[test]
    fn the_listing_ignores_the_config_and_colors() {
        let root = paths::root();
        let list = super::listing_command(&root);
        assert_eq!(list.get_program(), tools::cargo());
        assert_eq!(list.get_current_dir(), Some(root.as_path()));
        assert!(
            list.get_args()
                .eq(["mutants", "--list", "--no-config", "--line-col", "true"])
        );
        assert!(
            list.get_envs()
                .any(|(key, value)| key == "NO_COLOR" && value == Some(OsStr::new("1")))
        );
        let version = super::version_command(&root);
        assert_eq!(version.get_program(), tools::cargo());
        assert_eq!(version.get_current_dir(), Some(root.as_path()));
        assert!(version.get_args().eq(["mutants", "--version"]));
    }

    #[test]
    fn the_repository_entries_parse_and_compile() {
        let file = paths::root().join(paths::MUTANTS_CONFIG);
        let entries = super::entries(&fs::read_to_string(file).unwrap()).unwrap();
        assert!(!entries.is_empty());
        for entry in entries {
            regex::Regex::new(&entry.pattern).unwrap();
        }
    }
}
