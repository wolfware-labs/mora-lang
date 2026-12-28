use std::fs;
use std::io::{self, Read};

use mora_diag::Sources;
use mora_span::{FileId, SourceText};
use mora_test_support::Scratch;

use super::{
    Database, Directory, MAX_ENTRIES, MAX_MANIFEST_LEN, MAX_TREE_DEPTH, discover_with_limit,
    parse_manifest, read_bounded, read_manifest,
};

/// A chain of `levels` folders named `d` under `root/name`, with a file at
/// the bottom; returns the bottom folder.
fn nested(root: &std::path::Path, name: &str, levels: usize) -> std::path::PathBuf {
    let mut bottom = root.join(name);
    for _ in 0..levels {
        bottom.push("d");
    }
    fs::create_dir_all(&bottom).unwrap();
    fs::write(bottom.join("file"), "x").unwrap();
    bottom
}

/// The identity of the folder `name` of `dir`, as a caller that made or
/// judged it holds it.
fn id_of(dir: &Directory, name: &str) -> super::EntryId {
    dir.open_dir(name.as_ref()).unwrap().id().unwrap()
}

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
            super::file_identity(&folder, path.file_name().unwrap()).unwrap()
        );
    }
    fs::write(root.join("save"), b"old").unwrap();
    fs::rename(root.join("save"), root.join("src/A.mr")).unwrap();
    let (_, saved) = discover();
    assert_ne!(identities["src/A.mr"], saved["src/A.mr"]);
    assert_eq!(identities["src/nested/A.mr"], saved["src/nested/A.mr"]);
}

#[test]
fn a_folder_has_one_identity_however_it_is_opened() {
    let root = Scratch::in_temp("folder-identity");
    fs::create_dir(root.join("a")).unwrap();
    fs::create_dir(root.join("b")).unwrap();
    let dir = Directory::root(&root).unwrap();
    let by_name = id_of(&dir, "a");
    assert_eq!(
        Directory::root(&root.join("a")).unwrap().id().unwrap(),
        by_name
    );
    assert_ne!(id_of(&dir, "b"), by_name);
}

#[test]
fn a_made_folder_is_handed_back_empty() {
    let root = Scratch::in_temp("create-dir-handle");
    let dir = Directory::root(&root).unwrap();
    let made = dir.create_dir("1-0".as_ref()).unwrap();
    assert!(made.entries().unwrap().next().is_none());
    assert_eq!(made.id().unwrap(), id_of(&dir, "1-0"));
}

/// Between making a folder and opening it (Unix gives no handle for a new
/// folder), another could rename a kept folder onto the new name; a folder
/// that is not empty is not the one just made, and is left as it is.
#[cfg(unix)]
#[test]
fn a_folder_swapped_in_for_a_new_one_is_not_taken_for_it() {
    let root = Scratch::in_temp("create-dir-swapped");
    let dir = Directory::root(&root).unwrap();
    fs::create_dir(root.join("1-0")).unwrap();
    fs::write(root.join("1-0/.previous"), b"backup").unwrap();
    // The kind `BuildFolders::work_folder` reads as "take the next name".
    let error = dir.open_created_dir("1-0".as_ref()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(root.join("1-0/.previous")).unwrap(), b"backup");
}

#[test]
fn a_folder_renamed_into_the_name_is_not_removed_in_place_of_the_one_judged() {
    let root = Scratch::in_temp("remove-tree-identity");
    fs::create_dir(root.join("work")).unwrap();
    let dir = Directory::root(&root).unwrap();
    let judged = id_of(&dir, "work");
    // The folder judged moves away, and another takes its name.
    fs::rename(root.join("work"), root.join("moved")).unwrap();
    let other = nested(&root, "work", 1);
    assert!(dir.remove_tree("work".as_ref(), judged).is_err());
    assert!(other.join("file").exists());
    // Under its own identity, the folder the name refers to is removed.
    let moved = id_of(&dir, "moved");
    dir.remove_tree("moved".as_ref(), moved).unwrap();
    assert!(!root.join("moved").exists());
}

#[test]
fn a_tree_with_a_read_only_file_is_removed() {
    let root = Scratch::in_temp("remove-tree-read-only");
    let file = nested(&root, "tree", 1).join("file");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    let dir = Directory::root(&root).unwrap();
    dir.remove_tree("tree".as_ref(), id_of(&dir, "tree"))
        .unwrap();
    assert!(!root.join("tree").exists());
}

#[test]
fn a_tree_whose_file_is_still_open_elsewhere_is_removed() {
    let root = Scratch::in_temp("remove-tree-open-file");
    let file = nested(&root, "tree", 1).join("file");
    // Opened as a virus scanner opens a fresh file, sharing delete.
    let held = fs::File::open(&file).unwrap();
    let dir = Directory::root(&root).unwrap();
    dir.remove_tree("tree".as_ref(), id_of(&dir, "tree"))
        .unwrap();
    assert!(!root.join("tree").exists());
    drop(held);
}

#[test]
fn a_tree_is_removed_down_to_the_depth_bound_and_refused_below_it() {
    let root = Scratch::in_temp("remove-tree-depth");
    nested(&root, "shallow", MAX_TREE_DEPTH);
    let deep = nested(&root, "deep", MAX_TREE_DEPTH + 1);
    let dir = Directory::root(&root).unwrap();
    dir.remove_tree("shallow".as_ref(), id_of(&dir, "shallow"))
        .unwrap();
    assert!(!root.join("shallow").exists());
    let error = dir
        .remove_tree("deep".as_ref(), id_of(&dir, "deep"))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    // The walk stops before it removes anything below the bound.
    assert!(deep.join("file").exists());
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

#[test]
fn a_reader_is_not_read_at_all_when_metadata_is_over_the_limit() {
    struct NeverRead;
    impl Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("an oversized file must not be read");
        }
    }
    assert!(matches!(
        read_bounded(NeverRead, 1 << 32, u32::MAX.into()),
        Err(super::ReadProblem::Refused(super::Refusal::TooLong(
            4_294_967_296
        )))
    ));
    assert!(matches!(
        read_bounded(NeverRead, MAX_MANIFEST_LEN + 1, MAX_MANIFEST_LEN),
        Err(super::ReadProblem::Refused(super::Refusal::TooLong(_)))
    ));
}

#[test]
fn a_file_that_grew_during_the_read_is_still_bounded() {
    assert_eq!(read_bounded(&b"1234"[..], 1, 4).unwrap(), b"1234");
    assert!(matches!(
        read_bounded(&b"123456789"[..], 1, 4),
        Err(super::ReadProblem::Refused(super::Refusal::TooLong(5)))
    ));
}

/// §17.2: a manifest over 1 MiB is refused. The other limit tests are written
/// against the constant, so they hold whatever its value is.
#[test]
fn the_manifest_limit_is_one_mebibyte() {
    assert_eq!(MAX_MANIFEST_LEN, 1 << 20);
}

#[test]
fn a_reader_whose_size_is_exactly_the_limit_is_read() {
    assert_eq!(read_bounded(&b"1234"[..], 4, 4).unwrap(), b"1234");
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
fn a_read_failure_from_a_real_handle_keeps_the_io_error() {
    let root = Scratch::in_temp("a-directory-read");
    let dir = fs::File::open(root.path()).unwrap();
    let error = read_bounded(dir, 0, 8).unwrap_err();
    assert!(
        matches!(error, super::ReadProblem::Io(error) if error.kind() == io::ErrorKind::IsADirectory)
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

mod make_unique {
    use super::super::make_unique;
    use std::io::{self, ErrorKind};

    #[test]
    fn only_collisions_retry_and_the_bound_is_exact() {
        let mut attempts = 0;
        let result = make_unique(
            3,
            || Ok("taken"),
            |_| {
                attempts += 1;
                Err::<(), _>(io::Error::from(ErrorKind::AlreadyExists))
            },
        );
        assert_eq!(result.unwrap(), None);
        assert_eq!(attempts, 3);
    }

    #[test]
    fn a_name_error_stops_before_creation() {
        let mut attempts = 0;
        let result = make_unique(
            3,
            || {
                attempts += 1;
                Err::<String, _>(io::Error::from(ErrorKind::AlreadyExists))
            },
            |_| -> io::Result<()> { panic!("cannot create without a name") },
        );
        assert_eq!(result.unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(attempts, 1);
    }

    #[test]
    fn another_create_error_stops_immediately() {
        let mut attempts = 0;
        let result = make_unique(
            3,
            || Ok("denied"),
            |_| {
                attempts += 1;
                Err::<(), _>(io::Error::from(ErrorKind::PermissionDenied))
            },
        );
        assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(attempts, 1);
    }

    #[test]
    fn a_later_success_returns_the_matching_name_and_value() {
        let mut next = 0;
        let made = make_unique(
            3,
            || {
                next += 1;
                Ok(next.to_string())
            },
            |name| {
                if name == "1" {
                    Err(io::Error::from(ErrorKind::AlreadyExists))
                } else {
                    Ok(42)
                }
            },
        );
        assert_eq!(made.unwrap(), Some(("2".to_owned(), 42)));
        assert_eq!(next, 2);
    }
}

mod replace {
    use std::ffi::OsStr;
    use std::fs;
    use std::io::{self, Read};
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::Path;

    use mora_test_support::Scratch;
    #[cfg(unix)]
    use nix::unistd::{Uid, chown, geteuid, mkfifo};
    #[cfg(windows)]
    use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;

    use crate::fs::replace::{ReplaceProblem, ReplaceStep, reserve_temp, same_bytes};
    use crate::fs::{Expected, SourceFolder};

    const NAME: &str = "main.mr";

    fn source(label: &str) -> (Scratch, SourceFolder, Expected<'static>) {
        source_in(label, &[])
    }

    fn source_in(label: &str, parts: &[&OsStr]) -> (Scratch, SourceFolder, Expected<'static>) {
        let root = Scratch::in_temp(&format!("replace-{label}"));
        let dir = parts
            .iter()
            .fold(root.path().to_owned(), |dir, part| dir.join(part));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(NAME), b"old").unwrap();
        let folder = SourceFolder::open(&root, parts).unwrap();
        let identity = crate::fs::file_identity(folder.folder(), NAME.as_ref()).unwrap();
        (
            root,
            folder,
            Expected {
                identity,
                bytes: b"old",
            },
        )
    }

    fn before_final_check(mut check: impl FnMut(&OsStr)) -> impl FnMut(ReplaceStep<'_>) {
        move |step| {
            if let ReplaceStep::BeforeFinalCheck(temp) = step {
                check(temp);
            }
        }
    }

    fn refused(result: Result<(), ReplaceProblem>, expected: ReplaceProblem) {
        let problem = result.unwrap_err();
        if let ReplaceProblem::Io(error) = problem {
            panic!("unexpected I/O error: {error}");
        }
        assert_eq!(
            std::mem::discriminant(&problem),
            std::mem::discriminant(&expected),
            "expected {expected:?}, got {problem:?}"
        );
    }

    fn no_temp(root: &Path) {
        for entry in fs::read_dir(root).unwrap() {
            let name = entry.unwrap().file_name();
            assert!(
                !name.as_encoded_bytes().starts_with(b".mora-fix-"),
                "{name:?}"
            );
        }
    }

    #[cfg(windows)]
    mod windows {
        use std::fs::{File, OpenOptions};
        use std::os::windows::fs::OpenOptionsExt;
        use std::process::Command;

        use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        use super::*;

        /// Tells [`open_source_for_writing_in_a_child`] it runs in the child process.
        const HOLD_CHILD: &str = "MORA_FS_HOLD_TEST_CHILD";

        #[test]
        fn a_reader_keeps_the_old_bytes_after_the_name_has_been_replaced() {
            let (root, folder, expected) = source("old-handle");
            let path = root.join(NAME);
            let mut reader = File::open(&path).unwrap();
            folder
                .replace_unchanged(NAME.as_ref(), &expected, b"new")
                .unwrap();
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, b"old");
            drop(reader);
            drop(folder);
            assert_eq!(fs::read(path).unwrap(), b"new");
            no_temp(&root);
        }

        #[test]
        #[ignore = "runs in a child process"]
        fn open_source_for_writing_in_a_child() {
            mora_test_support::only_in_child(HOLD_CHILD, || {
                let opened = OpenOptions::new().write(true).open(NAME);
                std::process::exit(opened.map_or_else(|e| e.raw_os_error().unwrap_or(-1), |_| 0));
            });
        }

        #[test]
        fn the_hold_refuses_writers_in_this_and_another_process() {
            let (root, folder, expected) = source("held");
            folder
                .replace_unchanged_with(
                    NAME.as_ref(),
                    &expected,
                    b"new",
                    before_final_check(|_| {
                        let error = OpenOptions::new()
                            .write(true)
                            .open(root.join(NAME))
                            .unwrap_err();
                        let sharing = Some(ERROR_SHARING_VIOLATION as i32);
                        assert_eq!(error.raw_os_error(), sharing);
                        let child = mora_test_support::child_test(
                            "fs::tests::replace::windows::open_source_for_writing_in_a_child",
                            HOLD_CHILD,
                        )
                        .current_dir(root.path())
                        .output()
                        .unwrap();
                        assert_eq!(child.status.code(), sharing, "{child:?}");
                        let editor = Command::new("cmd")
                            .args(["/D", "/C", &format!("echo edited>{NAME}")])
                            .current_dir(root.path())
                            .output()
                            .unwrap();
                        assert_eq!(editor.status.code(), Some(1), "{editor:?}");
                        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
                    }),
                )
                .unwrap();
            assert_eq!(fs::read(root.join(NAME)).unwrap(), b"new");
            no_temp(&root);
        }

        #[test]
        fn an_edit_in_place_before_the_hold_survives() {
            let (root, folder, expected) = source("early-edit");
            fs::write(root.join(NAME), b"edit").unwrap();
            refused(
                folder.replace_unchanged_with(
                    NAME.as_ref(),
                    &expected,
                    b"new",
                    before_final_check(|_| panic!("prepared a temp")),
                ),
                ReplaceProblem::Changed,
            );
            assert_eq!(fs::read(root.join(NAME)).unwrap(), b"edit");
            no_temp(&root);
        }

        #[test]
        fn a_writer_or_a_reader_denying_delete_makes_the_file_busy() {
            let (root, folder, expected) = source("busy");
            let path = root.join(NAME);
            let check = |held: File| {
                refused(
                    folder.replace_unchanged_with(
                        NAME.as_ref(),
                        &expected,
                        b"new",
                        before_final_check(|_| panic!("prepared a temp")),
                    ),
                    ReplaceProblem::Busy,
                );
                drop(held);
                assert_eq!(fs::read(&path).unwrap(), b"old");
                no_temp(&root);
            };
            check(OpenOptions::new().write(true).open(&path).unwrap());
            check(
                OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .open(&path)
                    .unwrap(),
            );
        }

        #[test]
        fn a_save_with_replace_file_during_the_hold_survives() {
            let (root, folder, expected) = source("replace-file");
            let path = root.join(NAME);
            let save = root.join("save");
            fs::write(&save, b"edit").unwrap();
            let result = folder.replace_unchanged_with(
                NAME.as_ref(),
                &expected,
                b"new",
                before_final_check(|_| {
                    crate::fs::platform::editor_save(&save, &path);
                }),
            );
            refused(result, ReplaceProblem::Changed);
            assert_eq!(fs::read(path).unwrap(), b"edit");
            no_temp(&root);
        }

        #[test]
        fn a_scanner_reading_the_temp_does_not_block_replacement() {
            let (root, folder, expected) = source("scanner");
            let mut scanner = None;
            folder
                .replace_unchanged_with(
                    NAME.as_ref(),
                    &expected,
                    b"new",
                    before_final_check(|temp| {
                        scanner = Some(File::open(root.join(temp)).unwrap());
                    }),
                )
                .unwrap();
            drop(scanner.unwrap());
            assert_eq!(fs::read(root.join(NAME)).unwrap(), b"new");
            no_temp(&root);
        }

        #[test]
        fn a_read_only_attribute_set_before_the_final_check_is_read_only() {
            let (root, folder, expected) = source("late-readonly");
            let path = root.join(NAME);
            let original = fs::metadata(&path).unwrap().permissions();
            let result = folder.replace_unchanged_with(
                NAME.as_ref(),
                &expected,
                b"new",
                before_final_check(|_| {
                    let mut readonly = original.clone();
                    readonly.set_readonly(true);
                    fs::set_permissions(&path, readonly).unwrap();
                }),
            );
            let current = fs::metadata(&path).unwrap().permissions();
            fs::set_permissions(&path, original).unwrap();
            refused(result, ReplaceProblem::ReadOnly);
            assert!(current.readonly());
            assert_eq!(fs::read(path).unwrap(), b"old");
            no_temp(&root);
        }

        #[test]
        fn a_read_only_file_keeps_its_bytes_and_attribute() {
            let (root, folder, expected) = source("readonly");
            let path = root.join(NAME);
            let original = fs::metadata(&path).unwrap().permissions();
            let mut readonly = original.clone();
            readonly.set_readonly(true);
            fs::set_permissions(&path, readonly).unwrap();
            let result = folder.replace_unchanged(NAME.as_ref(), &expected, b"new");
            let current = fs::metadata(&path).unwrap().permissions();
            fs::set_permissions(&path, original).unwrap();
            refused(result, ReplaceProblem::ReadOnly);
            assert!(current.readonly());
            assert_eq!(fs::read(path).unwrap(), b"old");
            no_temp(&root);
        }
    }

    #[test]
    fn an_identical_save_by_rename_before_open_keeps_the_saved_file() {
        let root = Scratch::in_temp("replace-identical");
        let src = root.join("src");
        fs::create_dir(&src).unwrap();
        let name = OsStr::new("A.mr");
        fs::write(src.join(name), b"old").unwrap();
        let folder = SourceFolder::open(&root, &["src".as_ref()]).unwrap();
        let (bytes, identity) = crate::fs::read_source(folder.folder(), name, 3).unwrap();
        fs::write(src.join("save"), &bytes).unwrap();
        let saved = crate::fs::file_identity(folder.folder(), OsStr::new("save")).unwrap();
        assert_ne!(identity, saved);
        fs::rename(src.join("save"), src.join(name)).unwrap();
        refused(
            folder.replace_unchanged(
                name,
                &Expected {
                    identity,
                    bytes: &bytes,
                },
                b"new",
            ),
            ReplaceProblem::Changed,
        );
        assert_eq!(
            crate::fs::file_identity(folder.folder(), name).unwrap(),
            saved
        );
        assert_eq!(fs::read(src.join(name)).unwrap(), bytes);
        no_temp(&src);
    }

    #[cfg(unix)]
    #[test]
    fn replacement_keeps_permissions_and_survives_close() {
        let (root, folder, expected) = source("mode");
        let path = root.join(NAME);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
        let old = fs::metadata(&path).unwrap();
        folder
            .replace_unchanged(NAME.as_ref(), &expected, b"new text")
            .unwrap();
        drop(folder);
        let new = fs::metadata(&path).unwrap();
        assert_ne!(old.ino(), new.ino());
        assert_eq!(new.mode() & 0o7777, 0o751);
        assert_eq!(fs::read(path).unwrap(), b"new text");
        no_temp(&root);
    }

    #[test]
    fn changed_or_longer_source_never_reaches_the_temp_step() {
        let (root, folder, expected) = source("changed");
        for bytes in [b"odd".as_slice(), b"ol", b"older"] {
            refused(
                folder.replace_unchanged_with(
                    NAME.as_ref(),
                    &Expected { bytes, ..expected },
                    b"new",
                    before_final_check(|_| panic!("prepared a temp")),
                ),
                ReplaceProblem::Changed,
            );
            assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
            no_temp(&root);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_in_place_edit_after_the_first_comparison_survives() {
        let (root, folder, expected) = source("in-place");
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|temp| {
                assert_eq!(fs::read(root.join(temp)).unwrap(), b"new");
                fs::write(root.join(NAME), b"edit").unwrap();
            }),
        );
        refused(result, ReplaceProblem::Changed);
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"edit");
        no_temp(&root);
    }

    #[test]
    fn a_save_by_rename_after_the_first_comparison_survives() {
        let (root, folder, expected) = source("rename");
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                fs::write(root.join("save"), b"edit").unwrap();
                fs::rename(root.join("save"), root.join(NAME)).unwrap();
            }),
        );
        refused(result, ReplaceProblem::Changed);
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"edit");
        no_temp(&root);
    }

    #[test]
    fn another_file_at_the_temp_name_is_neither_installed_nor_removed() {
        let (root, folder, expected) = source("swapped-temp");
        let mut taken = None;
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|temp| {
                let path = root.join(temp);
                #[cfg(unix)]
                fs::remove_file(&path).unwrap();
                #[cfg(windows)]
                fs::rename(&path, root.join("moved-temp")).unwrap();
                fs::write(&path, b"other").unwrap();
                taken = Some(path);
            }),
        );
        refused(result, ReplaceProblem::Changed);
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        assert_eq!(fs::read(taken.unwrap()).unwrap(), b"other");
        #[cfg(windows)]
        assert!(!root.join("moved-temp").exists());
    }

    fn io_failure(result: Result<(), ReplaceProblem>, expected: io::ErrorKind) {
        let problem = result.unwrap_err();
        let ReplaceProblem::Io(error) = problem else {
            panic!("expected an I/O error, got {problem:?}");
        };
        assert_eq!(error.kind(), expected);
    }

    #[cfg(unix)]
    #[test]
    fn gone_before_the_temp_is_changed() {
        let (root, _, expected) = source("gone-before-temp");
        let dir = root.join("dir");
        fs::create_dir(&dir).unwrap();
        fs::rename(root.join(NAME), dir.join(NAME)).unwrap();
        let folder = SourceFolder::open(&root, &["dir".as_ref()]).unwrap();
        let result = folder.replace_unchanged_with(NAME.as_ref(), &expected, b"new", |step| {
            if let ReplaceStep::BeforeTemp = step {
                fs::remove_file(dir.join(NAME)).unwrap();
                fs::remove_dir(&dir).unwrap();
            }
        });
        refused(result, ReplaceProblem::Changed);
        assert!(!dir.exists());
        no_temp(&root);
    }

    #[test]
    fn gone_is_only_missing_or_being_deleted() {
        use crate::fs::platform::is_gone;

        assert!(is_gone(&io::ErrorKind::NotFound.into()));
        assert!(!is_gone(&io::ErrorKind::PermissionDenied.into()));
        assert!(!is_gone(&io::ErrorKind::Other.into()));
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{ERROR_DELETE_PENDING, ERROR_PATH_NOT_FOUND};

            for code in [ERROR_PATH_NOT_FOUND, ERROR_DELETE_PENDING] {
                assert!(is_gone(&io::Error::from_raw_os_error(code as i32)));
            }
        }
    }

    #[test]
    fn gone_errors_convert_to_changed() {
        let convert = |error: io::Error| Err(ReplaceProblem::from(error));
        refused(
            convert(io::ErrorKind::NotFound.into()),
            ReplaceProblem::Changed,
        );
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::Other] {
            io_failure(convert(kind.into()), kind);
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::ERROR_DELETE_PENDING;

            let pending = io::Error::from_raw_os_error(ERROR_DELETE_PENDING as i32);
            refused(convert(pending), ReplaceProblem::Changed);
        }
    }

    #[cfg(windows)]
    #[test]
    fn gone_while_being_deleted_is_changed() {
        let (root, folder, expected) = source("pending-open");
        let held = crate::fs::platform::hold_for_delete(&root.join(NAME));
        let result = folder.replace_unchanged(NAME.as_ref(), &expected, b"new");
        drop(held);
        refused(result, ReplaceProblem::Changed);
        assert!(!root.join(NAME).exists());
        no_temp(&root);
    }

    #[cfg(windows)]
    #[test]
    fn gone_while_being_deleted_at_the_final_check_is_changed() {
        let (root, folder, expected) = source("pending-check");
        let mut held = None;
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                held = Some(crate::fs::platform::hold_for_delete(&root.join(NAME)));
            }),
        );
        drop(held.unwrap());
        refused(result, ReplaceProblem::Changed);
        assert!(!root.join(NAME).exists());
        no_temp(&root);
    }

    #[test]
    fn a_source_removed_since_the_check_is_changed() {
        let (root, folder, expected) = source("missing-source");
        fs::remove_file(root.join(NAME)).unwrap();
        refused(
            folder.replace_unchanged(NAME.as_ref(), &expected, b"new"),
            ReplaceProblem::Changed,
        );
        no_temp(&root);
    }

    #[test]
    fn a_link_at_the_name_is_non_regular() {
        let (root, folder, expected) = source("link-at-name");
        let (outside, _, _) = source("link-at-name-out");
        fs::remove_file(root.join(NAME)).unwrap();
        #[cfg(unix)]
        symlink(outside.join(NAME), root.join(NAME)).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(outside.join(NAME), root.join(NAME))
        {
            assert_eq!(
                error.raw_os_error(),
                Some(ERROR_PRIVILEGE_NOT_HELD as i32),
                "cannot create the file symlink: {error}",
            );
            assert!(
                std::env::var_os("CI").is_none(),
                "CI must be able to create a file symlink: {error}",
            );
            eprintln!(
                "skipped: creating a file symlink needs the symlink privilege or Developer Mode ({error})"
            );
            return;
        }
        refused(
            folder.replace_unchanged(NAME.as_ref(), &expected, b"new"),
            ReplaceProblem::NonRegular,
        );
        assert_eq!(fs::read(outside.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_source_stays_an_io_error() {
        if geteuid().is_root() {
            return;
        }
        let (root, folder, expected) = source("unreadable-source");
        let mode = mora_test_support::ModeGuard::set(root.join(NAME), 0o000);
        let result = folder.replace_unchanged(NAME.as_ref(), &expected, b"new");
        drop(mode);
        io_failure(result, io::ErrorKind::PermissionDenied);
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_refuses_the_temp_is_an_io_error() {
        if geteuid().is_root() {
            return;
        }
        let (root, folder, expected) = source("temp-denied");
        let mode = mora_test_support::ModeGuard::set(root.path(), 0o555);
        let result = folder.replace_unchanged(NAME.as_ref(), &expected, b"new");
        drop(mode);
        io_failure(result, io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_the_final_check_cannot_stat_is_an_io_error() {
        if geteuid().is_root() {
            return;
        }
        let (root, folder, expected) = source("stat-denied");
        let mut paused = None;
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|temp| {
                paused = Some((
                    root.join(temp),
                    mora_test_support::ModeGuard::set(root.path(), 0o600),
                ));
            }),
        );
        let (temp, mode) = paused.unwrap();
        drop(mode);
        // The guard cannot remove the temp while the folder denies search.
        if temp.try_exists().unwrap() {
            fs::remove_file(temp).unwrap();
        }
        io_failure(result, io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[test]
    fn a_missing_name_is_not_recreated() {
        let (root, folder, expected) = source("missing");
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                #[cfg(unix)]
                fs::remove_file(root.join(NAME)).unwrap();
                #[cfg(windows)]
                fs::rename(root.join(NAME), root.join("away")).unwrap();
            }),
        );
        refused(result, ReplaceProblem::Changed);
        assert!(!root.join(NAME).exists());
        no_temp(&root);
    }

    #[test]
    fn a_link_swapped_in_after_the_check_is_left_alone() {
        let (root, folder, expected) = source("link");
        let (outside, _, _) = source("link-out");
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                #[cfg(unix)]
                {
                    fs::remove_file(root.join(NAME)).unwrap();
                    symlink(outside.join(NAME), root.join(NAME)).unwrap();
                }
                #[cfg(windows)]
                {
                    fs::rename(root.join(NAME), root.join("away")).unwrap();
                    fs::hard_link(outside.join(NAME), root.join(NAME)).unwrap();
                }
            }),
        );
        refused(result, ReplaceProblem::Changed);
        #[cfg(unix)]
        assert!(root.join(NAME).is_symlink());
        #[cfg(windows)]
        {
            let other = crate::fs::Directory::root(&outside).unwrap();
            assert_eq!(
                crate::fs::file_identity(folder.folder(), NAME.as_ref()).unwrap(),
                crate::fs::file_identity(&other, NAME.as_ref()).unwrap()
            );
        }
        assert_eq!(fs::read(outside.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    fn replace_in(
        label: &str,
        parts: &[&OsStr],
        mut change: impl FnMut(&Path),
    ) -> (Scratch, Result<(), ReplaceProblem>) {
        let (root, folder, expected) = source_in(label, parts);
        let mut paused = false;
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                paused = true;
                change(&root);
            }),
        );
        assert!(paused);
        (root, result)
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_renamed_after_the_walk_is_changed() {
        let (root, result) = replace_in("moved-parent", &["src".as_ref()], |root| {
            fs::rename(root.join("src"), root.join("moved")).unwrap();
        });
        refused(result, ReplaceProblem::Changed);
        assert_eq!(fs::read(root.join("moved/main.mr")).unwrap(), b"old");
        no_temp(&root.join("moved"));
    }

    #[cfg(unix)]
    #[test]
    fn a_nested_folder_renamed_after_the_walk_is_changed() {
        let parts = ["src".as_ref(), "sub".as_ref()];
        let (root, result) = replace_in("moved-nested", &parts, |root| {
            fs::rename(root.join("src/sub"), root.join("src/other")).unwrap();
        });
        refused(result, ReplaceProblem::Changed);
        assert_eq!(fs::read(root.join("src/other/main.mr")).unwrap(), b"old");
        no_temp(&root.join("src/other"));
    }

    #[cfg(unix)]
    #[test]
    fn an_unchanged_path_after_the_walk_still_replaces() {
        let parts = ["src".as_ref(), "sub".as_ref()];
        let (root, result) = replace_in("same-nested", &parts, |_| {});
        result.unwrap();
        assert_eq!(fs::read(root.join("src/sub/main.mr")).unwrap(), b"new");
        no_temp(&root.join("src/sub"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_swapped_in_for_a_folder_after_the_walk_is_non_regular() {
        let (root, result) = replace_in("linked-parent", &["src".as_ref()], |root| {
            fs::rename(root.join("src"), root.join("moved")).unwrap();
            symlink("moved", root.join("src")).unwrap();
        });
        refused(result, ReplaceProblem::NonRegular);
        assert_eq!(fs::read(root.join("moved/main.mr")).unwrap(), b"old");
        no_temp(&root.join("moved"));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_replaced_after_the_walk_is_changed() {
        let (root, result) = replace_in("new-parent", &["src".as_ref()], |root| {
            fs::rename(root.join("src"), root.join("moved")).unwrap();
            fs::create_dir(root.join("src")).unwrap();
        });
        refused(result, ReplaceProblem::Changed);
        assert_eq!(fs::read(root.join("moved/main.mr")).unwrap(), b"old");
        assert!(fs::read_dir(root.join("src")).unwrap().next().is_none());
        no_temp(&root.join("moved"));
    }

    #[cfg(unix)]
    #[test]
    fn a_middle_folder_replaced_around_the_held_folder_still_replaces() {
        let parts = ["src".as_ref(), "sub".as_ref()];
        let (root, result) = replace_in("new-middle", &parts, |root| {
            fs::rename(root.join("src"), root.join("old")).unwrap();
            fs::create_dir(root.join("src")).unwrap();
            fs::rename(root.join("old/sub"), root.join("src/sub")).unwrap();
        });
        result.unwrap();
        assert_eq!(fs::read(root.join("src/sub/main.mr")).unwrap(), b"new");
        no_temp(&root.join("src/sub"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_swapped_in_for_a_middle_folder_after_the_walk_is_non_regular() {
        let parts = ["src".as_ref(), "sub".as_ref()];
        let (root, result) = replace_in("linked-middle", &parts, |root| {
            fs::rename(root.join("src"), root.join("moved")).unwrap();
            symlink("moved", root.join("src")).unwrap();
        });
        refused(result, ReplaceProblem::NonRegular);
        assert_eq!(fs::read(root.join("moved/sub/main.mr")).unwrap(), b"old");
        no_temp(&root.join("moved/sub"));
    }

    #[cfg(unix)]
    #[test]
    fn a_project_folder_replaced_after_the_walk_is_changed() {
        let moved = Scratch::in_temp("replace-project-moved");
        let (root, result) = replace_in("project", &[], |root| {
            fs::rename(root, moved.path()).unwrap();
            fs::create_dir(root).unwrap();
        });
        refused(result, ReplaceProblem::Changed);
        assert_eq!(fs::read(moved.join(NAME)).unwrap(), b"old");
        assert!(fs::read_dir(&root).unwrap().next().is_none());
        no_temp(&moved);
    }

    #[cfg(windows)]
    #[test]
    fn a_held_source_folder_cannot_be_renamed_after_the_walk() {
        let parts = ["src".as_ref(), "sub".as_ref()];
        for (path, parts) in [("src", &parts[..1]), ("src/sub", &parts[..])] {
            let (root, result) = replace_in("held-parent", parts, |root| {
                fs::rename(root.join("src"), root.join("moved")).unwrap_err();
            });
            result.unwrap();
            assert_eq!(fs::read(root.join(path).join(NAME)).unwrap(), b"new");
            no_temp(&root.join(path));
        }
    }

    #[test]
    fn a_link_in_place_of_a_source_folder_is_refused() {
        let (root, _, expected) = source("dir");
        let (outside, _, _) = source("dir-out");
        let src = root.join("src");
        fs::create_dir(&src).unwrap();
        fs::rename(root.join(NAME), src.join(NAME)).unwrap();
        fs::rename(&src, root.join("moved")).unwrap();
        #[cfg(unix)]
        symlink(outside.path(), &src).unwrap();
        #[cfg(windows)]
        mora_test_support::junction(&src, outside.path());
        let result = SourceFolder::open(&root, &["src".as_ref()])
            .and_then(|dir| dir.replace_unchanged(NAME.as_ref(), &expected, b"new"));
        refused(result, ReplaceProblem::NonRegular);
        assert_eq!(fs::read(outside.join(NAME)).unwrap(), b"old");
        no_temp(&outside);
        no_temp(&root.join("moved"));
    }

    #[test]
    fn a_name_must_be_one_component() {
        let (root, folder, expected) = source("leaf");
        let (outside, _, _) = source("leaf-out");
        #[cfg(unix)]
        symlink(outside.path(), root.join("link")).unwrap();
        #[cfg(windows)]
        mora_test_support::junction(&root.join("link"), outside.path());
        for name in [OsStr::new("link/main.mr"), outside.join(NAME).as_os_str()] {
            refused(
                folder.replace_unchanged(name, &expected, b"new"),
                ReplaceProblem::NonRegular,
            );
        }
        assert_eq!(fs::read(outside.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_waiting_for_a_writer() {
        let (root, folder, expected) = source("fifo");
        mkfifo(root.join("pipe").as_path(), nix::sys::stat::Mode::S_IRUSR).unwrap();
        refused(
            folder.replace_unchanged("pipe".as_ref(), &expected, b"new"),
            ReplaceProblem::NonRegular,
        );
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_write_bit_cleared_before_the_final_check_is_read_only() {
        let (root, folder, expected) = source("late-write-bit");
        let mut mode = None;
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                mode = Some(mora_test_support::ModeGuard::set(root.join(NAME), 0o444));
            }),
        );
        drop(mode);
        refused(result, ReplaceProblem::ReadOnly);
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_mode_changed_before_the_final_check_is_changed() {
        let (root, folder, expected) = source("late-mode");
        let path = root.join(NAME);
        let _initial = mora_test_support::ModeGuard::set(&path, 0o600);
        assert_ne!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
        let mut mode = None;
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                mode = Some(mora_test_support::ModeGuard::set(&path, 0o640));
            }),
        );
        let current = fs::metadata(&path).unwrap().mode() & 0o777;
        drop(mode);
        refused(result, ReplaceProblem::Changed);
        assert_eq!(current, 0o640);
        assert_eq!(fs::read(path).unwrap(), b"old");
        no_temp(&root);
    }

    #[test]
    fn a_link_added_before_the_final_check_is_linked() {
        let (root, folder, expected) = source("late-link");
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                fs::hard_link(root.join(NAME), root.join("other")).unwrap();
            }),
        );
        refused(result, ReplaceProblem::Linked);
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        assert_eq!(fs::read(root.join("other")).unwrap(), b"old");
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn an_owner_changed_before_the_final_check_is_read_only() {
        if !geteuid().is_root() {
            return;
        }
        let (root, folder, expected) = source("late-owner");
        let result = folder.replace_unchanged_with(
            NAME.as_ref(),
            &expected,
            b"new",
            before_final_check(|_| {
                chown(root.join(NAME).as_path(), Some(Uid::from_raw(1)), None).unwrap();
            }),
        );
        refused(result, ReplaceProblem::ReadOnly);
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn group_write_does_not_replace_the_owner_write_bit() {
        let (root, folder, expected) = source("write-bit");
        fs::set_permissions(root.join(NAME), fs::Permissions::from_mode(0o460)).unwrap();
        refused(
            folder.replace_unchanged_with(NAME.as_ref(), &expected, b"new", |_| {
                panic!("reached BeforeTemp")
            }),
            ReplaceProblem::ReadOnly,
        );
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[cfg(unix)]
    #[test]
    fn another_users_file_is_refused_even_as_root() {
        if !geteuid().is_root() {
            return;
        }
        let (root, folder, expected) = source("owner");
        chown(root.join(NAME).as_path(), Some(Uid::from_raw(1)), None).unwrap();
        refused(
            folder.replace_unchanged(NAME.as_ref(), &expected, b"new"),
            ReplaceProblem::ReadOnly,
        );
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[test]
    fn a_second_link_is_not_split_off() {
        let (root, folder, expected) = source("hardlink");
        fs::hard_link(root.join(NAME), root.join("other")).unwrap();
        refused(
            folder.replace_unchanged_with(NAME.as_ref(), &expected, b"new", |_| {
                panic!("reached BeforeTemp")
            }),
            ReplaceProblem::Linked,
        );
        assert_eq!(fs::read(root.join(NAME)).unwrap(), b"old");
        no_temp(&root);
    }

    #[test]
    fn temp_names_are_short_and_collisions_are_bounded() {
        let mut names = std::collections::HashSet::new();
        let result = reserve_temp(|name| {
            let name = name.to_str().unwrap();
            assert!(name.starts_with(&format!(".mora-fix-{}-", std::process::id())));
            assert!(name.ends_with(".tmp"));
            assert!(name.len() <= 45);
            assert!(names.insert(name.to_owned()));
            assert!(names.len() <= 256);
            Err::<(), _>(io::Error::from(io::ErrorKind::AlreadyExists))
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(names.len(), 256);
    }

    #[test]
    fn comparison_reports_a_read_error() {
        struct FailedRead(bool);

        impl Read for FailedRead {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                assert!(!self.0, "read again after a real error");
                self.0 = true;
                Err(io::ErrorKind::Other.into())
            }
        }

        let error = same_bytes(FailedRead(false), b"old").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
    }

    #[test]
    fn comparison_checks_the_last_chunk_and_end_of_file() {
        let bytes = vec![b'a'; 65_537];
        assert!(same_bytes(&bytes[..], &bytes).unwrap());
        assert!(same_bytes(&b""[..], b"").unwrap());
        assert!(!same_bytes(&bytes[..65_536], &bytes).unwrap());
        let mut longer = io::repeat(b'a').take(100_000);
        assert!(!same_bytes(&mut longer, &bytes).unwrap());
        assert_eq!(longer.limit(), 100_000 - 65_538);
        let mut other = bytes.clone();
        other[65_536] = b'b';
        assert!(!same_bytes(&other[..], &bytes).unwrap());
    }

    #[test]
    fn comparison_handles_interruptions_and_short_reads() {
        struct Short(Option<&'static [u8]>);
        impl Read for Short {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                let Some(input) = self.0.as_mut() else {
                    self.0 = Some(b"abc");
                    return Err(io::ErrorKind::Interrupted.into());
                };
                input.read(&mut out[..1])
            }
        }
        assert!(same_bytes(Short(None), b"abc").unwrap());
    }
}
