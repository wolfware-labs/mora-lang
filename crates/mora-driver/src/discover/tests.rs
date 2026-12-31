use std::fs;
use std::io;

use mora_diag::Sources;
use mora_span::{FileId, SourceText};
use mora_test_support::Scratch;

use super::{
    Database, Directory, MAX_ENTRIES, MAX_MANIFEST_LEN, discover_with_limit, parse_manifest,
    read_manifest,
};

#[test]
fn discovery_identity_matches_each_source_handle() {
    let root = Scratch::in_temp("source-identity");
    fs::create_dir_all(root.join("src/nested")).unwrap();
    for path in ["src/A.mr", "src/nested/A.mr", "src/B.tests.mr"] {
        fs::write(root.join(path), b"old").unwrap();
    }
    let discover =
        || super::discover_with_identity(&mut Database::new(), &root, FileId::new(0)).unwrap();
    let (found, identities) = discover();
    assert_eq!(found.files.len(), 2);
    assert_eq!(identities.len(), found.files.len());
    for file in found.files {
        let path = root.join(&file.path);
        let folder = Directory::root(path.parent().unwrap()).unwrap();
        assert_eq!(
            identities[&file.path],
            crate::fs::file_identity(&folder, path.file_name().unwrap()).unwrap()
        );
    }
    fs::write(root.join("save"), b"old").unwrap();
    fs::rename(root.join("save"), root.join("src/A.mr")).unwrap();
    let (_, saved) = discover();
    assert_ne!(identities["src/A.mr"], saved["src/A.mr"]);
    assert_eq!(identities["src/nested/A.mr"], saved["src/nested/A.mr"]);
}

#[test]
fn source_limit_stops_before_reading_an_extra_file() {
    let root = Scratch::in_temp("discover-file-limit");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/First.mr"), "return 0;").unwrap();
    fs::write(root.join("src/Second.mr"), "return 0;").unwrap();
    let mut db = Database::new();
    let manifest = db
        .file("mora.toml", "mora.toml", SourceText::default())
        .id(&db);
    let (at_limit, _) = discover_with_limit(&mut db, &root, manifest, 2).unwrap();
    assert_eq!(at_limit.files.len(), 2);
    assert!(at_limit.diagnostics.is_empty());
    let (too_many, _) = discover_with_limit(&mut db, &root, manifest, 1).unwrap();
    assert_eq!(too_many.files.len(), 1);
    assert_eq!(too_many.diagnostics.len(), 1);
    let error = &too_many.diagnostics[0];
    assert_eq!(error.code.to_string(), "MR0509");
    assert_eq!(error.primary.span, mora_span::Span::file_start(manifest));
}

/// §17.2: a manifest over 1 MiB is refused. The other limit tests are written
/// against the constant, so they hold whatever its value is.
#[test]
fn the_manifest_limit_is_one_mebibyte() {
    assert_eq!(MAX_MANIFEST_LEN, 1 << 20);
}

#[test]
fn a_project_io_error_names_the_path_and_the_cause() {
    let error = super::ProjectIoError {
        path: std::path::PathBuf::from("/project/mora.toml"),
        source: io::Error::other("busy disk"),
    };
    assert_eq!(
        error.to_string(),
        "cannot read /project/mora.toml: busy disk"
    );
}

#[test]
fn the_virtual_and_disk_manifest_limit_is_inclusive() {
    let mut db = Database::new();
    let prefix = "[project]\nname = 'app'\n#";
    let count = usize::try_from(MAX_MANIFEST_LEN).unwrap() - prefix.len();
    let text = format!("{prefix}{}", " ".repeat(count));
    let accepted = parse_manifest(&mut db, Ok(SourceText::new(text.clone()).unwrap()));
    assert!(accepted.1.is_ok());

    let refused = parse_manifest(&mut db, Ok(SourceText::new(format!("{text} ")).unwrap()));
    let errors = refused.1.unwrap_err();
    assert_eq!(errors.len(), 1);
    let error = &errors[0];
    assert_eq!(error.code.to_string(), "MR0506");
    assert!(error.message.contains("1 MiB"));
    assert_eq!(db.path(error.primary.span.file), "mora.toml");
    assert_eq!(db.text(error.primary.span.file), "");
    assert_eq!(refused.0, FileId::new(accepted.0.raw() + 1));
}

#[test]
fn a_disk_manifest_names_bad_text_and_oversized_input() {
    let root = Scratch::in_temp("bad-disk-manifest");
    let path = root.join("mora.toml");
    let mut db = Database::new();
    fs::write(&path, [0xff]).unwrap();
    let (_, invalid) = read_manifest(&mut db, &root).unwrap();
    assert_eq!(invalid.unwrap_err()[0].code.to_string(), "MR0001");

    fs::File::create(&path)
        .unwrap()
        .set_len(MAX_MANIFEST_LEN + 1)
        .unwrap();
    let (_, oversized) = read_manifest(&mut db, &root).unwrap();
    let oversized = oversized.unwrap_err();
    assert_eq!(oversized[0].code.to_string(), "MR0506");
    assert!(oversized[0].message.contains("1 MiB"));
}

#[test]
fn a_missing_manifest_keeps_its_path_and_io_cause() {
    let root = Scratch::in_temp("missing-disk-manifest");
    let error = read_manifest(&mut Database::new(), &root).unwrap_err();
    assert_eq!(error.path, root.join("mora.toml"));
    let source = std::error::Error::source(&error).unwrap();
    assert_eq!(
        source.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn a_project_without_a_source_directory_discovers_no_files() {
    let root = Scratch::in_temp("missing-source-directory");
    let (found, _) = discover_with_limit(&mut Database::new(), &root, FileId::new(0), 1).unwrap();
    assert!(found.files.is_empty());
    assert!(found.diagnostics.is_empty());
}

#[cfg(unix)]
#[test]
fn discovery_returns_the_unreadable_path_and_permission_error() {
    if nix::unistd::Uid::effective().is_root() {
        return;
    }
    let root = Scratch::in_temp("unreadable-inputs");
    let src = root.join("src");
    let file = src.join("Program.mr");
    fs::create_dir(&src).unwrap();
    fs::write(&file, "return 0;").unwrap();

    for path in [src, file] {
        let mode = mora_test_support::ModeGuard::set(&path, 0o0);
        let result = discover_with_limit(&mut Database::new(), &root, FileId::new(0), 1);
        drop(mode);
        let error = result.unwrap_err();
        assert_eq!(error.path, path);
        assert_eq!(error.source.kind(), io::ErrorKind::PermissionDenied);
    }
}

#[cfg(unix)]
#[test]
fn discovery_returns_the_path_of_a_source_folder_it_cannot_open() {
    let privileged = nix::unistd::Uid::effective().is_root();
    let root = Scratch::in_temp("unopenable-source-folder");
    let folder = root.join("src/inner");
    fs::create_dir_all(&folder).unwrap();
    let mode = mora_test_support::ModeGuard::set(&folder, 0o0);
    let result = discover_with_limit(&mut Database::new(), &root, FileId::new(0), 4);
    drop(mode);
    if !privileged {
        let error = result.unwrap_err();
        assert_eq!(error.path, folder);
        assert_eq!(error.source.kind(), io::ErrorKind::PermissionDenied);
    }
}

#[cfg(unix)]
#[test]
fn discovery_reports_a_sparse_source_over_the_size_limit() {
    let root = Scratch::in_temp("oversized-disk-source");
    fs::create_dir(root.join("src")).unwrap();
    let path = root.join("src/TooLarge.mr");
    fs::File::create(path)
        .unwrap()
        .set_len(u64::from(u32::MAX) + 1)
        .unwrap();

    let mut db = Database::new();
    let (found, _) = discover_with_limit(&mut db, &root, FileId::new(0), 1).unwrap();
    assert!(found.files.is_empty());
    assert_eq!(found.diagnostics[0].code.to_string(), "MR0003");
    assert_eq!(
        db.path(found.diagnostics[0].primary.span.file),
        "src/TooLarge.mr"
    );
}

#[cfg(unix)]
#[test]
fn a_manifest_in_a_linked_root_is_read() {
    use std::os::unix::fs::symlink;

    let root = Scratch::in_temp("manifest-linked-root");
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("mora.toml"), "[project]\nname = 'app'\n").unwrap();
    let link = root.join("linked");
    let (_, valid) = read_manifest(&mut Database::new(), &project).unwrap();
    valid.unwrap();
    symlink(project, &link).unwrap();

    let (_, result) = read_manifest(&mut Database::new(), &link).unwrap();
    result.unwrap();
}

#[test]
fn the_entry_limit_is_65_536() {
    assert_eq!(MAX_ENTRIES, 65_536);
}

fn discover_entries(root: &Scratch, limit: usize) -> super::Discovery {
    let mut db = Database::new();
    let manifest = db
        .file("mora.toml", "mora.toml", SourceText::default())
        .id(&db);
    discover_with_limit(&mut db, root, manifest, limit)
        .unwrap()
        .0
}

#[test]
fn folders_count_against_the_limit() {
    let root = Scratch::in_temp("discover-folder-limit");
    for name in ["A", "B", "C", "D"] {
        fs::create_dir_all(root.join("src").join(name)).unwrap();
    }
    assert!(discover_entries(&root, 4).diagnostics.is_empty());
    let found = discover_entries(&root, 3);
    let codes: Vec<_> = found
        .diagnostics
        .iter()
        .map(|d| d.code.to_string())
        .collect();
    assert_eq!(codes, ["MR0509"]);
}

#[cfg(unix)]
#[test]
fn refused_entries_count_against_the_limit_and_stop_the_walk() {
    use std::os::unix::fs::symlink;
    let root = Scratch::in_temp("discover-link-limit");
    fs::create_dir(root.join("src")).unwrap();
    for index in 0..10 {
        symlink("missing", root.join(format!("src/L{index}.mr"))).unwrap();
    }
    let found = discover_entries(&root, 4);
    let codes: Vec<_> = found
        .diagnostics
        .iter()
        .map(|d| d.code.to_string())
        .collect();
    assert_eq!(codes.iter().filter(|code| *code == "MR0509").count(), 1);
    assert_eq!(codes.iter().filter(|code| *code == "MR0507").count(), 4);
    assert!(
        discover_entries(&root, 10)
            .diagnostics
            .iter()
            .all(|d| d.code.to_string() == "MR0507")
    );
}

#[test]
fn a_project_root_with_a_parent_component_is_refused_before_its_manifest_is_read() {
    let root = Scratch::in_temp("manifest-parent-component");
    fs::write(root.join("mora.toml"), "[project]\nname = 'app'\n").unwrap();
    let up = crate::test_support::with_parent_component(&root);
    let error = read_manifest(&mut Database::new(), &up).unwrap_err();
    assert_eq!(error.path, up.join("mora.toml"));
    assert_eq!(error.source.kind(), io::ErrorKind::InvalidInput);
}
