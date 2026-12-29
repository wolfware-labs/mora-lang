//! Filesystem publication of checked standard library snapshots.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use mora_test_support::Scratch;

use super::envelope;
use crate::ProfileName;
use crate::build_folders::{BuildFolders, cache_directory};

fn directory(root: &std::path::Path, format: u32) -> std::path::PathBuf {
    root.join("target")
        .join("mora")
        .join("std-cache")
        .join(envelope::namespace(format).directory_component())
}

fn tmp(root: &std::path::Path) -> std::path::PathBuf {
    root.join("target").join("mora").join("tmp")
}

#[test]
fn snapshots_replace_entries_without_touching_other_namespaces_or_hard_links() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-publication");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    let dir = directory(&root, version);
    let old = directory(&root, version - 1);
    let newer = directory(&root, version + 1);
    for (dir, value) in [(&old, &b"old entry"[..]), (&newer, &b"newer entry"[..])] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("entry"), value).unwrap();
    }
    let sentinel = root.join("sentinel");
    fs::write(&sentinel, b"never changed").unwrap();
    let first = cache_directory(&root, envelope::namespace(version)).unwrap();
    assert!(first.read().unwrap().is_none());
    assert!(!dir.exists());
    first.publish(b"first snapshot").unwrap();
    assert_eq!(fs::read(dir.join("entry")).unwrap(), b"first snapshot");
    fs::remove_file(dir.join("entry")).unwrap();
    fs::hard_link(&sentinel, dir.join("entry")).unwrap();
    let next = cache_directory(&root, envelope::namespace(version)).unwrap();
    assert_eq!(next.read().unwrap().unwrap(), b"never changed");
    next.publish(b"another snapshot").unwrap();
    assert_eq!(fs::read(dir.join("entry")).unwrap(), b"another snapshot");
    assert_eq!(fs::read(sentinel).unwrap(), b"never changed");
    assert_eq!(fs::read(old.join("entry")).unwrap(), b"old entry");
    assert_eq!(fs::read(newer.join("entry")).unwrap(), b"newer entry");
}

#[cfg(unix)]
#[test]
fn renaming_a_pinned_parent_does_not_redirect_publication() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-parent");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    let dir = directory(&root, version);
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join("entry"), b"pinned").unwrap();
    let publishing = cache_directory(&root, envelope::namespace(version)).unwrap();
    assert_eq!(publishing.read().unwrap().unwrap(), b"pinned");
    let moved = root.join("moved");
    fs::rename(&dir, &moved).unwrap();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("entry"), b"untouched").unwrap();
    publishing.publish(b"updated").unwrap();
    assert_eq!(fs::read(moved.join("entry")).unwrap(), b"updated");
    assert_eq!(fs::read(dir.join("entry")).unwrap(), b"untouched");
}

/// A folder the build did not make at the namespace name, whether it was
/// there when the cache was opened or put there before the publication made
/// it (where making it meets a folder that is already there), is judged on
/// its handle before anything is written: one others can write is refused
/// with nothing made, and one that is the user's alone takes the entry and
/// keeps what it held.
#[test]
fn a_namespace_folder_the_build_did_not_make_is_judged_before_the_entry_goes_in() {
    let version = envelope::FORMAT_VERSION;
    for placed_after_open in [false, true] {
        for (mode, used) in [(0o777, false), (0o720, false), (0o700, true)] {
            let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-foreign-namespace");
            let root = scratch.path().canonicalize().unwrap();
            let dir = directory(&root, version);
            let place = || {
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("kept"), b"not ours").unwrap();
                fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
            };
            if !placed_after_open {
                place();
            }
            let cache = cache_directory(&root, envelope::namespace(version)).unwrap();
            if placed_after_open {
                place();
            }
            let case = format!("mode {mode:o}, placed after open: {placed_after_open}");
            let result = cache.publish(b"snapshot");
            assert_eq!(fs::read(dir.join("kept")).unwrap(), b"not ours", "{case}");
            if used {
                result.unwrap();
                assert_eq!(fs::read(dir.join("entry")).unwrap(), b"snapshot", "{case}");
                assert_eq!(fs::read_dir(tmp(&root)).unwrap().count(), 0, "{case}");
            } else {
                let Err(crate::fs::ReadProblem::Io(error)) = result else {
                    panic!("{case}: a folder others can write takes no entry");
                };
                assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied, "{case}");
                assert!(!dir.join("entry").exists(), "{case}");
                // Refused before a work folder was reserved for the entry.
                assert!(!tmp(&root).exists(), "{case}");
            }
        }
    }
}

#[test]
fn failed_publication_cleans_its_workspace_and_preserves_the_destination() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-publication-cleanup");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    let dir = directory(&root, version);
    let previous = dir.join("entry");
    fs::create_dir_all(&previous).unwrap();
    fs::write(previous.join("sentinel"), b"existing destination").unwrap();
    // Private, so the publication reaches its work folder and fails moving it.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let pending = cache_directory(&root, envelope::namespace(version)).unwrap();
    assert!(pending.read().is_err());
    assert!(pending.publish(b"replacement").is_err());
    assert_eq!(
        fs::read(previous.join("sentinel")).unwrap(),
        b"existing destination"
    );
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    assert_eq!(fs::read_dir(tmp(&root)).unwrap().count(), 0);
}

#[test]
fn a_publication_leaves_the_entry_alone_in_its_folder_and_no_work_behind() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-work-clean");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    cache_directory(&root, envelope::namespace(version))
        .unwrap()
        .publish(b"snapshot")
        .unwrap();
    let names: Vec<_> = fs::read_dir(directory(&root, version))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["entry"]);
    assert_eq!(fs::read_dir(tmp(&root)).unwrap().count(), 0);
}

#[test]
fn a_cache_work_folder_is_reserved_under_the_build_work_folder_and_swept_when_abandoned() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-work-swept");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    let cache = cache_directory(&root, envelope::namespace(version)).unwrap();
    let work = cache.reserve_work().unwrap();
    let path = tmp(&root).join(work.name());
    assert!(path.is_dir(), "{}", path.display());
    assert!(!root.join("target/mora/std-cache").exists());

    // A publication that still runs holds the folder's lock.
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert_eq!(folders.kept_backups(), Some(&[][..]));
    assert!(path.is_dir(), "a running publication was swept");

    // A killed one leaves the folder with its lock free.
    work.abandon();
    assert!(path.is_dir());
    BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    assert!(!path.exists(), "an abandoned cache work folder stayed");
}

/// The folder goes the way a build's work folder goes (§17.3): everything in
/// it is removed through its own handle, and a link in it is removed itself.
#[test]
fn a_dropped_cache_work_folder_is_removed_with_what_it_holds_and_no_link_is_followed() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-work-drop");
    let root = scratch.path().canonicalize().unwrap();
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("mine"), b"mine").unwrap();
    let cache = cache_directory(&root, envelope::namespace(envelope::FORMAT_VERSION)).unwrap();
    let work = cache.reserve_work().unwrap();
    let path = tmp(&root).join(work.name());
    std::os::unix::fs::symlink(&outside, path.join("link")).unwrap();
    fs::write(path.join("stray"), b"left by another process").unwrap();

    drop(work);

    assert!(!path.exists(), "the work folder stayed");
    assert_eq!(fs::read(outside.join("mine")).unwrap(), b"mine");
}

/// The drop removes the folder the reservation made and no folder that holds
/// anything: one renamed into its name before the drop, holding a file, as
/// another process may do in a `tmp` the group can write, is left with what
/// it holds (§17.3, which states the Unix limit for an empty folder).
#[test]
fn a_folder_renamed_into_a_cache_work_folders_name_survives_its_drop() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-work-swapped");
    let root = scratch.path().canonicalize().unwrap();
    let cache = cache_directory(&root, envelope::namespace(envelope::FORMAT_VERSION)).unwrap();
    let work = cache.reserve_work().unwrap();
    let path = tmp(&root).join(work.name());
    let moved = root.join("moved-away");
    fs::rename(&path, &moved).unwrap();
    let other = root.join("someone-elses");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("kept"), b"not the cache's").unwrap();
    fs::rename(&other, &path).unwrap();

    drop(work);

    assert_eq!(fs::read(path.join("kept")).unwrap(), b"not the cache's");
    assert!(
        moved.is_dir(),
        "the reservation's own folder, moved away, is not chased"
    );
}

/// As the build's own `target/mora/tmp` is held: a folder its owner cannot
/// read is one the owner can still make work folders in, on Linux.
#[cfg(target_os = "linux")]
#[test]
fn a_cache_work_folder_is_reserved_in_a_work_folder_that_cannot_be_read() {
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-work-unread");
    let root = scratch.path().canonicalize().unwrap();
    fs::create_dir_all(tmp(&root)).unwrap();
    let _mode = mora_test_support::ModeGuard::set(tmp(&root), 0o300);
    let cache = cache_directory(&root, envelope::namespace(envelope::FORMAT_VERSION)).unwrap();

    let work = cache.reserve_work().unwrap();
    let path = tmp(&root).join(work.name());
    assert!(path.is_dir(), "{}", path.display());
    drop(work);
    assert!(!path.exists(), "the work folder stayed");
}

#[test]
fn a_link_or_file_where_the_build_work_folder_belongs_refuses_publication() {
    let version = envelope::FORMAT_VERSION;
    for linked in [true, false] {
        let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-work-linked");
        let root = scratch.path().canonicalize().unwrap();
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::create_dir_all(root.join("target/mora")).unwrap();
        if linked {
            std::os::unix::fs::symlink(&elsewhere, tmp(&root)).unwrap();
        } else {
            fs::write(tmp(&root), b"not a folder").unwrap();
        }
        let cache = cache_directory(&root, envelope::namespace(version)).unwrap();
        assert!(cache.publish(b"snapshot").is_err(), "linked: {linked}");
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert!(!directory(&root, version).join("entry").exists());
    }
}

#[test]
fn an_entry_over_its_bound_is_refused_before_any_folder_is_made() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-entry-bound");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    let cache = cache_directory(&root, envelope::namespace(version)).unwrap();
    let Err(crate::fs::ReadProblem::Refused(crate::fs::Refusal::TooLong(length))) =
        cache.publish(&vec![0; envelope::MAX_ENTRY + 1])
    else {
        panic!("an entry over the bound should be refused");
    };
    assert_eq!(length, envelope::MAX_ENTRY as u64 + 1);
    assert!(!root.join("target").exists());
}

#[test]
fn an_entry_of_exactly_its_bound_is_published_and_read_back() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-entry-at-bound");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    let cache = cache_directory(&root, envelope::namespace(version)).unwrap();
    cache.publish(&vec![1; envelope::MAX_ENTRY]).unwrap();
    let stored = fs::metadata(directory(&root, version).join("entry")).unwrap();
    assert_eq!(stored.len(), 67_108_864);
    let again = cache_directory(&root, envelope::namespace(version)).unwrap();
    assert_eq!(again.read().unwrap().unwrap().len(), 67_108_864);
}

#[test]
fn a_cache_folder_with_no_entry_in_it_reads_as_no_entry() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-no-entry");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    let dir = directory(&root, version);
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let cache = cache_directory(&root, envelope::namespace(version)).unwrap();
    assert!(cache.read().unwrap().is_none());
}

#[test]
fn a_link_or_file_where_the_cache_folder_belongs_is_refused_on_open() {
    let version = envelope::FORMAT_VERSION;
    for linked in [true, false] {
        let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-folder-linked");
        let root = scratch.path().canonicalize().unwrap();
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::create_dir_all(root.join("target/mora")).unwrap();
        let place = root.join("target/mora/std-cache");
        if linked {
            std::os::unix::fs::symlink(&elsewhere, &place).unwrap();
        } else {
            fs::write(&place, b"not a folder").unwrap();
        }
        assert!(
            cache_directory(&root, envelope::namespace(version)).is_err(),
            "linked: {linked}"
        );
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }
}

#[test]
fn a_cache_folder_that_cannot_be_opened_is_an_error_not_a_folder_to_make() {
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-folder-closed");
    let root = scratch.path().canonicalize().unwrap();
    let place = root.join("target/mora/std-cache");
    fs::create_dir_all(&place).unwrap();
    let _mode = mora_test_support::ModeGuard::set(&place, 0o000);
    let Err(crate::fs::ReadProblem::Io(error)) =
        cache_directory(&root, envelope::namespace(envelope::FORMAT_VERSION))
    else {
        panic!("a folder that cannot be opened is not one to make");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn folders_that_cannot_be_made_stop_the_publication_with_their_error() {
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-readonly-project");
    let root = scratch.path().canonicalize().unwrap();
    let _mode = mora_test_support::ModeGuard::set(&root, 0o500);
    let version = envelope::FORMAT_VERSION;
    let cache = cache_directory(&root, envelope::namespace(version)).unwrap();
    let Err(crate::fs::ReadProblem::Io(error)) = cache.publish(b"snapshot") else {
        panic!("a read-only project cannot take the cache folders");
    };
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(!root.join("target").exists());
}

/// Tells [`folder_modes_under_a_group_umask_in_child`] it runs in the child.
const UMASK_CHILD: &str = "MORA_CACHE_UMASK_CHILD";

/// Under umask 002 a build's work folder and its locks are open to the group,
/// as the build's other folders are, while the cache's own folders and the
/// key's are the user's alone whatever the umask.
#[test]
fn build_folders_follow_the_umask_and_cache_folders_stay_private() {
    mora_test_support::assert_child_passes(&mut mora_test_support::child_test(
        "cache::platform::storage_tests::folder_modes_under_a_group_umask_in_child",
        UMASK_CHILD,
    ));
}

#[test]
#[ignore = "runs in a child process"]
fn folder_modes_under_a_group_umask_in_child() {
    mora_test_support::only_in_child(UMASK_CHILD, || {
        use nix::sys::stat::{Mode, umask};

        // The child runs this test alone, so no other thread sees the umask.
        umask(Mode::from_bits_truncate(0o002));
        let mode =
            |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-umask");
        let root = scratch.path().canonicalize().unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();

        // A build's work folder and its lock.
        let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
        let work = folders.work_folder().unwrap();
        assert_eq!(mode(work.path()), 0o775, "build work folder");
        assert_eq!(mode(&work.path().join(".lock")), 0o664, "build work lock");
        assert_eq!(
            mode(&root.join("target/mora/locks/work.lock")),
            0o664,
            "setup lock"
        );
        drop(work);

        // The cache's folders, made by a publication in a fresh project.
        let fresh = root.join("fresh");
        fs::create_dir(&fresh).unwrap();
        let version = envelope::FORMAT_VERSION;
        let cache = cache_directory(&fresh, envelope::namespace(version)).unwrap();
        let work = cache.reserve_work().unwrap();
        assert_eq!(
            mode(&tmp(&fresh).join(work.name())),
            0o700,
            "cache work folder"
        );
        assert_eq!(mode(&tmp(&fresh)), 0o775, "a tmp the cache made");
        drop(work);
        cache_directory(&fresh, envelope::namespace(version))
            .unwrap()
            .publish(b"snapshot")
            .unwrap();
        assert_eq!(mode(&fresh.join("target/mora")), 0o775, "target/mora");
        assert_eq!(
            mode(&fresh.join("target/mora/std-cache")),
            0o700,
            "std-cache"
        );
        assert_eq!(mode(&directory(&fresh, version)), 0o700, "namespace");

        // The key's folders.
        let base = root.join("home");
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        let project = crate::fs::Directory::cache_root(&fresh).unwrap();
        super::key::cache_key(&super::key::KeyLocation::at(&base), &project).unwrap();
        assert_eq!(mode(&base.join("mora")), 0o700, "key folder");
        assert_eq!(mode(&base.join("mora/cache-key")), 0o600, "key");
    });
}
