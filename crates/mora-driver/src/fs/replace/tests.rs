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
                        "fs::replace::tests::windows::open_source_for_writing_in_a_child",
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
    if let Err(error) = std::os::windows::fs::symlink_file(outside.join(NAME), root.join(NAME)) {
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
