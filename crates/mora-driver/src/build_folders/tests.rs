use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use super::*;

#[test]
fn an_overlapping_publication_waits_for_the_first_writer() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-writer-lock");
    let first = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let second = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let stage = |folders: &BuildFolders, value| {
        let work = folders.work_folder().unwrap();
        fs::write(work.path().join("app"), value).unwrap();
        fs::write(work.path().join("app.o"), value).unwrap();
        work
    };
    let mut first_work = stage(&first, b"one");
    let second_work = stage(&second, b"two");
    let output = first.output.join("app");
    let source = first_work.path().join("app");
    let lock = first.lock().unwrap();
    let (started, starting) = channel();
    let (published, publishing) = channel();

    std::thread::scope(|scope| {
        scope.spawn(move || {
            started.send(()).unwrap();
            second
                .publish(
                    second_work,
                    "app",
                    ObjectFormat::Elf,
                    Sidecars::new([Artifact::Object]),
                )
                .unwrap();
            published.send(()).unwrap();
        });
        starting.recv().unwrap();
        let before = publishing.recv_timeout(Duration::from_millis(150));
        let written = first
            .install(
                &mut first_work,
                "app",
                &Sidecars::new([Artifact::Object]),
                &source,
                &output,
            )
            .and_then(|()| fs::read(&output).map_err(|error| write_error(&output, error)));
        drop(lock);
        assert_eq!(written.unwrap(), b"one");
        assert_eq!(before, Err(RecvTimeoutError::Timeout));
        publishing.recv().unwrap();
        assert_eq!(fs::read(&output).unwrap(), b"two");
        assert_eq!(fs::read(output.with_extension("o")).unwrap(), b"two");
    });
}

#[cfg(unix)]
#[test]
fn publishing_refuses_a_linked_lock_file() {
    use std::os::unix::fs::symlink;

    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-linked-lock");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let outside = root.join("outside");
    fs::write(&outside, b"untouched").unwrap();
    symlink(&outside, &folders.lock).unwrap();
    let work = folders.work_folder().unwrap();
    fs::write(work.path().join("app"), b"completed").unwrap();

    assert!(
        folders
            .publish(work, "app", ObjectFormat::Elf, Sidecars::default())
            .is_err()
    );
    assert!(!folders.output.join("app").exists());
    assert_eq!(fs::read(outside).unwrap(), b"untouched");
}

/// Removing a folder that is held open fails on Windows, so only Unix can
/// make the folder go missing under the build.
#[cfg(unix)]
#[test]
fn work_reservation_reports_a_missing_tmp_folder() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-missing-temp");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    fs::remove_dir(&folders.temp).unwrap();
    let Err(BuildError::Write { path, source }) = folders.work_folder() else {
        panic!("a missing tmp folder should stop the build");
    };
    assert!(path.starts_with(&folders.temp));
    assert_eq!(source.kind(), io::ErrorKind::NotFound);
}

const RESERVATION_MARKER: &str = "MORA_TEST_STAGING_COLLISIONS";

#[test]
fn work_reservation_keeps_existing_work_folders() {
    mora_test_support::assert_child_passes(&mut mora_test_support::child_test(
        "build_folders::tests::work_reservation_keeps_existing_work_folders_in_a_child",
        RESERVATION_MARKER,
    ));
}

/// Counts reservations from the process's first, so it runs in a child.
#[test]
#[ignore = "runs in a child process"]
fn work_reservation_keeps_existing_work_folders_in_a_child() {
    mora_test_support::only_in_child(RESERVATION_MARKER, || {
        let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-reserved");
        let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
        for index in 0..257 {
            let path = folders.temp.join(format!("{}-{index}", std::process::id()));
            fs::create_dir(path).unwrap();
        }
        let Err(BuildError::Write { path, source }) = folders.work_folder() else {
            panic!("the occupied sequence should exhaust the retry bound");
        };
        assert_eq!(path, folders.temp);
        assert_eq!(source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(source.to_string(), "cannot reserve a unique work folder");
        assert_eq!(fs::read_dir(&folders.temp).unwrap().count(), 257);

        let work = folders.work_folder().unwrap();
        assert!(work.path().ends_with(format!("{}-257", std::process::id())));
    });
}

#[test]
fn publishing_for_a_run_keeps_its_own_copy_of_the_executable() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-publish-for-run");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let work = folders.work_folder().unwrap();
    let name = Artifact::Executable(ObjectFormat::Elf).file_name("app");
    fs::write(work.path().join(&name), b"program").unwrap();
    let build = folders
        .publish_for_run(work, "app", ObjectFormat::Elf, Sidecars::default())
        .unwrap();
    assert_eq!(build.output(), folders.output.join(&name));
    assert_ne!(build.executable(), build.output());
    assert_eq!(fs::read(build.output()).unwrap(), b"program");
    assert_eq!(fs::read(build.executable()).unwrap(), b"program");
}

#[test]
fn publishing_rejects_foreign_work_and_executable_sidecars() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-wrong-output");
    let another =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-foreign-work");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let other = BuildFolders::prepare(&another, ProfileName::Dev, None).unwrap();
    // Every other build of the same project shares its `target/mora/tmp`:
    // one for the release profile, one for an explicit target, and one with
    // the same profile and target, which publishes into the same output folder.
    let release = BuildFolders::prepare(&root, ProfileName::Release, None).unwrap();
    let targeted = BuildFolders::prepare(&root, ProfileName::Dev, Some("custom")).unwrap();
    let same = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    for (work, sidecar, expected) in [
        (
            other.work_folder().unwrap(),
            Sidecars::default(),
            "work folder was reserved by another build",
        ),
        (
            release.work_folder().unwrap(),
            Sidecars::default(),
            "work folder was reserved by another build",
        ),
        (
            targeted.work_folder().unwrap(),
            Sidecars::default(),
            "work folder was reserved by another build",
        ),
        (
            same.work_folder().unwrap(),
            Sidecars::default(),
            "work folder was reserved by another build",
        ),
        (
            folders.work_folder().unwrap(),
            Sidecars::new([Artifact::Executable(ObjectFormat::Elf)]),
            "expected a sidecar, not the executable",
        ),
        (
            folders.work_folder().unwrap(),
            Sidecars::new([Artifact::Object, Artifact::Mir, Artifact::Object]),
            "the same sidecar twice",
        ),
    ] {
        let error = folders
            .publish(work, "app", ObjectFormat::Elf, sidecar)
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn publication_refuses_a_directory_in_place_of_an_object() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-object-directory");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let previous = folders.output.join("app.o");
    fs::create_dir(&previous).unwrap();
    let work = folders.work_folder().unwrap();
    fs::write(work.path().join("app.o"), b"new object").unwrap();
    fs::write(work.path().join("app"), b"new executable").unwrap();
    let error = folders
        .publish(
            work,
            "app",
            ObjectFormat::Elf,
            Sidecars::new([Artifact::Object]),
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("expected an artifact file"),
        "{error}"
    );
    assert!(previous.is_dir());
    assert!(!folders.output.join("app").exists());
}

#[test]
fn a_missing_staged_object_leaves_the_previous_artifacts_in_place() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-missing-object");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let original = folders.output.join("app");
    fs::write(&original, b"old executable").unwrap();
    for previous in [None, Some(b"old object".as_slice())] {
        let object = original.with_extension("o");
        if let Some(bytes) = previous {
            fs::write(&object, bytes).unwrap();
        }
        let work = folders.work_folder().unwrap();
        fs::write(work.path().join("app"), b"new executable").unwrap();
        assert!(
            folders
                .publish(
                    work,
                    "app",
                    ObjectFormat::Elf,
                    Sidecars::new([Artifact::Object])
                )
                .is_err()
        );
        assert_eq!(fs::read(&original).unwrap(), b"old executable");
        assert_eq!(fs::read(&object).ok().as_deref(), previous);
    }
}

#[test]
fn publishing_removes_a_new_object_if_the_executable_cannot_be_published() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-remove-new-object");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    fs::create_dir(folders.output.join("app")).unwrap();
    let work = folders.work_folder().unwrap();
    fs::write(work.path().join("app.o"), b"new object").unwrap();
    fs::write(work.path().join("app"), b"new executable").unwrap();
    assert!(
        folders
            .publish(
                work,
                "app",
                ObjectFormat::Elf,
                Sidecars::new([Artifact::Object])
            )
            .is_err()
    );
    assert!(folders.output.join("app").is_dir());
    assert!(!folders.output.join("app.o").exists());
}

#[test]
fn a_published_sidecar_leaves_no_backup_while_its_build_is_alive() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-backup-dropped");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let destination = folders.output.join("app.o");
    fs::write(&destination, b"old object").unwrap();
    let work = folders.work_folder().unwrap();
    let folder = work.path().to_owned();
    fs::write(folder.join("app.o"), b"new object").unwrap();
    fs::write(folder.join("app"), b"new executable").unwrap();
    // The build stays alive, as `mora run` holds it while the program runs:
    // a kill now would leave this folder behind.
    let build = folders
        .publish_for_run(
            work,
            "app",
            ObjectFormat::Elf,
            Sidecars::new([Artifact::Object]),
        )
        .unwrap();
    assert_eq!(fs::read(&destination).unwrap(), b"new object");
    assert!(
        !folder.join(BACKUP).exists(),
        "the replaced sidecar was kept after a successful publication"
    );
    drop(build);
}

#[test]
fn publication_reports_an_unreadable_destination() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-output-replaced");
    let mut folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    folders.output.push("invalid\0component");
    let work = folders.work_folder().unwrap();
    fs::write(work.path().join("app"), b"new executable").unwrap();
    let error = folders
        .publish(work, "app", ObjectFormat::Elf, Sidecars::default())
        .unwrap_err();
    let BuildError::Write { path, source } = error else {
        panic!("{error}");
    };
    assert_eq!(source.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(path, folders.output.join("app.dSYM"));
}

#[test]
fn preparing_a_child_reports_its_missing_parent() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-missing-parent");
    let parent = root.join("missing");
    let error = make_directory(&parent, "child").unwrap_err();
    let BuildError::Write { path, source } = error else {
        panic!("{error}");
    };
    assert_eq!(path, parent.join("child"));
    assert_eq!(source.kind(), io::ErrorKind::NotFound);
}

/// A file where a build folder goes is refused and left as it was, not taken
/// for the folder.
#[test]
fn preparing_a_child_refuses_a_file_in_its_place() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-file-child");
    fs::write(root.join("child"), b"kept").unwrap();
    let made = make_directory(root.path(), "child");
    let Err(BuildError::Write { path, source }) = made else {
        panic!("a file in place of a folder should be refused: {made:?}");
    };
    assert_eq!(path, root.join("child"));
    assert_eq!(source.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(fs::read(root.join("child")).unwrap(), b"kept");
}

/// A link where a build folder goes is refused, and nothing is made in the
/// folder it points to.
#[cfg(unix)]
#[test]
fn preparing_a_child_refuses_a_link_in_its_place() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-linked-child");
    let outside =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-linked-child-outside");
    std::os::unix::fs::symlink(outside.path(), root.join("child")).unwrap();
    let made = make_directory(root.path(), "child");
    let Err(BuildError::Write { path, source }) = made else {
        panic!("a link in place of a folder should be refused: {made:?}");
    };
    assert_eq!(path, root.join("child"));
    assert_eq!(source.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn publishing_does_not_lock_a_fifo() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-fifo-lock");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let status = std::process::Command::new("mkfifo")
        .arg(&folders.lock)
        .status()
        .unwrap();
    assert!(status.success());
    let work = folders.work_folder().unwrap();
    fs::write(work.path().join("app"), b"completed").unwrap();
    let error = folders
        .publish(work, "app", ObjectFormat::Elf, Sidecars::default())
        .unwrap_err();
    assert!(
        error.to_string().contains("expected a regular lock file"),
        "{error}"
    );
    assert!(!folders.output.join("app").exists());
}

#[test]
fn preparing_removes_a_work_folder_that_no_build_holds() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-stale-work");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let stale = folders.temp.join("999999-0");
    fs::create_dir_all(stale.join(".run")).unwrap();
    fs::write(stale.join(".lock"), b"").unwrap();
    fs::write(stale.join("app.o"), b"object").unwrap();
    fs::write(stale.join(".run/app"), b"program").unwrap();

    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert!(!stale.exists());
}

#[test]
fn preparing_keeps_a_work_folder_that_a_build_holds() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-held-work");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let held = folders.temp.join("999999-1");
    fs::create_dir(&held).unwrap();
    // Held as a build holds it, so letting go unlocks before closing and a
    // process another test starts meanwhile cannot keep the lock alive.
    let lock = HeldLock::wait(fs::File::create(held.join(".lock")).unwrap()).unwrap();
    let running = folders.work_folder().unwrap();

    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert!(held.exists());
    assert!(running.path().exists());

    drop(lock);
    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert!(!held.exists());
    assert!(running.path().exists());
}

#[test]
fn preparing_removes_a_folder_whose_build_stopped_before_locking_it() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-lockless-work");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let stopped = folders.temp.join("999999-2");
    fs::create_dir(&stopped).unwrap();
    let file = folders.temp.join("note");
    fs::write(&file, b"kept").unwrap();

    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert!(!stopped.exists());
    assert!(file.exists());
}

#[test]
fn preparing_waits_for_a_build_that_is_setting_up_its_folder() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-setup-work");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let setup = folders.hold_setup().unwrap();
    let starting = folders.temp.join("999999-3");
    fs::create_dir(&starting).unwrap();
    let (prepared, preparing) = channel();

    std::thread::scope(|scope| {
        // The sender moves into the thread, so a prepare that panics drops it
        // and the wait below fails instead of waiting for ever.
        let root = &root;
        scope.spawn(move || {
            BuildFolders::prepare(root, ProfileName::Dev, None).unwrap();
            prepared.send(()).unwrap();
        });
        let before = preparing.recv_timeout(Duration::from_millis(150));
        assert_eq!(before, Err(RecvTimeoutError::Timeout));
        assert!(starting.exists());
        let lock = fs::File::create(starting.join(WORK_LOCK)).unwrap();
        lock.lock().unwrap();
        drop(setup);
        preparing.recv().unwrap();
        assert!(starting.exists());
    });
}

/// A work folder whose build let go of its lock, with a `.previous`
/// backup in it when `backup` holds its bytes, and nothing else written to
/// mark it.
fn left_work_folder(root: &Path, backup: Option<&[u8]>) -> PathBuf {
    let folders = BuildFolders::prepare(root, ProfileName::Dev, None).unwrap();
    let mut work = folders.work_folder().unwrap();
    let path = work.path().to_owned();
    if let Some(bytes) = backup {
        fs::write(path.join(BACKUP), bytes).unwrap();
    }
    work.cleanup = false;
    drop(work);
    path
}

#[test]
fn a_folder_with_a_backup_and_no_mark_survives_the_next_prepare() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-backup-only");
    let path = left_work_folder(&root, Some(b"previous object"));
    // Nothing but the backup itself protects it: no other file marks the folder.
    let names: Vec<_> = fs::read_dir(&path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert_eq!(fs::read(path.join(BACKUP)).unwrap(), b"previous object");
}

#[test]
fn a_folder_with_a_free_lock_and_no_backup_is_removed_by_the_next_prepare() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-no-backup");
    let path = left_work_folder(&root, None);
    assert!(path.exists());
    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert!(!path.exists());
}

#[test]
fn prepare_names_each_folder_it_keeps_for_a_backup_and_no_other() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-kept-named");
    let kept = left_work_folder(&root, Some(b"previous object"));
    let removed = left_work_folder(&root, None);
    // A build that still runs is not named, even while it holds a backup.
    let running = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let running = running.work_folder().unwrap();
    fs::write(running.path().join(BACKUP), b"replaced").unwrap();

    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert_eq!(folders.kept_backups(), Some(std::slice::from_ref(&kept)));
    assert!(!removed.exists());
}

#[test]
fn prepare_names_no_folder_when_none_holds_a_backup() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-kept-none");
    left_work_folder(&root, None);
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert_eq!(folders.kept_backups(), Some(&[][..]));
}

#[test]
fn prepare_says_its_clean_up_did_not_run_when_it_cannot_take_the_setup_lock() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-kept-no-lock");
    let kept = left_work_folder(&root, Some(b"previous object"));
    let setup = root.join("target/mora/locks").join(SETUP_LOCK);
    fs::remove_file(&setup).unwrap();
    fs::create_dir(&setup).unwrap();
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    // `None` is not an empty list: nothing was looked at.
    assert_eq!(folders.kept_backups(), None);
    assert!(kept.exists());
}

#[cfg(windows)]
#[test]
fn a_scan_reports_the_native_windows_path_of_each_backup() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-kept-path");
    let kept = left_work_folder(&root, Some(b"previous object"));
    let scan = kept_under(&root);
    assert_eq!(scan.len(), 1);
    assert_eq!(scan[0].as_os_str(), kept.as_os_str());
}

#[test]
fn a_scan_for_kept_folders_names_what_prepare_names_and_changes_nothing() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-kept-scan");
    assert!(kept_under(&root).is_empty());
    assert!(!root.join("target").exists());

    let kept = left_work_folder(&root, Some(b"previous object"));
    // A build that still runs is not named, even while it holds a backup.
    let running = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let running = running.work_folder().unwrap();
    fs::write(running.path().join(BACKUP), b"replaced").unwrap();
    let removed = left_work_folder(&root, None);

    assert_eq!(kept_under(&root), std::slice::from_ref(&kept));
    assert!(removed.exists(), "the scan removed an abandoned folder");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert_eq!(folders.kept_backups(), Some(&[kept][..]));
}

#[test]
fn the_publish_lock_is_named_after_the_target_and_profile() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-lock-name");
    let name = |profile, target| {
        let folders = BuildFolders::prepare(&root, profile, target).unwrap();
        folders
            .lock
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(name(ProfileName::Dev, None), "dev.lock");
    assert_eq!(name(ProfileName::Release, None), "release.lock");
    assert_eq!(name(ProfileName::Dev, Some("custom")), "custom-dev.lock");
}

/// What §17.3 says of folders the toolchain cannot check: a work folder whose
/// lock and backup cannot be looked up is left and not named, and an
/// unreadable `target/mora/tmp` names none, in the read-only scan and, on
/// Linux, in the clean-up, which then says it did not run; elsewhere such a
/// `tmp` stops the build.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_checked_is_left_and_not_named() {
    if nix::unistd::Uid::effective().is_root() {
        return;
    }
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-kept-unreadable");
    let kept = left_work_folder(&root, Some(b"previous object"));
    let temp = root.join("target/mora/tmp");
    for (path, scanned, cleaned) in [
        (kept.clone(), Some(Vec::new()), Some(Vec::new())),
        (temp.clone(), Some(Vec::new()), None),
    ] {
        let mode = mora_test_support::ModeGuard::set(&path, 0o0);
        let scan = kept_under(&root);
        let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).map(|l| l.kept);
        drop(mode);
        assert_eq!(Some(scan), scanned, "{path:?}");
        if path == temp && !cfg!(target_os = "linux") {
            // Only Linux can hold a folder it cannot read (`O_PATH`); elsewhere
            // an unreadable `tmp` stops the build, naming it (§17.3).
            let Err(BuildError::Write {
                path: refused,
                source,
            }) = folders
            else {
                panic!("an unreadable tmp should stop the build here: {folders:?}");
            };
            assert_eq!(refused, temp);
            assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
        } else {
            assert_eq!(folders.unwrap(), cleaned, "{path:?}");
        }
        assert!(kept.join(BACKUP).is_file(), "{path:?}");
    }
    assert_eq!(kept_under(&root), [kept]);
}

#[cfg(unix)]
const NO_LOCK_MARKER: &str = "MORA_TEST_WORK_FOLDER_ROOT";

/// A work folder whose lock file cannot be created is removed, and the
/// error names the lock file.
#[cfg(unix)]
#[test]
fn a_work_folder_that_cannot_take_its_lock_is_removed() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-no-lock");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let child = mora_test_support::child_test(
        "build_folders::tests::a_work_folder_that_cannot_take_its_lock_is_removed_in_a_child",
        NO_LOCK_MARKER,
    );
    // The umask makes each folder the child creates unwritable, so its
    // lock file cannot be created; the folders prepared above are not.
    let mut command = std::process::Command::new("/bin/sh");
    command
        .args(["-c", "umask 0277; exec \"$0\" \"$@\""])
        .arg(child.get_program())
        .args(child.get_args())
        .env(NO_LOCK_MARKER, root.path());
    mora_test_support::assert_child_passes(&mut command);
    assert_eq!(fs::read_dir(&folders.temp).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
#[ignore = "runs in a child process"]
fn a_work_folder_that_cannot_take_its_lock_is_removed_in_a_child() {
    // The superuser writes into an unwritable folder, so the lock would be
    // taken.
    if nix::unistd::Uid::effective().is_root() {
        return;
    }
    if let Some(root) = std::env::var_os(NO_LOCK_MARKER) {
        let folders = BuildFolders::prepare(Path::new(&root), ProfileName::Dev, None).unwrap();
        let Err(BuildError::Write { path, source }) = folders.work_folder() else {
            panic!("a folder that cannot hold a lock file should stop the build");
        };
        assert_eq!(path.file_name(), Some(WORK_LOCK.as_ref()));
        assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
        assert!(!path.parent().unwrap().exists());
    }
}

/// A folder whose `.previous` cannot be looked up, here because it cannot be
/// searched, is left alone and not named: what it holds is not known (§17.3).
#[cfg(unix)]
#[test]
fn a_folder_whose_backup_cannot_be_looked_up_is_left() {
    if nix::unistd::Uid::effective().is_root() {
        return;
    }
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-unsearchable-work");
    let work = root.join("work");
    fs::create_dir(&work).unwrap();
    let held = Directory::root(&work).unwrap();
    assert!(matches!(backup_state(&held), Found::Abandoned(_)));
    fs::write(work.join(BACKUP), b"").unwrap();
    assert!(matches!(backup_state(&held), Found::Backup));
    let _mode = mora_test_support::ModeGuard::set(&work, 0o600);
    assert!(matches!(backup_state(&held), Found::Left));
}

/// A clean-up that cannot read `target/mora/tmp` removes no folder an earlier
/// build left there (§17.3), while the build itself can still reserve its own
/// work folder when the folder is writable. Only Linux can hold a folder it
/// cannot read (`O_PATH`), so elsewhere such a folder stops the build.
#[cfg(target_os = "linux")]
#[test]
fn a_clean_up_that_cannot_read_the_work_folders_removes_none() {
    if nix::unistd::Uid::effective().is_root() {
        return;
    }
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-clean-up-unread");
    let abandoned = left_work_folder(&root, None);
    let temp = root.join("target/mora/tmp");
    let mode = mora_test_support::ModeGuard::set(&temp, 0o300);
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let work = folders.work_folder().map(|work| work.path().to_owned());
    drop(mode);
    assert_eq!(folders.kept_backups(), None);
    assert!(abandoned.exists());
    assert_eq!(work.unwrap().parent(), Some(temp.as_path()));
}

/// Makes `outside` hold a folder that a clean-up would remove, were it ever
/// to reach it through a swapped link.
#[cfg(unix)]
fn victim(outside: &Path) -> PathBuf {
    let victim = outside.join("victim");
    fs::create_dir_all(victim.join("inner")).unwrap();
    fs::write(victim.join("inner/file"), b"mine").unwrap();
    victim
}

/// Replaces the folder `path` with a link to `outside`, keeping the folder.
#[cfg(unix)]
fn swap_for_link(path: &Path, outside: &Path) {
    fs::rename(path, path.with_extension("moved")).unwrap();
    std::os::unix::fs::symlink(outside, path).unwrap();
}

#[cfg(unix)]
#[test]
fn a_work_folder_swapped_for_a_link_after_prepare_is_not_followed() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-swapped-tmp");
    let outside =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-swapped-outside");
    let victim = victim(&outside);
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    swap_for_link(&folders.temp, &outside);

    assert!(folders.remove_abandoned_work().is_some());
    let work = folders.work_folder().unwrap();
    assert!(work.path().starts_with(&folders.temp));
    drop(work);
    assert_eq!(fs::read(victim.join("inner/file")).unwrap(), b"mine");
    assert_eq!(fs::read_dir(&*outside).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn a_work_folder_swapped_for_a_link_while_the_setup_lock_is_held_is_not_followed() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-swapped-waiting");
    let outside =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-swapped-away");
    let victim = victim(&outside);
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let setup = folders.hold_setup().unwrap();
    let (prepared, preparing) = channel();

    std::thread::scope(|scope| {
        scope.spawn(|| {
            // Whether this opens the folder before or after the swap, it
            // must not reach `outside`.
            let _ = BuildFolders::prepare(&root, ProfileName::Dev, None);
            prepared.send(()).unwrap();
        });
        let before = preparing.recv_timeout(Duration::from_millis(150));
        assert_eq!(before, Err(RecvTimeoutError::Timeout));
        swap_for_link(&folders.temp, &outside);
        drop(setup);
        preparing.recv().unwrap();
    });
    assert_eq!(fs::read(victim.join("inner/file")).unwrap(), b"mine");
}

#[cfg(unix)]
#[test]
fn a_lock_folder_swapped_for_a_link_is_not_followed() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-swapped-locks");
    let outside =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-swapped-lockdir");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    swap_for_link(&root.join("target/mora/locks"), &outside);

    let work = folders.work_folder().unwrap();
    fs::write(work.path().join("app"), b"completed").unwrap();
    folders
        .publish(work, "app", ObjectFormat::Elf, Sidecars::default())
        .unwrap();
    assert_eq!(fs::read_dir(&*outside).unwrap().count(), 0);
    assert!(BuildFolders::prepare(&root, ProfileName::Dev, None).is_err());
    assert_eq!(fs::read_dir(&*outside).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_link_inside_an_abandoned_work_folder_is_removed_and_not_followed() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-inner-link");
    let outside =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-inner-outside");
    let victim = victim(&outside);
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let stale = folders.temp.join("999999-0");
    fs::create_dir(&stale).unwrap();
    std::os::unix::fs::symlink(&victim, stale.join("folder")).unwrap();
    std::os::unix::fs::symlink(victim.join("inner/file"), stale.join("file")).unwrap();

    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert!(!stale.exists());
    assert_eq!(fs::read(victim.join("inner/file")).unwrap(), b"mine");
}

/// Makes `link` a junction to the folder `target`.
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(windows)]
#[test]
fn a_junction_inside_an_abandoned_work_folder_is_removed_and_not_followed() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-inner-junction");
    let outside =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-junction-outside");
    fs::create_dir_all(outside.join("victim")).unwrap();
    fs::write(outside.join("victim/file"), b"mine").unwrap();
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let stale = folders.temp.join("999999-0");
    fs::create_dir(&stale).unwrap();
    junction(&stale.join("folder"), &outside.join("victim"));

    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert!(!stale.exists());
    assert_eq!(fs::read(outside.join("victim/file")).unwrap(), b"mine");
}

/// A listing of `target/mora/tmp` that fails part way is not a complete one:
/// the folders it did not reach are not known, so the clean-up counts as not
/// run and names none, as for a folder it cannot read at all (§17.3).
#[test]
fn a_listing_that_fails_part_way_counts_as_one_that_could_not_be_read() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-listing-error");
    let kept = left_work_folder(&root, Some(b"previous object"));
    let tmp = Directory::root(&root.join("target/mora/tmp")).unwrap();
    let name = kept.file_name().unwrap().to_owned();
    assert_eq!(
        work_folders_in(&tmp, [Ok(name.clone())]),
        Some(vec![(name.clone(), Found::Backup)])
    );
    let failed = work_folders_in(&tmp, [Ok(name), Err(io::Error::other("listing failed"))]);
    assert_eq!(failed, None);
}

/// A process started while a build holds a lock shares the lock's open file
/// until it runs its program, here stood for by a copy of the handle. The
/// build's release must free the lock all the same, or another build's
/// clean-up sees the folder as still in use.
#[test]
fn a_released_lock_is_free_while_a_copy_of_its_handle_is_open() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-lock-copy");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let held = folders.lock().unwrap();
    let copy = held.0.try_clone().unwrap();
    drop(held);
    let again = folders
        .locks
        .open_lock(OsStr::new(&folders.lock_name), false)
        .unwrap();
    assert!(again.try_lock().is_ok());
    drop(copy);
}

#[cfg(unix)]
mod work_folders {
    use std::fs;
    use std::io;

    use mora_test_support::{ModeGuard, Scratch};

    use super::super::cache::Work;
    use crate::cache::entropy;
    use crate::fs::{Directory, ReadProblem};

    fn failure(result: Result<Work, ReadProblem>) -> io::Error {
        match result {
            Err(ReadProblem::Io(error)) => error,
            Err(ReadProblem::Refused(_)) => panic!("refused, not an I/O error"),
            Ok(_) => panic!("the reservation should fail"),
        }
    }

    #[test]
    fn a_work_folder_name_that_is_taken_is_not_reused_and_the_search_ends() {
        let scratch = Scratch::in_temp("work-name-taken");
        let project = Directory::cache_root(scratch.path()).unwrap();
        let constant = |bytes: &mut [u8]| {
            bytes.fill(7);
            Ok(())
        };
        let taken = scratch
            .join("target/mora/tmp")
            .join(format!("work-{}", "07".repeat(16)));
        fs::create_dir_all(&taken).unwrap();
        fs::write(taken.join("note"), b"another publication").unwrap();
        let error = failure(Work::reserve_with(&project, constant));
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(error.to_string(), "cannot reserve a cache workspace");
        assert_eq!(
            fs::read(taken.join("note")).unwrap(),
            b"another publication"
        );
    }

    #[test]
    fn a_folder_that_cannot_be_written_stops_the_reservation_with_its_error() {
        if nix::unistd::geteuid().is_root() {
            return;
        }
        let scratch = Scratch::in_temp("work-read-only");
        let project = Directory::cache_root(scratch.path()).unwrap();
        // `target` cannot be made in a read-only project.
        let read_only = ModeGuard::set(scratch.path(), 0o500);
        let error = failure(Work::reserve_with(&project, entropy));
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        drop(read_only);

        // Nor can a work folder in a read-only `tmp`.
        let tmp = scratch.join("target/mora/tmp");
        fs::create_dir_all(&tmp).unwrap();
        let _read_only_tmp = ModeGuard::set(&tmp, 0o500);
        let error = failure(Work::reserve_with(&project, entropy));
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}

/// A build removes its own work folder only while the name still refers to
/// it: a folder holding a file that someone renamed into that place before
/// the drop is left.
#[cfg(unix)]
#[test]
fn a_folder_renamed_into_a_work_folders_name_survives_its_drop() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-work-renamed");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let work = folders.work_folder().unwrap();
    let path = work.path().to_owned();
    fs::rename(&path, path.with_extension("moved")).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("mine"), b"mine").unwrap();
    drop(work);
    assert_eq!(fs::read(path.join("mine")).unwrap(), b"mine");
}

/// A kept folder renamed onto a new work folder's name between its making and
/// its opening is left as it is, and the build takes the next name.
#[cfg(unix)]
#[test]
fn a_folder_swapped_in_for_a_new_work_folder_is_left_and_another_taken() {
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-work-swapped-in");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let kept = root.join("kept");
    fs::create_dir(&kept).unwrap();
    fs::write(kept.join(BACKUP), b"backup").unwrap();
    let mut swapped = None;
    let work = folders
        .work_folder_made_by(|tmp, name| {
            if swapped.is_some() {
                return tmp.create_dir(name);
            }
            let made = folders.temp.join(name);
            fs::create_dir(&made).unwrap();
            fs::rename(&made, made.with_extension("moved")).unwrap();
            fs::rename(&kept, &made).unwrap();
            swapped = Some(made);
            tmp.open_created_dir(name)
        })
        .unwrap();
    let swapped = swapped.unwrap();
    assert_ne!(work.path(), swapped);
    assert_eq!(fs::read(swapped.join(BACKUP)).unwrap(), b"backup");
    drop(work);
    assert_eq!(fs::read(swapped.join(BACKUP)).unwrap(), b"backup");
}

/// A folder that cannot be made is reported with why it could not; only one
/// that is there already is checked to be a real folder.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_made_reports_why() {
    if nix::unistd::Uid::effective().is_root() {
        return;
    }
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-cannot-make");
    let mode = mora_test_support::ModeGuard::set(root.path(), 0o555);
    let made = make_directory(root.path(), "target");
    drop(mode);
    let Err(BuildError::Write { path, source }) = made else {
        panic!("a folder in a read-only folder should not be made: {made:?}");
    };
    assert_eq!(path, root.join("target"));
    assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
}

/// The build's own folders are made each inside the handle of the one above:
/// a `target/mora` swapped for a link after it was made does not move where
/// `tmp` and `locks` are made, so nothing is made outside the project.
#[cfg(unix)]
#[test]
fn folders_made_after_a_swap_go_into_the_held_folder_not_through_the_link() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-held-making");
    let outside =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-held-outside");
    let project = Directory::root(&root).unwrap();
    let target = held_folder(&project, "target", &root.join("target"), false).unwrap();
    let mora = held_folder(&target, "mora", &root.join("target/mora"), false).unwrap();
    swap_for_link(&root.join("target/mora"), &outside);
    held_folder(&mora, "tmp", &root.join("target/mora/tmp"), true).unwrap();
    held_folder(&mora, "locks", &root.join("target/mora/locks"), false).unwrap();
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    assert!(root.join("target/mora.moved/tmp").is_dir());
    assert!(root.join("target/mora.moved/locks").is_dir());
}

/// An existing folder is opened, never through a link, and a file in its
/// place is refused.
#[cfg(unix)]
#[test]
fn a_held_folder_that_exists_is_opened_and_a_link_or_file_refused() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-held-existing");
    fs::create_dir(root.join("there")).unwrap();
    fs::write(root.join("there/kept"), b"kept").unwrap();
    fs::write(root.join("file"), b"").unwrap();
    std::os::unix::fs::symlink(root.join("there"), root.join("link")).unwrap();
    let project = Directory::root(&root).unwrap();
    let there = held_folder(&project, "there", &root.join("there"), false).unwrap();
    assert_eq!(there.entries().unwrap().count(), 1);
    for name in ["link", "file"] {
        let Err(BuildError::Write { path, source }) =
            held_folder(&project, name, &root.join(name), false)
        else {
            panic!("{name} should be refused");
        };
        assert_eq!(path, root.join(name));
        assert_eq!(source.kind(), io::ErrorKind::InvalidInput, "{name}");
    }
}

/// A held folder that cannot be made, in a folder the user may not write, is
/// reported with why the making failed, not with what opening it then says.
#[cfg(unix)]
#[test]
fn a_held_folder_that_cannot_be_made_reports_why() {
    if nix::unistd::Uid::effective().is_root() {
        return;
    }
    let root =
        mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-held-unwritable");
    let project = Directory::root(&root).unwrap();
    let mode = mora_test_support::ModeGuard::set(root.path(), 0o555);
    let made = held_folder(&project, "target", &root.join("target"), false);
    drop(mode);
    let Err(BuildError::Write { path, source }) = made else {
        panic!("a folder in a read-only folder should not be made");
    };
    assert_eq!(path, root.join("target"));
    assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
}

/// The sidecars of a build with debug information on macOS (§17.3).
const BOTH: [Artifact; 2] = [Artifact::Object, Artifact::Debug];

/// Writes the artifacts of a build tagged `tag` into `folder`: the
/// executable `app`, the object `app.o` and the debug folder `app.dSYM`.
fn write_artifacts(folder: &Path, tag: &str) {
    fs::write(folder.join("app"), format!("{tag} executable")).unwrap();
    fs::write(folder.join("app.o"), format!("{tag} object")).unwrap();
    fs::create_dir(folder.join("app.dSYM")).unwrap();
    fs::write(folder.join("app.dSYM/info"), format!("{tag} debug")).unwrap();
}

/// The output folder holds the artifacts of an earlier build and the work
/// folder holds those of this one.
fn replacing(name: &str) -> (mora_test_support::Scratch, BuildFolders, WorkFolder) {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), name);
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    write_artifacts(&folders.output, "old");
    let work = folders.work_folder().unwrap();
    write_artifacts(work.path(), "new");
    (root, folders, work)
}

/// The listing of the artifacts [`write_artifacts`] writes with `tag`.
fn written(tag: &str) -> Vec<String> {
    let mut lines = vec![
        format!("app: {tag} executable"),
        "app.dSYM: <folder>".to_owned(),
        format!(
            "{}: {tag} debug",
            Path::new("app.dSYM").join("info").display()
        ),
        format!("app.o: {tag} object"),
    ];
    lines.sort();
    lines
}

/// Every entry under `folder`, as `relative path: what it holds`, sorted:
/// a file's text, `<folder>`, or `-> target` for a link.
fn listing(folder: &Path) -> Vec<String> {
    fn walk(base: &Path, folder: &Path, lines: &mut Vec<String>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(base).unwrap().display().to_string();
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.is_symlink() {
                lines.push(format!(
                    "{relative}: -> {}",
                    fs::read_link(&path).unwrap().display()
                ));
            } else if metadata.is_dir() {
                lines.push(format!("{relative}: <folder>"));
                walk(base, &path, lines);
            } else {
                lines.push(format!(
                    "{relative}: {}",
                    fs::read_to_string(&path).unwrap()
                ));
            }
        }
    }
    let mut lines = Vec::new();
    walk(folder, folder, &mut lines);
    lines.sort();
    lines
}

/// What a [`Scripted`] disk was asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Rename(PathBuf, PathBuf),
    Remove(PathBuf),
}

/// What decides which calls a [`Scripted`] disk refuses.
type Refuse<'a> = Box<dyn FnMut(usize, &Call) -> bool + 'a>;

/// A disk that does what is asked on the real one, records each call, and
/// refuses those `refuse` names, with the call's number from 0 and the call.
struct Scripted<'a> {
    calls: Vec<Call>,
    refuse: Refuse<'a>,
    /// Whether a folder is swapped for another just before its removal.
    swap: bool,
}

impl<'a> Scripted<'a> {
    fn new(refuse: impl FnMut(usize, &Call) -> bool + 'a) -> Self {
        Self {
            calls: Vec::new(),
            refuse: Box::new(refuse),
            swap: false,
        }
    }

    fn record(&mut self, call: Call) -> io::Result<()> {
        let refused = (self.refuse)(self.calls.len(), &call);
        self.calls.push(call);
        if refused {
            Err(io::Error::other("refused by the test"))
        } else {
            Ok(())
        }
    }
}

impl Disk for Scripted<'_> {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        self.record(Call::Rename(from.to_owned(), to.to_owned()))?;
        Real.rename(from, to)
    }

    fn remove(&mut self, removal: Removal<'_>) -> io::Result<()> {
        self.record(Call::Remove(removal.path().to_owned()))?;
        if self.swap {
            Swapping.remove_swapped(removal)
        } else {
            Real.remove(removal)
        }
    }
}

/// A disk that, before it removes a folder, renames that folder away and puts
/// another in its name, holding `swapped`: what someone else could do between
/// the publish's move and its removal.
struct Swapping;

impl Swapping {
    fn remove_swapped(&mut self, removal: Removal<'_>) -> io::Result<()> {
        let path = removal.path();
        if matches!(removal, Removal::Folder { .. }) {
            let mut moved = path.as_os_str().to_owned();
            moved.push(".moved");
            fs::rename(path, moved)?;
            fs::create_dir(path)?;
            fs::write(path.join("swapped"), "someone else's")?;
        }
        Real.remove(removal)
    }
}

/// A folder renamed into the place of a sidecar this build installed, between
/// the move and the undo's removal, is left with an error, not removed.
#[test]
fn an_undo_leaves_a_folder_swapped_into_an_installed_sidecars_place() {
    let (_root, folders, mut work) = replacing("build-folders-swapped-installed");
    // The executable cannot be installed, so the debug folder is undone.
    let mut refuse_app =
        Scripted::new(|_, call| matches!(call, Call::Rename(_, to) if file_name(to) == "app"));
    refuse_app.swap = true;
    let error = install_on(&mut refuse_app, &folders, &mut work, &BOTH).unwrap_err();
    assert!(matches!(error, BuildError::Restore { .. }), "{error}");
    assert_eq!(
        fs::read_to_string(folders.output.join("app.dSYM/swapped")).unwrap(),
        "someone else's"
    );
}

/// A disk that, once the executable is installed, swaps the work folder for
/// a new one in its name: what someone else could do while the backups wait.
struct SwapsWork(PathBuf);

impl Disk for SwapsWork {
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        Real.rename(from, to)?;
        if file_name(to) == "app" {
            let moved = fs::rename(&self.0, self.0.with_extension("moved"));
            #[cfg(windows)]
            assert_eq!(
                moved.unwrap_err().raw_os_error(),
                Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32)
            );
            #[cfg(unix)]
            {
                moved?;
                fs::create_dir(&self.0)?;
            }
        }
        Ok(())
    }

    fn remove(&mut self, removal: Removal<'_>) -> io::Result<()> {
        Real.remove(removal)
    }
}

/// A work folder renamed away, with another folder made at its name, is not
/// opened in its place. Unix only: on Windows the build holds the work
/// folder open, so it cannot be renamed away (see
/// `publication_handles_an_attempt_to_move_the_work_folder_after_installation`).
#[cfg(unix)]
#[test]
fn a_work_folder_renamed_away_is_not_opened_in_its_place() {
    let (_root, _folders, work) = replacing("build-folders-open-renamed-work");
    assert!(work.open().is_ok());
    let path = work.path().to_owned();
    fs::rename(&path, path.with_extension("moved")).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(
        work.open().unwrap_err().to_string(),
        "the name no longer refers to the folder that was checked"
    );
}

/// Windows pins the work folder during the move. On Unix the swap succeeds
/// and the backup stays with the moved folder.
#[test]
fn publication_handles_an_attempt_to_move_the_work_folder_after_installation() {
    let (_root, folders, mut work) = replacing("build-folders-swapped-work");
    let swapped = work.path().to_owned();
    let mut disk = SwapsWork(swapped.clone());
    install_on(&mut disk, &folders, &mut work, &BOTH).unwrap();
    let moved = swapped.with_extension("moved");
    assert_eq!(
        fs::read(folders.output.join("app")).unwrap(),
        b"new executable"
    );
    #[cfg(windows)]
    assert!(!moved.exists());
    #[cfg(unix)]
    {
        assert_eq!(
            fs::read_to_string(moved.join(BACKUP).join("app.dSYM/info")).unwrap(),
            "old debug"
        );
        assert_eq!(fs::read_dir(&swapped).unwrap().count(), 0);
    }
}

/// A folder renamed into the place of a backup, between the move and the
/// removal of the backups, is left where it is.
#[test]
fn a_backup_swapped_for_another_folder_is_left() {
    let (_root, folders, mut work) = replacing("build-folders-swapped-backup");
    let mut disk = Scripted::new(|_, _| false);
    disk.swap = true;
    install_on(&mut disk, &folders, &mut work, &BOTH).unwrap();
    assert_eq!(
        fs::read_to_string(work.path().join(BACKUP).join("app.dSYM/swapped")).unwrap(),
        "someone else's"
    );
}

/// `install_through` of the build in `work` with `sidecars`, on `disk`.
fn install_on(
    disk: &mut dyn Disk,
    folders: &BuildFolders,
    work: &mut WorkFolder,
    sidecars: &[Artifact],
) -> Result<(), BuildError> {
    let source = work.path().join("app");
    let output = folders.output.join("app");
    folders.install_through(
        disk,
        work,
        "app",
        &Sidecars::new(sidecars.iter().copied()),
        &source,
        &output,
    )
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

#[test]
fn sidecars_are_installed_in_order_and_the_executable_last() {
    let (_root, folders, mut work) = replacing("build-folders-sidecar-order");
    let mut disk = Scripted::new(|_, _| false);
    install_on(&mut disk, &folders, &mut work, &BOTH).unwrap();
    let previous = work.path().join(BACKUP);
    let moves: Vec<(String, String)> = disk
        .calls
        .iter()
        .filter_map(|call| match call {
            Call::Rename(from, to) => Some((
                if from.starts_with(work.path()) {
                    "work"
                } else {
                    "output"
                }
                .to_owned(),
                format!(
                    "{}{}",
                    if to.starts_with(&previous) {
                        "previous/"
                    } else {
                        ""
                    },
                    file_name(to)
                ),
            )),
            Call::Remove(_) => None,
        })
        .collect();
    let expected = [
        ("output", "previous/app.o"),
        ("work", "app.o"),
        ("output", "previous/app.dSYM"),
        ("work", "app.dSYM"),
        ("work", "app"),
    ];
    assert_eq!(
        moves,
        expected.map(|(from, to)| (from.to_owned(), to.to_owned()))
    );
    assert_eq!(listing(&folders.output), written("new"));
}

#[test]
fn a_replaced_sidecar_leaves_no_backup_and_a_publish_that_replaces_nothing_makes_none() {
    let root = mora_test_support::Scratch::in_temp("build-folders-sidecar-backup");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    for replaced in [false, true] {
        if replaced {
            write_artifacts(&folders.output, "old");
        }
        let work = folders.work_folder().unwrap();
        let folder = work.path().to_owned();
        write_artifacts(&folder, "new");
        // The build stays alive, as `mora run` holds it while the program runs.
        let build = folders
            .publish_for_run(work, "app", ObjectFormat::Elf, Sidecars::new(BOTH))
            .unwrap();
        assert!(!folder.join(BACKUP).exists(), "replaced: {replaced}");
        assert_eq!(
            fs::read_to_string(folders.output.join("app.dSYM/info")).unwrap(),
            "new debug"
        );
        drop(build);
        fs::remove_dir_all(folders.output.join("app.dSYM")).unwrap();
    }
}

#[test]
fn a_failure_at_any_move_puts_the_old_artifacts_back_in_reverse_order() {
    // Five renames: each sidecar is moved aside and then installed, and the
    // executable goes last.
    for failing in 0..5 {
        let (_root, folders, mut work) = replacing("build-folders-failure-at-each-move");
        let before = listing(&folders.output);
        let mut disk =
            Scripted::new(|number, call| number == failing && matches!(call, Call::Rename(..)));
        let error = install_on(&mut disk, &folders, &mut work, &BOTH).unwrap_err();
        assert!(
            error.to_string().contains("refused by the test"),
            "{failing}: {error}"
        );
        assert_eq!(listing(&folders.output), before, "failing call {failing}");
        assert!(!work.path().join(BACKUP).exists(), "failing call {failing}");
        assert!(work.cleanup, "failing call {failing}");
    }
}

#[test]
fn the_undo_runs_the_installs_backwards() {
    let (_root, folders, mut work) = replacing("build-folders-undo-order");
    let mut disk =
        Scripted::new(|_, call| matches!(call, Call::Rename(_, to) if file_name(to) == "app"));
    install_on(&mut disk, &folders, &mut work, &BOTH).unwrap_err();
    let after_the_failure: Vec<String> = disk.calls[5..]
        .iter()
        .map(|call| match call {
            Call::Rename(_, to) => format!("restore {}", file_name(to)),
            Call::Remove(path) => format!("remove {}", file_name(path)),
        })
        .collect();
    assert_eq!(
        after_the_failure,
        [
            "remove app.dSYM",
            "restore app.dSYM",
            "remove app.o",
            "restore app.o"
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_file_in_place_of_the_output_folder_refuses_the_publish_before_any_move() {
    let (root, folders, mut work) = replacing("build-folders-file-at-output");
    let previous = root.join("previous-output");
    fs::rename(&folders.output, &previous).unwrap();
    fs::write(&folders.output, b"keep").unwrap();
    let mut disk = Scripted::new(|_, _| false);
    let error = install_on(&mut disk, &folders, &mut work, &[Artifact::Object]).unwrap_err();
    let BuildError::Write { path, source } = error else {
        panic!("{error}");
    };
    assert_eq!(path, folders.output.join("app.o"));
    assert_eq!(source.kind(), io::ErrorKind::NotADirectory);
    assert!(disk.calls.is_empty(), "{:?}", disk.calls);
    assert_eq!(fs::read(&folders.output).unwrap(), b"keep");
    assert_eq!(listing(&previous), written("old"));
}

#[cfg(unix)]
#[test]
fn a_missing_work_folder_reports_the_file_that_could_not_be_published() {
    let root = mora_test_support::Scratch::in_temp("build-folders-missing-work");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let mut work = folders.work_folder().unwrap();
    write_artifacts(work.path(), "new");
    let moved = root.join("moved-work");
    fs::rename(work.path(), &moved).unwrap();
    let mut disk = Scripted::new(|_, _| false);
    let error = install_on(&mut disk, &folders, &mut work, &[Artifact::Object]).unwrap_err();
    let BuildError::Write { path, source } = error else {
        panic!("{error}");
    };
    let output = folders.output.join("app.o");
    assert_eq!(path, output);
    assert_eq!(source.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        disk.calls,
        [Call::Rename(work.path().join("app.o"), output)]
    );
    assert_eq!(fs::read(moved.join("app.o")).unwrap(), b"new object");
    assert!(!folders.output.join("app").exists());
}

#[test]
fn a_wrong_kind_in_a_sidecars_place_is_refused_before_any_move() {
    for (name, make, sidecars, message) in [
        (
            "object-folder",
            "app.o folder",
            [Artifact::Object, Artifact::Debug],
            "expected an artifact file",
        ),
        (
            "debug-file",
            "app.dSYM file",
            [Artifact::Object, Artifact::Debug],
            "expected an artifact folder",
        ),
        (
            "debug-first",
            "app.o folder",
            [Artifact::Debug, Artifact::Object],
            "expected an artifact file",
        ),
    ] {
        let (_root, folders, mut work) = replacing(&format!("build-folders-wrong-kind-{name}"));
        let (wrong, kind) = make.split_once(' ').unwrap();
        let wrong = folders.output.join(wrong);
        if wrong.is_dir() {
            fs::remove_dir_all(&wrong).unwrap();
        } else {
            fs::remove_file(&wrong).unwrap();
        }
        if kind == "folder" {
            fs::create_dir(&wrong).unwrap();
        } else {
            fs::write(&wrong, "not a folder").unwrap();
        }
        let before = listing(&folders.output);
        let mut disk = Scripted::new(|_, _| false);
        let error = install_on(&mut disk, &folders, &mut work, &sidecars).unwrap_err();
        assert!(error.to_string().contains(message), "{name}: {error}");
        assert!(disk.calls.is_empty(), "{name}: {:?}", disk.calls);
        assert_eq!(listing(&folders.output), before, "{name}");
        assert!(!work.path().join(BACKUP).exists(), "{name}");
    }
}

#[test]
fn two_failed_undos_go_on_past_the_first_and_keep_both_backups() {
    let (root, folders, mut work) = replacing("build-folders-two-failed-undos");
    // The executable cannot be installed, and no backup can go back.
    let mut disk = Scripted::new(|_, call| match call {
        Call::Rename(from, to) => {
            file_name(to) == "app" || from.components().any(|part| part.as_os_str() == BACKUP)
        }
        Call::Remove(_) => false,
    });
    let error = install_on(&mut disk, &folders, &mut work, &BOTH).unwrap_err();
    let previous = work.path().join(BACKUP);
    let BuildError::Restore {
        artifact,
        backup,
        also,
        ..
    } = &error
    else {
        panic!("{error}");
    };
    // The first in the order of the undo is the last one installed.
    assert_eq!(artifact, &folders.output.join("app.dSYM"));
    assert_eq!(backup.as_deref(), Some(previous.join("app.dSYM").as_path()));
    assert_eq!(also.len(), 1);
    assert_eq!(also[0].artifact, folders.output.join("app.o"));
    assert_eq!(
        also[0].backup.as_deref(),
        Some(previous.join("app.o").as_path())
    );
    let message = error.to_string();
    assert!(message.contains("previous artifact is at"), "{message}");
    assert!(message.contains("\nnote: cannot restore"), "{message}");
    assert!(message.contains("app.o"), "{message}");

    // Both backups stay, and the folder with them.
    assert!(!work.cleanup);
    let kept = work.path().to_owned();
    drop(work);
    assert_eq!(
        fs::read_to_string(previous.join("app.o")).unwrap(),
        "old object"
    );
    assert_eq!(
        fs::read_to_string(previous.join("app.dSYM/info")).unwrap(),
        "old debug"
    );
    let next = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert_eq!(next.kept_backups(), Some([kept].as_slice()));
}

#[test]
fn when_only_the_removal_of_a_new_sidecar_fails_the_folder_is_cleaned_as_usual() {
    let (_root, folders, mut work) = replacing("build-folders-failed-removal");
    // `app.dSYM` is new, so it has no backup to put back.
    fs::remove_dir_all(folders.output.join("app.dSYM")).unwrap();
    let mut disk = Scripted::new(|_, call| match call {
        Call::Rename(_, to) => file_name(to) == "app",
        Call::Remove(path) => file_name(path) == "app.dSYM",
    });
    let error = install_on(&mut disk, &folders, &mut work, &BOTH).unwrap_err();
    let BuildError::Restore {
        artifact,
        backup,
        also,
        ..
    } = &error
    else {
        panic!("{error}");
    };
    assert_eq!(artifact, &folders.output.join("app.dSYM"));
    assert_eq!(*backup, None);
    assert!(also.is_empty());
    assert_eq!(
        fs::read_to_string(folders.output.join("app.o")).unwrap(),
        "old object"
    );
    assert!(!work.path().join(BACKUP).exists());
    assert!(work.cleanup);
    let folder = work.path().to_owned();
    drop(work);
    assert!(!folder.exists());
}

#[test]
fn a_failed_removal_of_the_backups_leaves_them_to_the_drop() {
    let (_root, folders, mut work) = replacing("build-folders-failed-backup-removal");
    let mut disk = Scripted::new(|_, call| matches!(call, Call::Remove(_)));
    install_on(&mut disk, &folders, &mut work, &BOTH).unwrap();
    let previous = work.path().join(BACKUP);
    assert!(previous.join("app.o").exists());
    assert!(previous.join("app.dSYM").is_dir());
    assert!(work.cleanup);
    let folder = work.path().to_owned();
    drop(work);
    assert!(!folder.exists());
}

#[test]
fn a_stale_debug_folder_goes_with_a_publish_that_writes_none_and_comes_back_on_failure() {
    for fails in [false, true] {
        let (_root, folders, mut work) = replacing("build-folders-stale-debug");
        let stale = folders.output.join("app.dSYM");
        let mut disk = Scripted::new(|_, call| {
            fails && matches!(call, Call::Rename(_, to) if file_name(to) == "app")
        });
        let result = install_on(&mut disk, &folders, &mut work, &[Artifact::Object]);
        assert_eq!(result.is_err(), fails);
        assert_eq!(stale.join("info").exists(), fails, "fails: {fails}");
        if fails {
            assert_eq!(fs::read_to_string(stale.join("info")).unwrap(), "old debug");
            assert_eq!(
                fs::read_to_string(folders.output.join("app.o")).unwrap(),
                "old object"
            );
        }
        assert!(!work.path().join(BACKUP).exists(), "fails: {fails}");
    }
}

#[test]
fn a_file_in_place_of_a_stale_debug_folder_is_refused_before_any_move() {
    let (_root, folders, mut work) = replacing("build-folders-stale-debug-file");
    fs::remove_dir_all(folders.output.join("app.dSYM")).unwrap();
    fs::write(folders.output.join("app.dSYM"), "not a folder").unwrap();
    let before = listing(&folders.output);
    let mut disk = Scripted::new(|_, _| false);
    let error = install_on(&mut disk, &folders, &mut work, &[Artifact::Object]).unwrap_err();
    assert!(
        error.to_string().contains("expected an artifact folder"),
        "{error}"
    );
    assert!(disk.calls.is_empty());
    assert_eq!(listing(&folders.output), before);
}

#[cfg(unix)]
#[test]
fn a_link_in_a_sidecars_place_is_moved_and_never_followed() {
    let (root, folders, work) = replacing("build-folders-sidecar-links");
    let outside = root.join("outside");
    fs::create_dir_all(outside.join("debug")).unwrap();
    fs::write(outside.join("object"), "outside object").unwrap();
    fs::write(outside.join("debug/info"), "outside debug").unwrap();
    fs::remove_file(folders.output.join("app.o")).unwrap();
    fs::remove_dir_all(folders.output.join("app.dSYM")).unwrap();
    std::os::unix::fs::symlink(outside.join("object"), folders.output.join("app.o")).unwrap();
    std::os::unix::fs::symlink(outside.join("debug"), folders.output.join("app.dSYM")).unwrap();
    let outside_before = listing(&outside);
    folders
        .publish(work, "app", ObjectFormat::Elf, Sidecars::new(BOTH))
        .unwrap();
    assert_eq!(listing(&outside), outside_before);
    assert_eq!(listing(&folders.output), written("new"));
}

/// Set in the child process of the test below.
const KILLED_MARKER: &str = "MORA_BUILD_FOLDERS_TEST_KILLED_CHILD";

/// The project folder the child publishes in.
const KILLED_ROOT: &str = "MORA_BUILD_FOLDERS_TEST_KILLED_ROOT";

#[cfg(unix)]
#[test]
fn a_build_killed_after_it_published_leaves_no_kept_backup() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "build-folders-killed-build");
    let mut command = mora_test_support::child_test(
        "build_folders::tests::child_publishes_and_waits_to_be_killed",
        KILLED_MARKER,
    );
    let mut child = command
        .env(KILLED_ROOT, &*root)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(
        // The test binary starts the line with the test's name.
        lines.any(|line| line.unwrap().ends_with("published")),
        "the child did not report the publish"
    );
    child.kill().unwrap();
    child.wait().unwrap();

    assert_eq!(kept_under(&root), Vec::<PathBuf>::new());
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert_eq!(folders.kept_backups(), Some([].as_slice()));
    assert_eq!(fs::read_dir(&folders.temp).unwrap().count(), 0);
}

#[test]
#[ignore = "runs in a child process"]
fn child_publishes_and_waits_to_be_killed() {
    mora_test_support::only_in_child(KILLED_MARKER, || {
        let root = PathBuf::from(std::env::var_os(KILLED_ROOT).unwrap());
        let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
        write_artifacts(&folders.output, "old");
        let work = folders.work_folder().unwrap();
        write_artifacts(work.path(), "new");
        let _build = folders
            .publish_for_run(work, "app", ObjectFormat::Elf, Sidecars::new(BOTH))
            .unwrap();
        println!("published");
        std::thread::sleep(Duration::from_secs(60));
    });
}

#[test]
fn a_run_gets_a_copy_of_the_debug_folder_beside_its_copy_of_the_executable() {
    let (_root, folders, work) = replacing("build-folders-run-debug-copy");
    fs::create_dir(work.path().join("app.dSYM/nested")).unwrap();
    fs::write(work.path().join("app.dSYM/nested/more"), "more debug").unwrap();
    let build = folders
        .publish_for_run(
            work,
            "app",
            ObjectFormat::Elf,
            Sidecars::new([Artifact::Debug]),
        )
        .unwrap();
    let beside = build.executable().parent().unwrap().join("app.dSYM");
    assert_ne!(beside, folders.output.join("app.dSYM"));
    assert_eq!(listing(&beside), listing(&folders.output.join("app.dSYM")));
    assert_eq!(
        fs::read_to_string(beside.join("nested/more")).unwrap(),
        "more debug"
    );
}

#[cfg(unix)]
#[test]
fn a_run_refuses_a_link_file_or_fifo_in_place_of_the_debug_folder() {
    for kind in ["dir-link", "link", "file", "fifo"] {
        let root = mora_test_support::Scratch::in_temp(&format!("build-folders-debug-root-{kind}"));
        let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
        let mut work = folders.work_folder().unwrap();
        work.cleanup = false;
        let staged = work.path().join("app.dSYM");
        let run = work.path().join(".run");
        fs::write(work.path().join("app"), b"new executable").unwrap();
        match kind {
            "dir-link" => {
                let target = work.path().join("debug-fixture");
                fs::create_dir(&target).unwrap();
                fs::write(target.join("info"), b"fixture").unwrap();
                std::os::unix::fs::symlink(target, &staged).unwrap();
            }
            "link" => std::os::unix::fs::symlink(root.join("absent"), &staged).unwrap(),
            "file" => fs::write(&staged, b"regular file").unwrap(),
            _ => assert!(
                std::process::Command::new("mkfifo")
                    .arg(&staged)
                    .status()
                    .unwrap()
                    .success()
            ),
        }
        let error = folders
            .publish_for_run(
                work,
                "app",
                ObjectFormat::Elf,
                Sidecars::new([Artifact::Debug]),
            )
            .unwrap_err();
        let BuildError::Write { path, source } = error else {
            panic!("{kind}: {error}");
        };
        assert_eq!(path, staged, "{kind}");
        assert_eq!(
            source.kind(),
            io::ErrorKind::InvalidInput,
            "{kind}: {source}"
        );
        assert_eq!(listing(&run), ["app: new executable"], "{kind}");
        assert!(listing(&folders.output).is_empty(), "{kind}");
    }
}

/// Makes `levels` folders, one in the other, in the debug folder of `work`.
fn nest_debug_folders(work: &WorkFolder, levels: usize) {
    let mut nested = work.path().join("app.dSYM");
    for _ in 0..levels {
        nested.push("n");
    }
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("deepest"), "deep debug").unwrap();
}

/// A run's copy of the debug folder sits two levels below the work folder
/// (`.run/app.dSYM`), and the drop removes the work folder to 16 levels, so
/// a debug folder nested 14 folders deep is copied and the work folder goes.
#[test]
fn a_debug_folder_nested_to_the_bound_is_copied_and_the_work_folder_removed() {
    let (_root, folders, work) = replacing("build-folders-run-debug-deepest");
    nest_debug_folders(&work, 14);
    let work_path = work.path().to_owned();
    let build = folders
        .publish_for_run(
            work,
            "app",
            ObjectFormat::Elf,
            Sidecars::new([Artifact::Debug]),
        )
        .unwrap();
    let beside = build.executable().parent().unwrap().join("app.dSYM");
    assert!(beside.join("n/n/n/n/n/n/n/n/n/n/n/n/n/n/deepest").is_file());
    drop(build);
    assert!(!work_path.exists(), "{}", work_path.display());
}

/// One level deeper and the drop could not remove the copy, so the copy is
/// refused, and nothing is published or left in the work folder.
#[test]
fn a_debug_folder_nested_one_past_the_bound_refuses_the_copy_for_a_run() {
    let (_root, folders, work) = replacing("build-folders-run-debug-too-deep");
    nest_debug_folders(&work, 15);
    let work_path = work.path().to_owned();
    let before = listing(&folders.output);
    let error = folders
        .publish_for_run(
            work,
            "app",
            ObjectFormat::Elf,
            Sidecars::new([Artifact::Debug]),
        )
        .unwrap_err();
    assert!(error.to_string().contains("nests too deep"), "{error}");
    assert_eq!(listing(&folders.output), before);
    assert!(!work_path.exists(), "{}", work_path.display());
}

#[cfg(unix)]
#[test]
fn a_special_file_inside_the_debug_folder_refuses_the_copy_for_a_run() {
    let (_root, folders, work) = replacing("build-folders-run-debug-fifo");
    let status = std::process::Command::new("mkfifo")
        .arg(work.path().join("app.dSYM/pipe"))
        .status()
        .unwrap();
    assert!(status.success());
    let work_path = work.path().to_owned();
    let before = listing(&folders.output);
    let error = folders
        .publish_for_run(
            work,
            "app",
            ObjectFormat::Elf,
            Sidecars::new([Artifact::Debug]),
        )
        .unwrap_err();
    assert!(error.to_string().contains("special file"), "{error}");
    assert_eq!(listing(&folders.output), before);
    assert!(!work_path.exists(), "{}", work_path.display());
}

#[cfg(unix)]
#[test]
fn a_link_inside_the_debug_folder_refuses_the_copy_for_a_run() {
    let (root, folders, work) = replacing("build-folders-run-debug-link");
    std::os::unix::fs::symlink(root.join("outside"), work.path().join("app.dSYM/link")).unwrap();
    let before = listing(&folders.output);
    let error = folders
        .publish_for_run(
            work,
            "app",
            ObjectFormat::Elf,
            Sidecars::new([Artifact::Debug]),
        )
        .unwrap_err();
    assert!(error.to_string().contains("a link"), "{error}");
    assert_eq!(listing(&folders.output), before);
}
