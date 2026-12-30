//! Check the decisions register and find rows left in the spec (§23).

use std::collections::HashMap;
use std::fmt;

use crate::paths::{DECISIONS, SPEC};

/// A violation of the register's layout or numbering rules.
#[derive(Debug)]
pub enum Problem {
    /// The title, header row or delimiter row is missing or out of place.
    NoTable,
    /// A line after the delimiter that is not a decision row
    /// (`| D-<n> |`, n of 1 to 6 digits, no leading zero).
    NotARow { line: usize },
    /// A blank line after the delimiter ends the table.
    BlankLine { line: usize },
    /// The table has no decision rows.
    NoRows,
    /// The number appeared before. `first` is the line where it first appeared.
    Repeated { line: usize, id: u32, first: usize },
    /// The number is smaller than `previous`, the number on the row above.
    OutOfOrder { line: usize, id: u32, previous: u32 },
    /// A decision row remains in the spec. `line` is its line in the spec.
    RowInSpec { line: usize, id: u32 },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTable => write!(
                f,
                "{DECISIONS}:1: expected the decisions register title and table header"
            ),
            Self::NotARow { line } => write!(
                f,
                "{DECISIONS}:{line}: expected a decision row starting with | D-<n> |"
            ),
            Self::BlankLine { line } => write!(
                f,
                "{DECISIONS}:{line}: a blank line ends the table; rows run to the end of the file"
            ),
            Self::NoRows => write!(f, "{DECISIONS}:1: the table has no decision rows"),
            Self::Repeated { line, id, first } => {
                write!(f, "{DECISIONS}:{line}: D-{id} repeats line {first}")
            }
            Self::OutOfOrder { line, id, previous } => {
                write!(f, "{DECISIONS}:{line}: D-{id} comes after D-{previous}")
            }
            Self::RowInSpec { line, id } => write!(
                f,
                "{SPEC}:{line}: D-{id} is a decision row; decisions live in {DECISIONS}"
            ),
        }
    }
}

/// Count decision rows and report problems in file order, register first.
pub fn check(register: &str, spec: &str) -> (usize, Vec<Problem>) {
    let row_id = |text: &str| {
        let (number, _) = text.strip_prefix("| D-")?.split_once(" |")?;
        if number.len() > 6 || !matches!(number.as_bytes().first(), Some(b'1'..=b'9')) {
            return None;
        }
        number.parse::<u32>().ok()
    };

    let mut problems = Vec::new();
    let mut count = 0;
    let mut lines = (1..).zip(register.lines());
    let mut header = lines.by_ref().map(|(_, text)| text);
    if header.next() != Some("# Decisions register")
        || header.find(|text| !text.trim().is_empty()) != Some("| ID | Decision | Source | § |")
        || header.next() != Some("|---|---|---|---|")
    {
        problems.push(Problem::NoTable);
    } else {
        let mut seen = HashMap::new();
        let mut previous = None;
        for (line, text) in lines {
            if text.trim().is_empty() {
                problems.push(Problem::BlankLine { line });
                continue;
            }
            let Some(id) = row_id(text) else {
                problems.push(Problem::NotARow { line });
                continue;
            };
            count += 1;
            let first = *seen.entry(id).or_insert(line);
            if first != line {
                problems.push(Problem::Repeated { line, id, first });
            }
            if let Some(previous) = previous
                && id < previous
            {
                problems.push(Problem::OutOfOrder { line, id, previous });
            }
            previous = Some(id);
        }
        if count == 0 {
            problems.push(Problem::NoRows);
        }
    }

    for (line, text) in (1..).zip(spec.lines()) {
        if let Some(id) = row_id(text) {
            problems.push(Problem::RowInSpec { line, id });
        }
    }
    (count, problems)
}

#[cfg(test)]
mod tests {
    const TABLE: &str =
        "# Decisions register\n\n| ID | Decision | Source | § |\n|---|---|---|---|\n";
    const BLANK_LINE: &str =
        "docs/design/decisions.md:6: a blank line ends the table; rows run to the end of the file";
    const NO_TABLE: &str =
        "docs/design/decisions.md:1: expected the decisions register title and table header";

    fn messages(register: &str, spec: &str) -> Vec<String> {
        super::check(register, spec)
            .1
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn ordered_rows_pass_and_are_counted() {
        let register = format!("{TABLE}| D-1 | Old | | |\n| D-2 | New | user | 1 |\n");
        let (count, problems) = super::check(&register, "");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(count, 2);
    }

    #[test]
    fn a_blank_line_between_rows_fails() {
        let register = format!("{TABLE}| D-1 | A |\n\n| D-2 | B |");
        assert_eq!(messages(&register, ""), [BLANK_LINE]);
    }

    #[test]
    fn a_whitespace_only_line_fails() {
        for space in [" ", "\t"] {
            let register = format!("{TABLE}| D-1 | A |\n{space}\n| D-2 | B |");
            assert_eq!(messages(&register, ""), [BLANK_LINE], "{space:?}");
        }
    }

    #[test]
    fn a_file_ending_in_two_newlines_fails() {
        let register = format!("{TABLE}| D-1 | A |\n\n");
        assert_eq!(messages(&register, ""), [BLANK_LINE]);
    }

    #[test]
    fn a_table_without_rows_fails() {
        let no_rows = "docs/design/decisions.md:1: the table has no decision rows";
        assert_eq!(messages(TABLE, ""), [no_rows]);
        assert_eq!(
            messages(&format!("{TABLE}x"), ""),
            [
                "docs/design/decisions.md:5: expected a decision row starting with | D-<n> |",
                no_rows,
            ]
        );
        assert_eq!(
            messages(&format!("{TABLE}\n"), ""),
            [
                "docs/design/decisions.md:5: a blank line ends the table; \
                 rows run to the end of the file",
                no_rows,
            ]
        );
    }

    #[test]
    fn a_gap_passes() {
        let register = format!("{TABLE}| D-181 | A |\n| D-187 | B |\n| D-999999 | C |");
        let (count, problems) = super::check(&register, "");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(count, 3);
    }

    #[test]
    fn a_row_left_in_the_spec_fails() {
        let register = format!("{TABLE}| D-12 | A |");
        let spec = "See D-196.\n| See | D-196 | here |\n| D-047 | Other |\n\
                    ## 23. Decisions register\nSee [decisions](decisions.md).\n| D-196 | Old |";
        assert_eq!(
            messages(&register, spec),
            ["docs/design/mora.md:6: D-196 is a decision row; \
                 decisions live in docs/design/decisions.md"]
        );
    }

    #[test]
    fn text_before_the_table_fails() {
        for text in ["Source legend", "# Decisions register"] {
            let register = TABLE.replacen("\n\n", &format!("\n{text}\n"), 1);
            assert_eq!(messages(&register, ""), [NO_TABLE]);
        }
    }

    #[test]
    fn a_misplaced_row_fails() {
        let register = format!("{TABLE}| D-50 | A |\n| D-47 | B |\n| D-48 | C |");
        assert_eq!(
            messages(&register, ""),
            ["docs/design/decisions.md:6: D-47 comes after D-50"]
        );
    }

    #[test]
    fn a_repeated_number_fails() {
        let register = format!("{TABLE}| D-196 | A |\n| D-196 | B |\n| D-196 | C |");
        assert_eq!(
            messages(&register, ""),
            [
                "docs/design/decisions.md:6: D-196 repeats line 5",
                "docs/design/decisions.md:7: D-196 repeats line 5",
            ]
        );
    }

    #[test]
    fn an_edited_row_kept_twice_fails() {
        let register = format!("{TABLE}| D-195 | Old |\n| D-196 | New |\n| D-195 | Edited |");
        assert_eq!(
            messages(&register, ""),
            [
                "docs/design/decisions.md:7: D-195 repeats line 5",
                "docs/design/decisions.md:7: D-195 comes after D-196",
            ]
        );
    }

    #[test]
    fn a_row_without_a_number_fails() {
        for line in [
            "| D47 |",
            "| D-047 |",
            "| D-0 |",
            "| d-47 |",
            "| D\u{2013}47 |",
            "| D-４７ |",
            "| D- |",
            "| D-+4 |",
            "| D-4a |",
            "| D-47x |",
            "| D-47|",
            "| D-47 ",
            " | D-47 |",
            "text after the table",
            "| ID | Decision | Source | § |",
        ] {
            let register = format!("{TABLE}| D-1 | A |\n{line}");
            assert_eq!(
                messages(&register, ""),
                ["docs/design/decisions.md:6: expected a decision row starting with | D-<n> |"],
                "{line}"
            );
        }
    }

    #[test]
    fn a_missing_header_fails() {
        for register in [
            "",
            "# Decisions register",
            "\n# Decisions register\n\n| ID | Decision | Source | § |\n|---|---|---|---|",
            "# Decisions register\n| ID | Decision | Source | § |",
            "# Decisions register\n| ID | Decision | Source | § |\n\n|---|---|---|---|",
            "# Decisions register\n| ID | Decision | Source | § |\n|---|---|---|",
        ] {
            assert_eq!(messages(register, ""), [NO_TABLE], "{register:?}");
        }
    }

    #[test]
    fn numbers_past_six_digits_fail() {
        let register = format!("{TABLE}| D-1234567 | A |\n| D-1 | B |");
        assert_eq!(
            messages(&register, ""),
            ["docs/design/decisions.md:5: expected a decision row starting with | D-<n> |"]
        );
    }

    #[test]
    fn crlf_lines_read_like_lf() {
        let register = format!("{TABLE}| D-2 | A |\n| D-1 | B |\n").replace('\n', "\r\n");
        let spec = "D-2\r\n| D-1 | B |\r\n";
        assert_eq!(
            messages(&register, spec),
            [
                "docs/design/decisions.md:6: D-1 comes after D-2",
                "docs/design/mora.md:2: D-1 is a decision row; \
                 decisions live in docs/design/decisions.md",
            ]
        );
    }

    #[test]
    fn the_register_passes() {
        let root = crate::paths::root();
        let register = std::fs::read_to_string(root.join(super::DECISIONS)).unwrap();
        let spec = std::fs::read_to_string(root.join(super::SPEC)).unwrap();
        assert_eq!(messages(&register, &spec), Vec::<String>::new());
    }
}
