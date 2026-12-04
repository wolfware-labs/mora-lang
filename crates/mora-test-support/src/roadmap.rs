//! The deliverables of `ROADMAP.md`, which checks of milestone ids compare
//! against.

/// The deliverable ids of a roadmap's `text`, such as `M1.15`, in the
/// order they come: one for each heading `### M<id> <title>`.
pub fn roadmap_ids(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("### M")?.split(' ').next())
        .map(|id| format!("M{id}"))
        .collect()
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
}
