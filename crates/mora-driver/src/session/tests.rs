use mora_test_support::Scratch;

use super::*;

/// A session over a plain project whose manifest name is replaced after
/// loading, as a manifest built in code could hold it.
fn session_named(name: &str, scratch: &str) -> (Scratch, Session) {
    let root = Scratch::new(std::env::temp_dir(), scratch);
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("mora.toml"), "[project]\nname = 'demo'\n").unwrap();
    fs::write(
        root.join("src/Program.mr"),
        "Console.WriteLine(\"Hello, world!\");\n",
    )
    .unwrap();
    let mut session = Session::open(&root).unwrap();
    assert!(session.check().iter().all(|d| !d.is_error()));
    session.loaded.as_mut().unwrap().manifest.name = name.to_owned();
    (root, session)
}

/// Every file or folder under `root` whose name contains `needle`.
fn named_like(root: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().contains(needle))
            {
                found.push(path.clone());
            }
            if path.is_dir() {
                pending.push(path);
            }
        }
    }
    found
}

#[test]
fn a_manifest_name_that_is_not_a_plain_file_name_writes_nothing() {
    let target = Target::host().unwrap();
    let toolchain = Toolchain::at(std::env::temp_dir().join("mora-no-toolchain"));
    for name in ["../escape", "a/escape", "..", "escape\\x"] {
        let (root, session) = session_named(name, "session-bad-name");
        let error = session
            .build(
                TargetChoice::Host(&target),
                ProfileName::Dev,
                Some(Emit::Mir),
                &toolchain,
            )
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
    let toolchain = Toolchain::at(std::env::temp_dir().join("mora-no-toolchain"));
    let (root, session) = session_named("demo", "session-kept-backup");
    let kept = root.join("target/mora/tmp/999999-1");
    fs::create_dir_all(&kept).unwrap();
    fs::write(kept.join(".previous"), b"previous executable").unwrap();
    let report = session.build(
        TargetChoice::Host(&target),
        ProfileName::Dev,
        None,
        &toolchain,
    );
    assert!(
        matches!(report.result, Err(BuildError::Link(_))),
        "{:?}",
        report.result
    );
    assert_eq!(report.kept_backups, [kept]);
}

#[test]
fn a_build_that_stops_before_its_clean_up_reports_no_kept_folder() {
    let target = Target::host().unwrap();
    let toolchain = Toolchain::at(std::env::temp_dir().join("mora-no-toolchain"));
    let (root, session) = session_named("../escape", "session-kept-before");
    let kept = root.join("target/mora/tmp/999999-1");
    fs::create_dir_all(&kept).unwrap();
    fs::write(kept.join(".previous"), b"previous executable").unwrap();
    let report = session.build(
        TargetChoice::Host(&target),
        ProfileName::Dev,
        None,
        &toolchain,
    );
    assert!(
        matches!(report.result, Err(BuildError::ProjectName(_))),
        "{:?}",
        report.result
    );
    assert!(report.kept_backups.is_empty());
}
