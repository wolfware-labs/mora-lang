//! Publication through a held standard library cache folder.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use mora_test_support::Scratch;

use super::super::{CacheContext, ProducerId};
use super::{EntryFolder, entropy, entry_name, temporary_name};
use crate::cache::MAX_ENTRY;
use crate::fs::{Directory, ReadProblem, Refusal, counter_name};

struct Fixture {
    _scratch: Scratch,
    root: PathBuf,
    base: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let name = counter_name("mora-cache-publication-", "");
        let scratch = Scratch::in_temp(name.to_str().unwrap());
        let path = scratch.path().canonicalize().unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let root = path.join("app");
        let base = path.join("cache");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            _scratch: scratch,
            root,
            base,
        }
    }

    fn open(&self, id: u8) -> io::Result<EntryFolder> {
        EntryFolder::open(
            &self.root,
            &CacheContext::fixture([id; 32], self.base.clone()),
        )
    }

    fn folder(&self) -> PathBuf {
        self.base.join("mora/std")
    }

    fn entry(&self) -> PathBuf {
        self.folder().join(entry_name(ProducerId([1; 32])))
    }
}

#[test]
fn evict_keeps_the_published_entry_and_the_seven_latest_others() {
    use std::time::{Duration, UNIX_EPOCH};

    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let published = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let place = |name: &str, modified| {
        let path = f.folder().join(name);
        fs::File::create(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        path
    };
    let entry = |id| entry_name(ProducerId([id; 32]));
    let times = [10, 90, 20, 30, 80, 40, 50, 70, 60, 160];
    for (id, seconds) in (2..).zip(times) {
        place(
            &entry(id),
            published - Duration::from_secs(100) + Duration::from_secs(seconds),
        );
    }
    let old = place(
        &format!("tmp-{}", "a".repeat(32)),
        published - Duration::from_secs(7200),
    );
    let young = place(
        &format!("tmp-{}", "b".repeat(32)),
        published - Duration::from_secs(60),
    );
    let hour = place(
        &format!("tmp-{}", "c".repeat(32)),
        published - Duration::from_secs(3600),
    );
    let other = [
        "other".to_owned(),
        "A".repeat(64),
        "d".repeat(63),
        "g".repeat(64),
        format!("tmp-{}", "a".repeat(31)),
        format!("tmp-{}", "z".repeat(32)),
    ]
    .map(|name| place(&name, UNIX_EPOCH));
    let folder = f.folder().join(entry(12));
    fs::create_dir(&folder).unwrap();
    let link = f.folder().join(entry(13));
    symlink(&other[0], &link).unwrap();

    cache
        .publish_with(b"snapshot", entropy, |file, bytes| {
            file.write_all(bytes)?;
            file.set_modified(published)
        })
        .unwrap();

    assert_eq!(fs::read(f.entry()).unwrap(), b"snapshot");
    for (id, seconds) in (2..).zip(times) {
        assert_eq!(f.folder().join(entry(id)).exists(), seconds >= 40, "{id}");
    }
    assert!(!old.exists());
    assert!(young.is_file());
    assert!(hour.is_file());
    assert!(folder.is_dir());
    assert!(link.is_symlink());
    assert!(other.iter().all(|path| path.is_file()));
}

#[test]
fn evict_leaves_a_temporary_name_in_uppercase_hex() {
    use std::time::UNIX_EPOCH;

    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let name = temporary_name(|bytes| {
        bytes.fill(0xaa);
        Ok(())
    })
    .unwrap();
    assert_eq!(name, format!("tmp-{}", "a".repeat(32)));
    let uppercase = f.folder().join(name.replace('a', "A"));
    fs::File::create(&uppercase)
        .unwrap()
        .set_modified(UNIX_EPOCH)
        .unwrap();
    cache.publish(b"snapshot").unwrap();
    assert!(uppercase.is_file());
}

#[test]
fn evict_keeps_an_older_publication_and_breaks_ties_by_name() {
    use std::time::{Duration, UNIX_EPOCH};

    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let entry = |id| f.folder().join(entry_name(ProducerId([id; 32])));
    cache.publish(b"first").unwrap();
    fs::File::open(f.entry())
        .unwrap()
        .set_modified(UNIX_EPOCH)
        .unwrap();
    for id in (2..=10).rev() {
        fs::File::create(entry(id))
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(60))
            .unwrap();
    }
    cache.evict();
    assert_eq!(fs::read(f.entry()).unwrap(), b"first");
    for id in 2..=10 {
        assert_eq!(entry(id).exists(), id <= 8, "{id}");
    }
}

fn plant_old_files(f: &Fixture) -> (Vec<PathBuf>, PathBuf) {
    let entries: Vec<_> = (2..=10)
        .map(|id| f.folder().join(entry_name(ProducerId([id; 32]))))
        .collect();
    let temporary = f.folder().join(format!("tmp-{}", "a".repeat(32)));
    for path in entries.iter().chain([&temporary]) {
        fs::File::create(path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
    }
    (entries, temporary)
}

#[test]
fn a_folder_that_cannot_be_listed_publishes_and_removes_nothing() {
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let (entries, temporary) = plant_old_files(&f);
    {
        let _mode = mora_test_support::ModeGuard::set(f.folder(), 0o300);
        cache.publish(b"snapshot").unwrap();
        assert!(entries.iter().all(|path| path.is_file()));
        assert!(temporary.is_file());
    }
    assert_eq!(fs::read_dir(f.folder()).unwrap().count(), 11);
    assert_eq!(fs::read(f.entry()).unwrap(), b"snapshot");
}

#[test]
fn evict_without_a_regular_publication_keeps_temporaries_and_limits_entries() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let (entries, temporary) = plant_old_files(&f);
    fs::create_dir(f.entry()).unwrap();
    cache.evict();
    assert!(f.entry().is_dir());
    assert!(temporary.is_file());
    for (index, path) in entries.iter().enumerate() {
        assert_eq!(path.exists(), index < 7, "{}", path.display());
    }
}

#[test]
fn evict_limits_the_listing_to_4096_names() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    for id in 0..4097 {
        fs::File::create(f.folder().join(format!("{id:064x}"))).unwrap();
    }
    cache.publish(b"kept").unwrap();
    assert_eq!(fs::read(f.entry()).unwrap(), b"kept");
    let count = fs::read_dir(f.folder()).unwrap().count();
    assert!((9..=10).contains(&count), "{count}");
}

mod removals {
    use std::ffi::OsString;

    use super::super::{Listed, TEMPORARY_AGE, removals};
    use super::{ProducerId, entry_name};
    use crate::fs::Kind;

    const PUBLISHED: i128 = TEMPORARY_AGE.as_nanos() as i128 + 1;

    fn entry(id: u8) -> String {
        entry_name(ProducerId([id; 32]))
    }

    fn regular(name: String, time: i128) -> Listed {
        Listed {
            name: name.into(),
            status: Some((Kind::Regular, time)),
        }
    }

    fn removed(status: Option<(Kind, i128)>, listed: &[Listed]) -> Vec<OsString> {
        let mut names = removals(&entry(0), status, listed);
        names.sort_unstable();
        names
    }

    #[test]
    fn keeps_the_published_entry_and_the_seven_newest_others() {
        let listed: Vec<_> = (0..12).map(|id| regular(entry(id), id.into())).collect();
        assert_eq!(
            removed(Some((Kind::Regular, 0)), &listed),
            [1, 2, 3, 4].map(entry).map(OsString::from)
        );
    }

    #[test]
    fn breaks_ties_by_name() {
        let listed: Vec<_> = (1..=9).rev().map(|id| regular(entry(id), 0)).collect();
        assert_eq!(
            removed(Some((Kind::Regular, 0)), &listed),
            [8, 9].map(entry).map(OsString::from)
        );
    }

    #[test]
    fn takes_a_temporary_only_past_the_age() {
        let at_age = format!("tmp-{}", "a".repeat(32));
        let older = format!("tmp-{}", "b".repeat(32));
        let listed = [regular(at_age, 1), regular(older.clone(), 0)];
        assert_eq!(
            removed(Some((Kind::Regular, PUBLISHED)), &listed),
            [OsString::from(older)]
        );
    }

    #[test]
    fn keeps_every_temporary_without_a_regular_publication() {
        let mut listed: Vec<_> = (1..=9).map(|id| regular(entry(id), 0)).collect();
        listed.extend([
            regular(format!("tmp-{}", "a".repeat(32)), 0),
            regular(format!("tmp-{}", "b".repeat(32)), -1),
        ]);
        for status in [None, Some((Kind::Directory, PUBLISHED))] {
            assert_eq!(
                removed(status, &listed),
                [8, 9].map(entry).map(OsString::from)
            );
        }
    }

    #[test]
    fn leaves_odd_names_and_unreadable_or_irregular_files() {
        let mut listed: Vec<_> = (1..=7).map(|id| regular(entry(id), 1)).collect();
        listed.extend([
            regular(format!("tmp-{}", "A".repeat(32)), 0),
            regular("a".repeat(63), 0),
            regular(format!("tmp-{}", "a".repeat(31)), 0),
            regular(entry(0), 0),
        ]);
        for (name, kind) in [
            (entry(8), Some(Kind::Directory)),
            (entry(9), Some(Kind::Other)),
            (format!("tmp-{}", "a".repeat(32)), Some(Kind::Directory)),
            (entry(10), None),
        ] {
            listed.push(Listed {
                name: name.into(),
                status: kind.map(|kind| (kind, 0)),
            });
        }
        assert!(removed(Some((Kind::Regular, PUBLISHED)), &listed).is_empty());
    }

    #[test]
    fn an_empty_listing_removes_nothing() {
        assert!(removed(Some((Kind::Regular, PUBLISHED)), &[]).is_empty());
    }
}

#[test]
fn publish_replaces_only_this_producers_name() {
    let f = Fixture::new();
    let first = f.open(1).unwrap();
    assert!(first.read().unwrap().is_none());
    let second = f.open(2).unwrap();
    second.publish(b"other").unwrap();
    first.publish(b"first").unwrap();
    let alias = f.base.join("hard-link");
    fs::hard_link(f.entry(), &alias).unwrap();
    first.publish(b"new").unwrap();
    assert_eq!(fs::read(alias).unwrap(), b"first");
    assert_eq!(first.read().unwrap().unwrap(), b"new");
    assert_eq!(second.read().unwrap().unwrap(), b"other");
    assert_eq!(fs::read_dir(f.folder()).unwrap().count(), 2);
    assert!(!f.root.join("target").exists());
}

#[test]
fn a_link_is_refused_then_replaced_without_writing_through_it() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let sentinel = f.root.join("original");
    fs::write(&sentinel, b"kept").unwrap();
    symlink(&sentinel, f.entry()).unwrap();
    assert!(matches!(
        cache.read(),
        Err(ReadProblem::Refused(Refusal::NonRegular))
    ));
    cache.publish(b"snapshot").unwrap();
    assert!(!f.entry().is_symlink());
    assert_eq!(fs::read(f.entry()).unwrap(), b"snapshot");
    assert_eq!(fs::read(sentinel).unwrap(), b"kept");
}

#[test]
fn a_folder_at_the_name_is_reported_and_left_in_place() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    fs::create_dir(f.entry()).unwrap();
    let sentinel = f.entry().join("sentinel");
    fs::write(&sentinel, b"kept").unwrap();
    assert!(matches!(
        cache.read(),
        Err(ReadProblem::Refused(Refusal::NonRegular))
    ));
    assert!(matches!(
        cache.publish(b"snapshot"),
        Err(ReadProblem::Io(_))
    ));
    assert_eq!(fs::read(sentinel).unwrap(), b"kept");
    assert_eq!(fs::read_dir(f.folder()).unwrap().count(), 1);
}

#[test]
fn the_entry_bound_is_inclusive_and_checked_before_writing() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let bytes = vec![1; MAX_ENTRY + 1];
    let result = cache.publish_with(
        &bytes,
        |_| panic!("requested a name"),
        |_, _| panic!("wrote bytes"),
    );
    assert!(matches!(
        result,
        Err(ReadProblem::Refused(Refusal::TooLong(67_108_865)))
    ));
    assert_eq!(fs::read_dir(f.folder()).unwrap().count(), 0);
    cache.publish(&bytes[..MAX_ENTRY]).unwrap();
    assert_eq!(fs::metadata(f.entry()).unwrap().len(), 67_108_864);
    assert_eq!(cache.read().unwrap().unwrap().len(), 67_108_864);
}

#[test]
fn partial_write_and_entropy_errors_leave_only_the_old_entry() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    cache.publish(b"old").unwrap();
    let result = cache.publish_with(b"replacement", entropy, |file, bytes| {
        file.write_all(&bytes[..4])?;
        Err(io::Error::other("temporary file write failed"))
    });
    assert!(result.is_err());
    assert_eq!(fs::read_dir(f.folder()).unwrap().count(), 1);
    let result = cache.publish_with(
        b"replacement",
        |_| Err(io::Error::other("entropy unavailable")),
        |_, _| panic!("wrote bytes"),
    );
    assert!(result.is_err());
    assert_eq!(fs::read_dir(f.folder()).unwrap().count(), 1);
    assert_eq!(cache.read().unwrap().unwrap(), b"old");
}

#[test]
fn collisions_stop_after_eight_attempts_and_preserve_the_other_file() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let taken = f.folder().join(format!("tmp-{}", "07".repeat(16)));
    fs::write(&taken, b"another process").unwrap();
    let mut attempts = 0;
    let result = cache.publish_with(
        b"snapshot",
        |bytes| {
            attempts += 1;
            bytes.fill(7);
            Ok(())
        },
        |_, _| panic!("opened the existing file"),
    );
    let Err(ReadProblem::Io(error)) = result else {
        panic!("expected a reservation error")
    };
    assert_eq!(attempts, 8);
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(error.to_string(), "cannot reserve a temporary cache entry");
    assert_eq!(fs::read(&taken).unwrap(), b"another process");
    assert!(!f.entry().exists());
}

#[test]
fn a_failed_rename_or_unwritable_folder_reports_the_io_error() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let result = cache.publish_with(
        b"snapshot",
        |bytes| {
            bytes.fill(7);
            Ok(())
        },
        |file, bytes| {
            file.write_all(bytes)?;
            fs::remove_file(f.folder().join(format!("tmp-{}", "07".repeat(16))))
        },
    );
    assert!(matches!(result, Err(ReadProblem::Io(e)) if e.kind() == io::ErrorKind::NotFound));
    if !nix::unistd::geteuid().is_root() {
        let _mode = mora_test_support::ModeGuard::set(f.folder(), 0o500);
        assert!(
            matches!(cache.publish(b"snapshot"), Err(ReadProblem::Io(e)) if e.kind() == io::ErrorKind::PermissionDenied)
        );
    }
}

#[test]
fn a_moved_folder_does_not_redirect_publication_or_cleanup() {
    let f = Fixture::new();
    let cache = f.open(1).unwrap();
    let parent = Directory::cache_root(&f.base)
        .unwrap()
        .open_path(&["mora"])
        .unwrap();
    let checked = cache.directory.id().unwrap();
    parent.open_dir_if("std".as_ref(), checked).unwrap();
    let moved = f.base.join("moved");
    cache
        .publish_with(b"updated", entropy, |file, bytes| {
            file.write_all(bytes)?;
            fs::rename(f.folder(), &moved)?;
            fs::create_dir(f.folder())?;
            fs::write(f.entry(), b"untouched")
        })
        .unwrap();
    assert!(parent.open_dir_if("std".as_ref(), checked).is_err());
    assert_eq!(cache.read().unwrap().unwrap(), b"updated");
    assert_eq!(fs::read_dir(moved).unwrap().count(), 1);
    assert_eq!(fs::read(f.entry()).unwrap(), b"untouched");
}

#[test]
fn a_shared_folder_is_refused_before_publication() {
    let f = Fixture::new();
    f.open(1).unwrap();
    for mode in [0o770, 0o707, 0o777, 0o720, 0o755] {
        fs::set_permissions(f.folder(), fs::Permissions::from_mode(mode)).unwrap();
        assert!(
            matches!(f.open(1), Err(e) if e.kind() == io::ErrorKind::PermissionDenied),
            "{mode:o}"
        );
        assert!(!f.entry().exists());
    }
}

#[test]
fn a_file_or_link_instead_of_std_is_left_in_place() {
    for linked in [true, false] {
        let f = Fixture::new();
        let parent = f.base.join("mora");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        if linked {
            symlink(&f.root, f.folder()).unwrap();
        } else {
            fs::write(f.folder(), b"kept").unwrap();
        }
        assert!(f.open(1).is_err());
        assert_eq!(fs::read_dir(&f.root).unwrap().count(), 0);
        if linked {
            assert_eq!(fs::read_link(f.folder()).unwrap(), f.root);
        } else {
            assert_eq!(fs::read(f.folder()).unwrap(), b"kept");
        }
    }
}

/// Tells [`folder_modes_under_a_group_umask_in_child`] it runs in the child.
const UMASK_CHILD: &str = "MORA_CACHE_UMASK_CHILD";

/// Under umask 002 a build's work folder and its locks are open to the group,
/// as the build's other folders are, while the cache folders are the
/// user's alone whatever the umask.
#[test]
fn build_folders_follow_the_umask_and_cache_folders_stay_private() {
    mora_test_support::assert_child_passes(&mut mora_test_support::child_test(
        "cache::platform::store::tests::folder_modes_under_a_group_umask_in_child",
        UMASK_CHILD,
    ));
}

#[test]
#[ignore = "runs in a child process"]
fn folder_modes_under_a_group_umask_in_child() {
    mora_test_support::only_in_child(UMASK_CHILD, || {
        use crate::ProfileName;
        use crate::build_folders::BuildFolders;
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

        let f = Fixture::new();
        f.open(1).unwrap().publish(b"snapshot").unwrap();
        assert_eq!(mode(&f.base.join("mora")), 0o700);
        assert_eq!(mode(&f.folder()), 0o700);
        assert_eq!(mode(&f.entry()), 0o600);
        assert!(!f.root.join("target").exists());
    });
}
