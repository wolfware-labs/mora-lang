use mora_test_support::Scratch;

use super::*;

/// A session over a plain project whose manifest name is replaced after
/// loading, as a manifest built in code could hold it.
fn session_named(name: &str, scratch: &str) -> (Scratch, Session) {
    let (root, mut session) = session_over("Console.WriteLine(\"Hello, world!\");\n", scratch);
    assert!(session.check().iter().all(|d| !d.is_error()));
    session.loaded.as_mut().unwrap().manifest.name = name.to_owned();
    (root, session)
}

/// A session over a plain project whose only source file holds `source`.
fn session_over(source: &str, scratch: &str) -> (Scratch, Session) {
    let root = Scratch::new(std::env::temp_dir(), scratch);
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("mora.toml"), "[project]\nname = 'demo'\n").unwrap();
    fs::write(root.join("src/Program.mr"), source).unwrap();
    let session = Session::open(&root).unwrap();
    (root, session)
}

/// A work folder that holds a backup, as a killed build leaves it.
fn keep_a_folder(root: &Path) -> PathBuf {
    let kept = root.join("target/mora/tmp/999999-1");
    fs::create_dir_all(&kept).unwrap();
    fs::write(kept.join(".previous"), b"previous executable").unwrap();
    kept
}

/// Every path under `root`, relative to it and sorted.
fn tree(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path.clone());
            }
            paths.push(path.strip_prefix(root).unwrap().to_owned());
        }
    }
    paths.sort();
    paths
}

/// Every file or folder under `root` whose name contains `needle`.
fn named_like(root: &Path, needle: &str) -> Vec<PathBuf> {
    tree(root)
        .into_iter()
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().contains(needle))
        })
        .map(|path| root.join(path))
        .collect()
}

#[test]
fn a_manifest_name_that_is_not_a_plain_file_name_writes_nothing() {
    let target = Target::host().unwrap();
    for name in ["../escape", "a/escape", "..", "escape\\x"] {
        let (root, session) = session_named(name, "session-bad-name");
        let toolchain = Toolchain::at(root.join("no-toolchain"));
        let error = session
            .build(DiskBuild {
                target: TargetChoice::Host(&target),
                profile: ProfileName::Dev,
                emit: Some(Emit::Mir),
                toolchain: &toolchain,
                keep_for_run: false,
            })
            .result
            .unwrap_err();
        assert!(
            matches!(&error, BuildError::ProjectName(refused) if refused == name),
            "{name}: {error:?}"
        );
        assert_eq!(named_like(&root, "escape"), Vec::<PathBuf>::new(), "{name}");
        assert!(!root.join("target/dev").exists(), "{name}");
        assert!(!root.join("target/mora/escape.mir").exists(), "{name}");
    }
}

#[test]
fn a_build_reports_the_folders_its_clean_up_kept_even_when_it_fails_later() {
    let target = Target::host().unwrap();
    let (root, session) = session_named("demo", "session-kept-backup");
    let toolchain = Toolchain::at(root.join("no-toolchain"));
    let kept = keep_a_folder(&root);
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &toolchain,
        keep_for_run: false,
    });
    assert!(
        matches!(report.result, Err(BuildError::Link(_))),
        "{:?}",
        report.result
    );
    assert_eq!(report.kept_backups, [kept]);
}

#[test]
fn a_build_refused_for_its_project_name_still_names_the_kept_folders() {
    let target = Target::host().unwrap();
    let (root, session) = session_named("../escape", "session-kept-before");
    let toolchain = Toolchain::at(root.join("no-toolchain"));
    let kept = keep_a_folder(&root);
    let before = tree(&root);
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &toolchain,
        keep_for_run: false,
    });
    assert!(
        matches!(report.result, Err(BuildError::ProjectName(_))),
        "{:?}",
        report.result
    );
    assert_eq!(report.kept_backups, [kept]);
    assert_eq!(tree(&root), before);
}

#[test]
fn a_build_whose_output_folder_cannot_be_made_still_names_the_kept_folders() {
    let target = Target::host().unwrap();
    let (root, session) = session_named("demo", "session-kept-no-output");
    let toolchain = Toolchain::at(root.join("no-toolchain"));
    let kept = keep_a_folder(&root);
    // A file where the profile's output folder goes stops the layout before
    // its clean-up runs.
    fs::write(root.join("target/dev"), b"not a folder").unwrap();
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &toolchain,
        keep_for_run: false,
    });
    assert!(
        matches!(report.result, Err(BuildError::Write { .. })),
        "{:?}",
        report.result
    );
    assert_eq!(report.kept_backups, [kept]);
}

#[test]
fn a_build_whose_clean_up_did_not_run_still_names_the_kept_folders() {
    let target = Target::host().unwrap();
    let (root, session) = session_named("demo", "session-kept-no-clean-up");
    let toolchain = Toolchain::at(root.join("no-toolchain"));
    let kept = keep_a_folder(&root);
    // A folder where the setup lock goes: the layout prepares, but its
    // clean-up cannot take the lock and does not run, so the empty list it
    // would have returned must not stand for "nothing kept". Preparing made
    // the profile's output folder, the one folder missing here, and the
    // build removed nothing.
    fs::create_dir_all(
        root.join("target/mora/locks")
            .join(crate::layout::SETUP_LOCK),
    )
    .unwrap();
    let before = tree(&root);
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &toolchain,
        keep_for_run: false,
    });
    assert!(
        matches!(report.result, Err(BuildError::Write { .. })),
        "{:?}",
        report.result
    );
    assert_eq!(report.kept_backups, [kept]);
    let mut expected = before;
    expected.push(PathBuf::from("target/dev"));
    expected.sort();
    assert_eq!(tree(&root), expected);
}

/// A source the analysis refuses, so a build stops on a program error.
const BAD_SOURCE: &str = "let x = y;\n";

#[test]
fn a_session_counts_the_source_files_it_loaded() {
    let (root, _) = session_over("return 0;\n", "session-two-files");
    fs::write(root.join("src/Other.mr"), "class Other {}\n").unwrap();
    assert_eq!(Session::open(&root).unwrap().source_count(), 2);
}

#[test]
fn a_check_reports_the_errors_of_the_source() {
    let (_root, session) = session_over(BAD_SOURCE, "session-check-errors");
    assert!(session.check().iter().any(Diagnostic::is_error));
}

/// The codes of the diagnostics of `session`'s check.
fn checked_codes(session: &Session) -> Vec<String> {
    session.check().iter().map(|d| d.code.to_string()).collect()
}

/// An application with no entry point is `MR0511`; a library needs none, and
/// a source with errors reports those instead.
#[test]
fn only_an_application_without_errors_reports_a_missing_entry_point() {
    let (_root, mut session) = session_over("class Only {}\n", "session-no-entry");
    assert!(checked_codes(&session).contains(&"MR0511".to_owned()));
    session.loaded.as_mut().unwrap().manifest.kind = ProjectKind::Lib;
    assert!(!checked_codes(&session).contains(&"MR0511".to_owned()));
    let (_root, session) = session_over("class Only {}\nlet x = y;\n", "session-no-entry-error");
    let codes = checked_codes(&session);
    assert!(!codes.contains(&"MR0511".to_owned()), "{codes:?}");
    assert!(!codes.is_empty());
}

#[test]
fn checking_a_loaded_project_reports_its_errors() {
    let mut db = Database::new();
    let loaded = load(
        &mut db,
        ProjectInput {
            name: "app".to_owned(),
            namespace: None,
            kind: ProjectKind::App,
            entry: "src/Program.mr".to_owned(),
            files: vec![crate::ProjectFile {
                path: "src/Program.mr".to_owned(),
                shown: "src/Program.mr".to_owned(),
                bytes: BAD_SOURCE.as_bytes().to_vec(),
            }],
            name_span: None,
            namespace_span: None,
        },
    )
    .unwrap();
    assert!(
        crate::check_loaded(&db as &dyn mora_span::Db, &loaded, None)
            .iter()
            .any(Diagnostic::is_error)
    );
}

/// An application with a reserved root namespace.
fn project_under_std(source: &str, scratch: &str) -> Scratch {
    let root = Scratch::new(std::env::temp_dir(), scratch);
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("mora.toml"),
        "[project]\nname = 'demo'\nnamespace = 'Std'\n",
    )
    .unwrap();
    fs::write(root.join("src/Program.mr"), source).unwrap();
    root
}

#[cfg(unix)]
#[test]
fn a_refused_source_keeps_loading_diagnostics_and_skips_the_passes() {
    let root = project_under_std("let x: int = \"one\";\n", "session-refused-source");
    let outside = root.join("Other.mr");
    fs::write(&outside, "class Other {}\n").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("src/Linked.mr")).unwrap();
    let session = Session::open(&root).unwrap();
    assert_eq!(checked_codes(&session), ["MR0507", "MR0503"]);
}

#[test]
fn a_build_under_std_is_refused_before_any_output() {
    let root = project_under_std("return 0;\n", "session-under-std");
    let session = Session::open(&root).unwrap();
    let target = Target::host().unwrap();
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &Toolchain::at(root.join("no-toolchain")),
        keep_for_run: false,
    });
    let Err(BuildError::Program(diagnostics)) = report.result else {
        panic!("{report:?}");
    };
    assert_eq!(mora_hir::test_support::codes(&diagnostics), ["MR0503"]);
    assert!(!root.join("target").exists());
}

#[test]
fn a_build_that_stops_on_a_program_error_still_names_the_kept_folders() {
    let target = Target::host().unwrap();
    let (root, session) = session_over(BAD_SOURCE, "session-kept-program-error");
    let toolchain = Toolchain::at(root.join("no-toolchain"));
    let kept = keep_a_folder(&root);
    // A folder no build holds and with no backup is the next build's to
    // remove; a scan that only reports must leave it.
    let abandoned = root.join("target/mora/tmp/999999-2");
    fs::create_dir(&abandoned).unwrap();
    let before = tree(&root);
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &toolchain,
        keep_for_run: false,
    });
    assert!(
        matches!(report.result, Err(BuildError::Program(_))),
        "{:?}",
        report.result
    );
    assert_eq!(report.kept_backups, [kept]);
    assert_eq!(tree(&root), before);
}

#[test]
fn a_program_error_with_no_work_folder_creates_none_and_names_none() {
    let target = Target::host().unwrap();
    let (root, session) = session_over(BAD_SOURCE, "session-kept-no-tmp");
    let toolchain = Toolchain::at(root.join("no-toolchain"));
    let before = tree(&root);
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &toolchain,
        keep_for_run: false,
    });
    assert!(
        matches!(report.result, Err(BuildError::Program(_))),
        "{:?}",
        report.result
    );
    assert!(report.kept_backups.is_empty());
    assert_eq!(tree(&root), before);
    assert!(!root.join("target").exists());
}

#[test]
fn a_library_project_refused_for_its_kind_still_names_the_kept_folders() {
    let target = Target::host().unwrap();
    let (root, mut session) = session_over("", "session-kept-unsupported");
    let toolchain = Toolchain::at(root.join("no-toolchain"));
    session.loaded.as_mut().unwrap().manifest.kind = ProjectKind::Lib;
    let kept = keep_a_folder(&root);
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &toolchain,
        keep_for_run: false,
    });
    assert!(
        matches!(report.result, Err(BuildError::Program(_))),
        "{:?}",
        report.result
    );
    assert_eq!(report.kept_backups, [kept]);
}

#[cfg(unix)]
#[test]
fn a_program_error_follows_no_link_to_a_work_folder() {
    let target = Target::host().unwrap();
    let (root, session) = session_over(BAD_SOURCE, "session-kept-linked");
    let toolchain = Toolchain::at(root.join("no-toolchain"));
    // `target/mora/tmp` is a link to a folder that holds a backup.
    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(elsewhere.join("999999-1")).unwrap();
    fs::write(elsewhere.join("999999-1/.previous"), b"previous").unwrap();
    fs::create_dir_all(root.join("target/mora")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join("target/mora/tmp")).unwrap();
    let report = session.build(DiskBuild {
        target: TargetChoice::Host(&target),
        profile: ProfileName::Dev,
        emit: None,
        toolchain: &toolchain,
        keep_for_run: false,
    });
    assert!(
        matches!(report.result, Err(BuildError::Program(_))),
        "{:?}",
        report.result
    );
    assert!(report.kept_backups.is_empty());
}
