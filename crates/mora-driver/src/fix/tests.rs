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
    fn replace_refusals_map_to_their_outcomes() {
        use std::io;

        use crate::fs::ReplaceProblem;

        for (problem, expected) in [
            (
                ReplaceProblem::Io(io::Error::other("disk full")),
                NotApplied::Io("disk full".into()),
            ),
            (ReplaceProblem::NonRegular, NotApplied::NonRegular),
            (ReplaceProblem::Changed, NotApplied::Changed),
            (ReplaceProblem::ReadOnly, NotApplied::ReadOnly),
            (ReplaceProblem::Linked, NotApplied::Linked),
            #[cfg(windows)]
            (ReplaceProblem::Busy, NotApplied::Busy),
        ] {
            assert_eq!(NotApplied::from(problem), expected);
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
            .map(|(_, fix, result)| (fix.message.as_str(), result.clone()))
            .collect();
        assert_eq!(
            results,
            [
                ("first", Ok(a)),
                ("touch", Err(NotApplied::Waits)),
                ("overlap", Err(NotApplied::Waits)),
                ("gap", Ok(a)),
                ("other", Ok(b))
            ]
        );
    }

    #[test]
    fn a_fix_that_touches_an_earlier_selection_waits() {
        let mut files = Files::new();
        let a = files.add("src/a.mr", "abc");
        let b = files.add("src/b.mr", "abc");
        let diagnostics = [
            diagnostic(codes::MR0111, Fix::safe("first", vec![edit(a, 1, 2)])),
            diagnostic(codes::MR0112, Fix::safe("touch", vec![edit(a, 2, 3)])),
            diagnostic(
                codes::MR0113,
                Fix::safe("invalid", vec![edit(b, 0, 2), edit(b, 1, 3)]),
            ),
        ];
        let picks = select_fixes(&diagnostics, &files, &filter(Applicability::Safe));
        assert_eq!(picks[1].2, Err(NotApplied::Waits));
        assert_eq!(
            picks[2].2,
            Err(NotApplied::Edit(EditProblem::OverlappingRanges))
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
        assert_eq!(picks[1].2, Err(NotApplied::Waits));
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
        assert_eq!(picks[1].2, Err(NotApplied::Waits));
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

mod rounds {
    use std::fs;

    use mora_diag::{Label, TextEdit, codes};
    use mora_span::Span;
    use mora_test_support::Scratch;

    use super::super::*;

    const MANIFEST: &str = "[project]\nname = 'sample'\n";
    const MAIN: &str = "src/Program.mr";

    fn project(label: &str) -> Scratch {
        let root = Scratch::in_temp(label);
        fs::write(root.join("mora.toml"), MANIFEST).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join(MAIN), "abc").unwrap();
        root
    }

    fn manifest() -> FileId {
        FileId::new(u32::try_from(mora_std::FILES.len()).unwrap())
    }

    fn first() -> FileId {
        FileId::new(manifest().raw() + 1)
    }

    fn offer(file: FileId, text: &str) -> Diagnostic {
        let span = Span::file_start(file);
        Diagnostic::error(codes::MR0111, "problem", Label::unlabeled(span))
            .with_fix(Fix::safe("insert", vec![TextEdit::replace(span, text)]))
    }

    #[test]
    fn an_unreadable_first_round_has_no_outcomes() {
        let root = Scratch::in_temp("fix-no-manifest");
        let report = fix(&root, FixRequest::default());
        assert!(report.outcomes.is_empty());
        let Err(error) = report.last_check else {
            panic!("the first round read a missing manifest");
        };
        assert_eq!(error.path, root.join("mora.toml"));
        assert_eq!(error.source.kind(), std::io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn a_project_that_cannot_be_read_in_a_later_round_keeps_the_written_outcomes() {
        use std::io::ErrorKind;

        if nix::unistd::Uid::effective().is_root() {
            return;
        }
        let root = project("fix-later-read");
        let other = root.join("src/Other.mr");
        let snapshot = || {
            [root.path().to_owned(), root.join("src")]
                .into_iter()
                .flat_map(|dir| fs::read_dir(dir).unwrap())
                .map(|entry| {
                    let entry = entry.unwrap();
                    let path = entry.path();
                    let bytes = entry
                        .file_type()
                        .unwrap()
                        .is_file()
                        .then(|| fs::read(&path).unwrap());
                    (path, bytes)
                })
                .collect::<BTreeMap<_, _>>()
        };
        let mut expected = BTreeMap::new();
        let mut mode = None;
        let report = fix_with(&root, FixRequest::default(), |_| {
            assert!(mode.is_none());
            fs::write(&other, "untouched").unwrap();
            expected = snapshot();
            expected.insert(root.join(MAIN), Some(b"xabc".to_vec()));
            mode = Some(mora_test_support::ModeGuard::set(&other, 0o000));
            vec![offer(first(), "x")]
        });
        drop(mode);
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, Ok(()));
        let Err(error) = report.last_check else {
            panic!("the second round read the inaccessible file");
        };
        assert_eq!(error.path, other);
        assert_eq!(error.source.kind(), ErrorKind::PermissionDenied);
        assert_eq!(snapshot(), expected);
    }

    #[test]
    fn a_source_removed_since_the_check_is_changed_in_a_round() {
        let root = project("fix-missing-source");
        let mut checks = 0;
        let report = fix_with(&root, FixRequest::default(), |_| {
            checks += 1;
            if checks == 1 {
                fs::remove_file(root.join(MAIN)).unwrap();
                vec![offer(first(), "x")]
            } else {
                vec![]
            }
        });
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, Err(NotApplied::Changed));
        report.last_check.unwrap();
        assert!(checks <= 2);
    }

    #[test]
    fn a_source_folder_removed_since_the_check_is_changed() {
        let root = project("fix-missing-folder");
        let moved = root.join("moved");
        let report = fix_with(&root, FixRequest::default(), |_| {
            fs::rename(root.join("src"), &moved).unwrap();
            vec![offer(first(), "x")]
        });
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, Err(NotApplied::Changed));
        report.last_check.unwrap();
        assert_eq!(fs::read(moved.join("Program.mr")).unwrap(), b"abc");
    }

    #[test]
    fn four_applying_rounds_end_with_a_fifth_check() {
        let root = project("fix-four");
        let mut seen = Vec::new();
        let report = fix_with(&root, FixRequest::default(), |session| {
            seen.push(session.sources().text(first()).to_owned());
            assert!(seen.len() <= 5);
            vec![offer(first(), "x")]
        });
        assert_eq!(seen, ["abc", "xabc", "xxabc", "xxxabc", "xxxxabc"]);
        assert_eq!(report.outcomes.len(), 4);
        for outcome in report.outcomes {
            assert_eq!(outcome.file, MAIN);
            assert_eq!(outcome.code, codes::MR0111);
            assert_eq!(outcome.message, "insert");
            assert_eq!(outcome.result, Ok(()));
        }
        let last = report.last_check.unwrap();
        assert_eq!(last.diagnostics, [offer(first(), "x")]);
        assert_eq!(last.session.sources().text(first()), "xxxxabc");
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), b"xxxxabc");
    }

    #[test]
    fn standard_library_and_manifest_edits_stop_after_one_check() {
        let root = project("fix-scope");
        let mut checks = 0;
        let report = fix_with(&root, FixRequest::default(), |session| {
            checks += 1;
            assert_eq!(session.sources().path(manifest()), "mora.toml");
            assert!(!session.sources().text(FileId::new(0)).is_empty());
            vec![offer(FileId::new(0), "x"), offer(manifest(), "x")]
        });
        report.last_check.unwrap();
        assert_eq!(checks, 1);
        assert_eq!(report.outcomes.len(), 2);
        for outcome in report.outcomes {
            assert_eq!(outcome.result, Err(NotApplied::NotProjectSource));
        }
        assert_eq!(
            fs::read_to_string(root.join("mora.toml")).unwrap(),
            MANIFEST
        );
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), b"abc");
    }

    #[test]
    fn rejected_source_is_not_a_writable_input() {
        let root = project("fix-rejected");
        fs::write(root.join(MAIN), [0xff]).unwrap();
        let report = fix_with(&root, FixRequest::default(), |session| {
            assert_eq!(session.sources().path(first()), MAIN);
            vec![offer(first(), "x")]
        });
        report.last_check.unwrap();
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, Err(NotApplied::NotProjectSource));
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), [0xff]);
    }

    #[test]
    fn only_normal_source_paths_under_src_are_writable() {
        assert!(source_path("src/nested/Program.mr"));
        for path in [
            "Program.mr",
            "tests/a.mr",
            "src2/a.mr",
            "/src/a.mr",
            "src/../a.mr",
            "src/./a.mr",
            "src//a.mr",
            "src/mora.toml",
            "src/a.mr/",
        ] {
            assert!(!source_path(path), "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_swapped_in_after_the_check_cannot_redirect_a_fix() {
        let root = project("fix-junction");
        let outside = project("fix-junction-outside");
        let report = fix_with(&root, FixRequest::default(), |_| {
            fs::rename(root.join("src"), root.join("moved")).unwrap();
            mora_test_support::junction(&root.join("src"), &outside.join("src"));
            vec![offer(first(), "x")]
        });
        report.last_check.unwrap();
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, Err(NotApplied::NonRegular));
        assert_eq!(fs::read(outside.join(MAIN)).unwrap(), b"abc");
        assert_eq!(fs::read(root.join("moved/Program.mr")).unwrap(), b"abc");
    }

    #[test]
    fn an_identical_save_by_rename_before_the_writer_opens_is_changed() {
        let root = project("fix-same-bytes");
        let mut checks = 0;
        let report = fix_with(&root, FixRequest::default(), |session| {
            checks += 1;
            if checks != 1 {
                return Vec::new();
            }
            let checked = session.sources().text(first());
            assert_eq!(checked, "abc");
            fs::write(root.join("save"), checked).unwrap();
            fs::rename(root.join("save"), root.join(MAIN)).unwrap();
            vec![offer(first(), "x")]
        });
        report.last_check.unwrap();
        assert_eq!(report.outcomes.len(), 1);
        assert_eq!(report.outcomes[0].result, Err(NotApplied::Changed));
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), b"abc");
        assert_eq!(checks, 1);
    }

    #[test]
    fn a_failed_earlier_write_leaves_a_waiting_fix_unapplied() {
        let root = project("fix-wait-after-change");
        let mut checks = 0;
        let report = fix_with(&root, FixRequest::default(), |_| {
            checks += 1;
            fs::write(root.join(MAIN), "saved").unwrap();
            let replace = |start: u32, end: u32| {
                let span = Span::new(first(), mora_span::TextRange::new(start.into(), end.into()));
                Diagnostic::error(codes::MR0111, "problem", Label::unlabeled(span))
                    .with_fix(Fix::safe("replace", vec![TextEdit::replace(span, "x")]))
            };
            vec![replace(0, 1), replace(1, 2)]
        });
        report.last_check.unwrap();
        assert_eq!(checks, 1);
        assert_eq!(report.outcomes.len(), 2);
        assert_eq!(report.outcomes[0].result, Err(NotApplied::Changed));
        assert_eq!(report.outcomes[1].result, Err(NotApplied::Waits));
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), b"saved");
    }

    #[test]
    fn a_racing_save_is_kept_and_the_next_round_reads_it() {
        let root = project("fix-racing");
        fs::write(root.join("src/Z.mr"), b"second").unwrap();
        let second = FileId::new(first().raw() + 1);
        let mut checks = 0;
        let report = fix_with(&root, FixRequest::default(), |session| {
            checks += 1;
            if checks == 1 {
                assert_eq!(session.sources().text(first()), "abc");
                fs::write(root.join("save"), b"saved").unwrap();
                fs::rename(root.join("save"), root.join(MAIN)).unwrap();
                vec![offer(first(), "x"), offer(second, "y")]
            } else {
                assert_eq!(session.sources().text(first()), "saved");
                assert_eq!(session.sources().text(second), "ysecond");
                Vec::new()
            }
        });
        report.last_check.unwrap();
        assert_eq!(checks, 2);
        assert_eq!(report.outcomes.len(), 2);
        assert_eq!(report.outcomes[0].result, Err(NotApplied::Changed));
        assert_eq!(report.outcomes[1].result, Ok(()));
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), b"saved");
    }

    #[test]
    fn edits_listed_out_of_order_are_applied_in_range_order() {
        let root = project("fix-range-order");
        let report = fix_with(&root, FixRequest::default(), |session| {
            if session.sources().text(first()) != "abc" {
                return Vec::new();
            }
            let replace = |start: u32, text| {
                let range = mora_span::TextRange::at(start.into(), 1.into());
                TextEdit::replace(Span::new(first(), range), text)
            };
            let edits = vec![replace(2, "Z"), replace(0, "A")];
            let diagnostic =
                Diagnostic::error(codes::MR0111, "problem", Label::unlabeled(edits[0].span));
            vec![diagnostic.with_fix(Fix::safe("replace", edits))]
        });
        report.last_check.unwrap();
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), b"AbZ");
    }

    #[test]
    fn disjoint_fixes_share_the_original_offsets_in_one_write() {
        let root = project("fix-group");
        let report = fix_with(&root, FixRequest::default(), |session| {
            if session.sources().text(first()) != "abc" {
                return Vec::new();
            }
            let mut later = offer(first(), "z");
            later.fixes[0].edits[0] = TextEdit::insert(first(), 3.into(), "z");
            vec![later, offer(first(), "x"), offer(first(), "y")]
        });
        report.last_check.unwrap();
        assert_eq!(report.outcomes.len(), 3);
        assert_eq!(report.outcomes[0].result, Ok(()));
        assert_eq!(report.outcomes[1].result, Err(NotApplied::Waits));
        assert_eq!(report.outcomes[2].result, Ok(()));
        assert_eq!(fs::read(root.join(MAIN)).unwrap(), b"xabcz");
    }
}
