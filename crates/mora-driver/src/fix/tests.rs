mod select {
    use mora_diag::{Files, Label, TextEdit, codes};
    use mora_span::{Span, TextRange};

    use super::super::*;

    fn edit(file: FileId, start: u32, end: u32) -> TextEdit {
        let span = Span::new(file, TextRange::new(start.into(), end.into()));
        TextEdit::replace(span, "x")
    }

    fn diagnostic(code: Code, fix: Fix) -> Diagnostic {
        Diagnostic::error(code, "problem", Label::unlabeled(fix.edits[0].span)).with_fix(fix)
    }

    fn filter(level: Applicability) -> FixFilter {
        FixFilter {
            level,
            codes: BTreeSet::new(),
        }
    }

    #[test]
    fn review_accepts_safe_and_review_but_never_a_placeholder() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "abcdef");
        let diagnostics = [
            diagnostic(codes::MR0111, Fix::safe("one", vec![edit(a, 0, 1)])),
            diagnostic(codes::MR0112, Fix::review("two", vec![edit(a, 2, 3)])),
            diagnostic(
                codes::MR0113,
                Fix::placeholder("three", vec![edit(a, 4, 5)]),
            ),
        ];
        for level in [Applicability::Review, Applicability::Placeholder] {
            let picks = select_fixes(&diagnostics, &files, &filter(level));
            assert_eq!(picks.len(), 2);
            assert_eq!(picks[0].1.message, "one");
            assert_eq!(picks[1].1.message, "two");
        }
        let mut only = filter(Applicability::Review);
        only.codes.insert(codes::MR0112);
        let picks = select_fixes(&diagnostics, &files, &only);
        assert_eq!(picks.len(), 1);
        assert_eq!(picks[0].0.code, codes::MR0112);
    }

    #[test]
    fn only_one_eligible_fix_is_selected() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "ab");
        let diagnostics = [
            diagnostic(codes::MR0111, Fix::safe("one", vec![edit(a, 0, 0)]))
                .with_fix(Fix::review("two", vec![edit(a, 0, 1)])),
            diagnostic(codes::MR0112, Fix::review("three", vec![edit(a, 2, 2)])),
            Diagnostic::error(
                codes::MR0113,
                "empty",
                Label::unlabeled(Span::file_start(a)),
            )
            .with_fix(Fix::safe("nothing", vec![])),
        ];
        for (level, expected) in [
            (Applicability::Safe, "one"),
            (Applicability::Review, "three"),
        ] {
            let picks = select_fixes(&diagnostics, &files, &filter(level));
            assert_eq!(picks.len(), 1);
            assert_eq!(picks[0].1.message, expected);
        }
    }

    #[test]
    fn the_earliest_edit_wins_and_only_its_actual_ranges_are_reserved() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "abcdefghij");
        let b = files.add("src/b.mr", "abcdefghij");
        let diagnostics = [
            diagnostic(codes::MR0111, Fix::safe("touch", vec![edit(a, 1, 2)])),
            diagnostic(
                codes::MR0112,
                Fix::safe("first", vec![edit(a, 8, 10), edit(a, 0, 1)]),
            ),
            diagnostic(
                codes::MR0113,
                Fix::safe("overlap", vec![edit(a, 3, 4), edit(a, 9, 9)]),
            ),
            diagnostic(codes::MR0114, Fix::safe("gap", vec![edit(a, 4, 5)])),
            diagnostic(codes::MR0115, Fix::safe("other", vec![edit(b, 1, 2)])),
        ];
        let picks = select_fixes(&diagnostics, &files, &filter(Applicability::Safe));
        let results: Vec<_> = picks
            .iter()
            .map(|(_, fix, result)| (fix.message.as_str(), *result))
            .collect();
        let overlap = Err(NotApplied::Edit(EditProblem::OverlappingRanges));
        assert_eq!(
            results,
            [
                ("first", Ok(a)),
                ("touch", overlap),
                ("overlap", overlap),
                ("gap", Ok(a)),
                ("other", Ok(b))
            ]
        );
    }

    #[test]
    fn diagnostic_order_breaks_a_tie_between_insertions() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "ab");
        let diagnostics = [
            diagnostic(codes::MR0112, Fix::safe("second", vec![edit(a, 1, 1)])),
            diagnostic(codes::MR0111, Fix::safe("first", vec![edit(a, 1, 1)])),
        ];
        let picks = select_fixes(&diagnostics, &files, &filter(Applicability::Safe));
        assert_eq!(picks.len(), 2);
        assert_eq!(picks[0].1.message, "first");
        assert_eq!(picks[0].2, Ok(a));
        assert_eq!(
            picks[1].2,
            Err(NotApplied::Edit(EditProblem::OverlappingRanges))
        );
    }

    #[test]
    fn overlapping_edits_within_one_fix_leave_the_file_available() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "abc");
        let diagnostics = [
            diagnostic(
                codes::MR0111,
                Fix::safe("invalid", vec![edit(a, 0, 2), edit(a, 1, 3)]),
            ),
            diagnostic(codes::MR0112, Fix::safe("valid", vec![edit(a, 2, 3)])),
        ];
        let picks = select_fixes(&diagnostics, &files, &filter(Applicability::Safe));
        assert_eq!(
            picks[0].2,
            Err(NotApplied::Edit(EditProblem::OverlappingRanges))
        );
        assert_eq!(picks[1].2, Ok(a));
    }

    #[test]
    fn an_insert_at_a_replacement_start_keeps_the_whole_range_reserved() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "abc");
        let diagnostics = [
            diagnostic(
                codes::MR0111,
                Fix::safe("both", vec![edit(a, 0, 2), edit(a, 0, 0)]),
            ),
            diagnostic(codes::MR0112, Fix::safe("later", vec![edit(a, 2, 3)])),
        ];
        let picks = select_fixes(&diagnostics, &files, &filter(Applicability::Safe));
        assert_eq!(picks[0].2, Ok(a));
        assert_eq!(
            picks[1].2,
            Err(NotApplied::Edit(EditProblem::OverlappingRanges))
        );
    }

    #[test]
    fn refused_fixes_reserve_no_ranges() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "ab");
        let b = files.add("src/b.mr", "x");
        let diagnostics = [
            diagnostic(
                codes::MR0111,
                Fix::safe("two files", vec![edit(a, 0, 1), edit(b, 0, 1)]),
            ),
            diagnostic(codes::MR0112, Fix::safe("outside", vec![edit(a, 0, 3)])),
            diagnostic(codes::MR0113, Fix::safe("valid", vec![edit(a, 1, 2)])),
        ];
        let picks = select_fixes(&diagnostics, &files, &filter(Applicability::Safe));
        assert_eq!(picks.len(), 3);
        assert_eq!(picks[0].2, Err(NotApplied::SeveralFiles));
        assert_eq!(picks[1].2, Err(NotApplied::Edit(EditProblem::OutOfBounds)));
        assert_eq!(picks[2].2, Ok(a));
    }
}
