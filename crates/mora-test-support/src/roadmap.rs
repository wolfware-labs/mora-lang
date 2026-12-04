//! The deliverables of `ROADMAP.md`, which checks of milestone ids compare
//! against.

use std::fs;
use std::path::Path;

/// The deliverable ids of a roadmap's `text`, such as `M1.15`, in the
/// order they come: one for each heading `### M<id> <title>`.
pub fn roadmap_ids(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("### M")?.split(' ').next())
        .map(|id| format!("M{id}"))
        .collect()
}

/// The deliverable ids of the workspace's own `ROADMAP.md`
/// ([`roadmap_ids`]).
///
/// # Panics
///
/// When the file cannot be read.
pub fn workspace_roadmap_ids() -> Vec<String> {
    let roadmap = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ROADMAP.md");
    let text = fs::read_to_string(&roadmap)
        .unwrap_or_else(|error| panic!("{}: {error}", roadmap.display()));
    roadmap_ids(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_deliverable_heading_gives_its_id() {
        let text = "# Roadmap\n## M1: Walking skeleton\n| [M1.1](#m11) | Lexer |\n\
                    ### M1.1 Lexer\nText naming M9.9.\n### M1.15 Hello, world\n\
                    #### M2.1 Not a deliverable\n### M2.3 Shared objects\n";
        assert_eq!(roadmap_ids(text), ["M1.1", "M1.15", "M2.3"]);
    }

    #[test]
    fn the_workspace_roadmap_lists_its_deliverables() {
        let ids = workspace_roadmap_ids();
        assert_eq!(ids.first().map(String::as_str), Some("M0.1"));
        assert!(ids.iter().any(|id| id == "M5.8"), "{ids:?}");
    }
}
