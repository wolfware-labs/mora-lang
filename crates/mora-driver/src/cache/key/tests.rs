//! User key storage on Unix.

use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use mora_test_support::Scratch;

use super::*;

fn cache_key(base: &Path, project: &Directory) -> io::Result<[u8; 32]> {
    super::cache_key(&KeyLocation::at(base), project)
}

fn cache_key_with(
    base: &Path,
    project: &Directory,
    fill: impl Fn(&mut [u8]) -> io::Result<()>,
) -> io::Result<[u8; 32]> {
    cache_key_at(&KeyLocation::at(base), project, fill)
}

struct Fixture {
    _scratch: Scratch,
    project: PathBuf,
    base: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(std::env::temp_dir(), &format!("mora-key-{name}"));
        let root = scratch.path().canonicalize().unwrap();
        fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        let project = root.join("project");
        let base = root.join("user");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base, Permissions::from_mode(0o700)).unwrap();
        Self {
            _scratch: scratch,
            project,
            base,
        }
    }

    fn path(&self) -> PathBuf {
        self.base.join("mora").join("cache-key")
    }

    fn project_anchor(&self) -> Directory {
        Directory::cache_root(&self.project).unwrap()
    }

    fn create(&self) -> io::Result<[u8; 32]> {
        cache_key(&self.base, &self.project_anchor())
    }
}

#[test]
fn creates_a_private_key_and_reads_existing_bytes_unchanged() {
    let dirs = Fixture::new("create");
    let first = dirs.create().unwrap();
    assert!(first == dirs.create().unwrap(), "existing key was replaced");
    assert!(
        fs::read(dirs.path()).unwrap() == first,
        "stored key did not match"
    );
    let file = fs::metadata(dirs.path()).unwrap();
    let folder = fs::metadata(dirs.base.join("mora")).unwrap();
    let uid = nix::unistd::geteuid().as_raw();
    assert_eq!(file.uid(), uid);
    assert_eq!(file.mode() & 0o777, 0o600);
    assert_eq!(folder.uid(), uid);
    assert_eq!(folder.mode() & 0o777, 0o700);
}

#[test]
fn preexisting_insecure_incomplete_and_overlong_keys_are_untouched() {
    let dirs = Fixture::new("unsafe");
    dirs.create().unwrap();
    for (mode, bytes) in [
        (0o644, vec![1; 32]),
        (0o600, vec![2; 31]),
        (0o600, vec![3; 33]),
    ] {
        let path = dirs.path();
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
        assert!(dirs.create().is_err(), "{mode:o}, {} bytes", bytes.len());
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn linked_and_project_local_storage_is_rejected_before_key_creation() {
    let dirs = Fixture::new("location");
    let local = dirs.project.join("user");
    fs::create_dir(&local).unwrap();
    fs::set_permissions(&local, Permissions::from_mode(0o700)).unwrap();
    assert!(cache_key(&local, &dirs.project_anchor()).is_err());
    assert!(!local.join("mora").exists());
    let linked = dirs.base.join("linked");
    symlink(&local, &linked).unwrap();
    assert!(cache_key(&linked, &dirs.project_anchor()).is_err());
    assert!(!local.join("mora").exists());
    assert!(cache_key(Path::new("user"), &dirs.project_anchor()).is_err());
}

#[test]
fn only_root_owned_links_above_the_base_are_followed() {
    use super::unix::{trusted_base, trusted_base_with};

    let dirs = Fixture::new("root-links");
    let root = dirs.base.parent().unwrap().to_owned();
    let real = root.join("real");
    let user = real.join("user");
    fs::create_dir_all(&user).unwrap();
    for folder in [&real, &user] {
        fs::set_permissions(folder, Permissions::from_mode(0o700)).unwrap();
    }
    symlink(&real, root.join("via")).unwrap();
    symlink("real", root.join("relative")).unwrap();
    symlink(&user, root.join("last")).unwrap();
    let open = root.join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, Permissions::from_mode(0o1777)).unwrap();
    symlink(&real, open.join("via")).unwrap();

    let anchor = dirs.project_anchor();
    let identity = |directory: &Directory| {
        let metadata = directory.handle().metadata().unwrap();
        (metadata.dev(), metadata.ino())
    };
    let wanted = identity(&Directory::cache_root(&user).unwrap());
    let any_owner = |_: u32| true;

    // A link the user made is not root's.
    assert!(trusted_base(&root.join("via").join("user"), &anchor).is_err());
    // One that root owns, in a folder others cannot write to, is followed,
    // by an absolute target or a relative one.
    for link in ["via", "relative"] {
        let base = root.join(link).join("user");
        let (found, missing) = trusted_base_with(&base, &anchor, any_owner).unwrap();
        assert_eq!(identity(&found), wanted, "{link}");
        assert!(missing.is_empty(), "{link}: folders were left to make");
    }
    // The base itself is never a link.
    assert!(trusted_base_with(&root.join("last"), &anchor, any_owner).is_err());
    // A link in a folder others can write to is refused, sticky or not.
    let base = open.join("via").join("user");
    assert!(trusted_base_with(&base, &anchor, any_owner).is_err());
    // Only the owner decides: a link that is not root's is refused.
    let not_root = |uid: u32| uid == 0;
    assert!(trusted_base_with(&root.join("via").join("user"), &anchor, not_root).is_err());
}

/// A folder that others or the group can write may hold only folders of the
/// user or root on the way: walked for another user, the test's own folder
/// right below `/tmp` (root's, sticky, writable by all) is someone else's, and
/// the walk through it to a base below it stops there.
#[cfg(target_os = "linux")]
#[test]
fn a_shared_folder_on_the_way_holds_only_the_users_or_roots_folders() {
    use super::unix::trusted_base_for;

    // Root's own folders are always accepted, so root cannot see the rule.
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let tmp = Path::new("/tmp").canonicalize().unwrap();
    let shared = fs::metadata(&tmp).unwrap();
    assert!(
        shared.uid() == 0 && shared.mode() & 0o1002 == 0o1002,
        "/tmp must be root's, sticky and writable by all for this test"
    );
    let scratch = Scratch::new(&tmp, "mora-key-shared-parent");
    fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
    let project = scratch.join("project");
    fs::create_dir(&project).unwrap();
    let anchor = Directory::cache_root(&project).unwrap();
    let user = nix::unistd::geteuid().as_raw();
    let root_only = |owner: u32| owner == 0;

    let owner = |metadata: &fs::Metadata| metadata.uid();
    let base = scratch.join("below");
    assert!(trusted_base_for(&base, &anchor, user, root_only, owner).is_ok());
    let other = user.wrapping_add(1);
    assert!(trusted_base_for(&base, &anchor, other, root_only, owner).is_err());
}

/// A link the walk may follow that leads into the project is refused: after
/// a link, every folder the walk enters is opened as a child and compared
/// with the project, whether the target is absolute or relative.
#[test]
fn a_followed_link_into_the_project_is_refused() {
    use super::unix::trusted_base_for;

    let scratch = Scratch::in_temp("mora-key-link-to-project");
    // Not writable by the group, so a link in it may be followed.
    fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
    let project = scratch.join("project");
    // A folder the walk could end in, so only the project check refuses it.
    fs::create_dir_all(project.join("cache")).unwrap();
    fs::set_permissions(project.join("cache"), Permissions::from_mode(0o700)).unwrap();
    symlink(&project, scratch.join("absolute")).unwrap();
    symlink("project", scratch.join("relative")).unwrap();
    let anchor = Directory::cache_root(&project).unwrap();
    let user = nix::unistd::geteuid().as_raw();
    let any_link = |_: u32| true;
    let real = |metadata: &fs::Metadata| metadata.uid();

    let accepted: Vec<_> = ["absolute", "relative"]
        .into_iter()
        .filter(|link| {
            let base = scratch.join(link).join("cache");
            trusted_base_for(&base, &anchor, user, any_link, real).is_ok()
        })
        .collect();
    assert!(
        accepted.is_empty(),
        "followed into the project: {accepted:?}"
    );
}

/// Only the user or root may own a folder on the way, whatever it holds
/// next: anyone else could put another folder, or another link, in its
/// place. The owner seam makes one real folder read as a third account's.
#[test]
fn a_folder_on_the_way_owned_by_someone_else_refuses_the_walk() {
    use super::unix::trusted_base_for;

    let scratch = Scratch::in_temp("mora-key-third-owner");
    fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
    let root = scratch.path().to_owned();
    let theirs = root.join("theirs");
    let target = root.join("target");
    fs::create_dir_all(theirs.join("base")).unwrap();
    fs::create_dir_all(target.join("base")).unwrap();
    // Not writable by the group, so a link in it may be followed.
    fs::set_permissions(&theirs, Permissions::from_mode(0o755)).unwrap();
    symlink(&target, theirs.join("link")).unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let anchor = Directory::cache_root(&project).unwrap();

    let user = nix::unistd::geteuid().as_raw();
    let held = fs::metadata(&theirs).unwrap();
    let third = |metadata: &fs::Metadata| {
        if (metadata.dev(), metadata.ino()) == (held.dev(), held.ino()) {
            user.wrapping_add(1)
        } else {
            metadata.uid()
        }
    };
    let real = |metadata: &fs::Metadata| metadata.uid();
    let any_link = |_: u32| true;
    let bases = [theirs.join("base"), theirs.join("link").join("base")];
    for base in &bases {
        assert!(
            trusted_base_for(base, &anchor, user, any_link, real).is_ok(),
            "{} with real owners",
            base.display()
        );
    }
    // Both cases are judged before the assertion, so a failure names each.
    let accepted: Vec<_> = bases
        .iter()
        .filter(|base| trusted_base_for(base, &anchor, user, any_link, third).is_ok())
        .collect();
    assert!(
        accepted.is_empty(),
        "accepted through a third account's folder: {accepted:?}"
    );
}

#[test]
fn linked_key_and_shared_base_keep_existing_data_untouched() {
    let dirs = Fixture::new("shared");
    dirs.create().unwrap();
    let original = dirs.path();
    let stored = dirs.base.join("separate");
    fs::rename(&original, &stored).unwrap();
    let previous = fs::read(&stored).unwrap();
    symlink(&stored, &original).unwrap();
    assert!(dirs.create().is_err());
    assert!(
        fs::read(&stored).unwrap() == previous,
        "linked key target changed"
    );
    fs::set_permissions(&dirs.base, Permissions::from_mode(0o777)).unwrap();
    assert!(dirs.create().is_err());
    assert_eq!(fs::read_link(original).unwrap(), stored);
}

#[test]
fn failed_entropy_cleans_only_its_exclusive_sibling() {
    let dirs = Fixture::new("entropy");
    let private = dirs.base.join("mora");
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, Permissions::from_mode(0o700)).unwrap();
    let orphan = private.join("key-incomplete");
    fs::write(&orphan, b"an older attempt").unwrap();
    let deny_key = |bytes: &mut [u8]| {
        if bytes.len() == 32 {
            return Err(io::Error::other("entropy unavailable"));
        }
        bytes.fill(7);
        Ok(())
    };
    assert!(cache_key_with(&dirs.base, &dirs.project_anchor(), deny_key).is_err());
    assert!(!dirs.path().exists());
    let entries: Vec<_> = fs::read_dir(private)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(entries, std::slice::from_ref(&orphan));
    assert_eq!(fs::read(orphan).unwrap(), b"an older attempt");
    assert_eq!(dirs.create().unwrap().len(), 32);
}

/// Tells [`cache_key_in_child`] it runs in the child process.
const KEY_CHILD: &str = "MORA_KEY_TEST_CHILD";

#[test]
#[ignore = "runs in a child process"]
fn cache_key_in_child() {
    mora_test_support::only_in_child(KEY_CHILD, || {
        let base = std::env::var_os("MORA_KEY_TEST_BASE").unwrap();
        let project = std::env::var_os("MORA_KEY_TEST_PROJECT").unwrap();
        let project = Directory::cache_root(Path::new(&project)).unwrap();
        let key = cache_key(Path::new(&base), &project).unwrap();
        println!("key hash {}", blake3::hash(&key).to_hex());
    });
}

#[test]
fn concurrent_processes_share_one_complete_key() {
    let dirs = Fixture::new("concurrent");
    let start = || {
        mora_test_support::child_test("cache::platform::key::tests::cache_key_in_child", KEY_CHILD)
            .env("MORA_KEY_TEST_BASE", &dirs.base)
            .env("MORA_KEY_TEST_PROJECT", &dirs.project)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start();
    let second = start();
    let mut obtained = Vec::new();
    for output in [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ] {
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("1 passed"), "{output:?}");
        let hash = stdout
            .lines()
            .find_map(|line| line.split_once("key hash ").map(|(_, hash)| hash))
            .unwrap_or_else(|| panic!("a child printed no key hash: {output:?}"));
        obtained.push(hash.to_owned());
    }
    let folder = dirs.base.join("mora");
    assert_eq!(fs::read_dir(folder).unwrap().count(), 1);
    let stored = fs::read(dirs.path()).unwrap();
    let stored_hash = blake3::hash(&stored).to_hex().to_string();
    assert_eq!(obtained, [stored_hash.clone(), stored_hash]);
    assert!(stored == dirs.create().unwrap(), "winner was replaced");
}

#[cfg(target_os = "linux")]
#[test]
fn a_relative_xdg_directory_uses_the_absolute_home_cache() {
    let dirs = Fixture::new("xdg");
    let relative = Path::new("config/cache");
    let selected = KeyLocation::select(Some(&dirs.base), Some(relative)).unwrap();
    let key = cache_key_at(
        &selected,
        &Directory::cache_root(&dirs.project).unwrap(),
        entropy,
    )
    .unwrap();
    assert!(
        fs::read(dirs.base.join(".cache/mora/cache-key")).unwrap() == key,
        "fallback key did not match"
    );
    assert!(KeyLocation::select(Some(Path::new("relative")), Some(relative)).is_none());
    let selected = KeyLocation::select(None, Some(&dirs.base)).unwrap();
    assert_eq!(selected.base, dirs.base);
    assert!(selected.children.is_empty());
}

#[test]
fn an_error_after_partial_key_output_never_installs_a_winner() {
    let dirs = Fixture::new("partial");
    let directory = dirs.base.join("mora");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
    let pinned = Directory::cache_root(&directory).unwrap();
    let partial = |mut file: std::fs::File, bytes: &[u8; 32]| {
        file.write_all(&bytes[..4])?;
        Err(io::Error::other("temporary file write failed"))
    };
    assert!(create_key(&pinned, entropy, partial).is_err());
    assert!(!dirs.path().exists());
    assert_eq!(fs::read_dir(directory).unwrap().count(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_uses_the_absolute_home_library_cache() {
    let dirs = Fixture::new("macos-home");
    let selected = KeyLocation::select(Some(&dirs.base), Some(Path::new("/unchecked"))).unwrap();
    let key = cache_key_at(
        &selected,
        &Directory::cache_root(&dirs.project).unwrap(),
        entropy,
    )
    .unwrap();
    assert!(
        fs::read(dirs.base.join("Library/Caches/mora/cache-key")).unwrap() == key,
        "home key did not match"
    );
    assert!(KeyLocation::select(Some(Path::new("relative")), None).is_none());
}

#[test]
fn moving_a_pinned_key_directory_cannot_redirect_installation_or_cleanup() {
    let dirs = Fixture::new("pinned");
    let original = dirs.base.join("mora");
    let moved = dirs.base.join("moved");
    fs::create_dir(&original).unwrap();
    fs::set_permissions(&original, Permissions::from_mode(0o700)).unwrap();
    let pinned = Directory::cache_root(&original).unwrap();
    let move_before_install = |file, key: &[u8; 32]| {
        write_complete_key(file, key)?;
        fs::rename(&original, &moved)?;
        fs::create_dir(&original)?;
        fs::write(original.join("sentinel"), b"replacement tree")
    };
    let key = create_key(&pinned, entropy, move_before_install).unwrap();
    assert!(
        fs::read(moved.join("cache-key")).unwrap() == key,
        "key escaped the pinned parent"
    );
    assert_eq!(fs::read_dir(&moved).unwrap().count(), 1);
    assert_eq!(
        fs::read(original.join("sentinel")).unwrap(),
        b"replacement tree"
    );
    assert!(!original.join("cache-key").exists());
}

#[test]
fn a_moved_project_remains_excluded_from_key_storage() {
    let dirs = Fixture::new("moved-project");
    let anchor = dirs.project_anchor();
    let moved = dirs.base.join("previous-project");
    fs::rename(&dirs.project, &moved).unwrap();
    fs::create_dir(&dirs.project).unwrap();
    assert!(cache_key(&moved, &anchor).is_err());
    assert!(!moved.join("mora").exists());
}

#[test]
fn group_write_is_allowed_on_the_folders_above_the_private_one() {
    let dirs = Fixture::new("group-write");
    let root = dirs.base.parent().unwrap().to_owned();
    let cache = dirs.base.join(".cache");
    fs::create_dir(&cache).unwrap();
    // A home folder others cannot enter, with a cache folder the group writes.
    fs::set_permissions(&dirs.base, Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(&cache, Permissions::from_mode(0o775)).unwrap();
    let location = KeyLocation {
        base: dirs.base.clone(),
        children: &[".cache"],
    };
    let anchor = dirs.project_anchor();
    // The group of the cache folder is the user's own.
    let private = |_: u32| true;
    let key_at = || cache_key_for(&location, &anchor, entropy, private);
    let first = key_at().unwrap();
    assert!(
        first == key_at().unwrap(),
        "the second read did not find the key"
    );
    // The base and a folder above it may be group-writable too.
    fs::set_permissions(&dirs.base, Permissions::from_mode(0o770)).unwrap();
    fs::set_permissions(&root, Permissions::from_mode(0o770)).unwrap();
    assert!(first == key_at().unwrap());
    // The key folder and the key themselves stay exactly private.
    let folder = cache.join("mora");
    assert_eq!(fs::metadata(&folder).unwrap().mode() & 0o777, 0o700);
    let key = folder.join("cache-key");
    assert_eq!(fs::metadata(&key).unwrap().mode() & 0o777, 0o600);
    fs::set_permissions(&folder, Permissions::from_mode(0o770)).unwrap();
    assert!(key_at().is_err());
    fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&key, Permissions::from_mode(0o660)).unwrap();
    assert!(key_at().is_err());
}

#[test]
fn from_the_base_down_a_folder_is_group_writable_only_for_a_private_group() {
    let dirs = Fixture::new("shared-group");
    let root = dirs.base.parent().unwrap().to_owned();
    let cache = dirs.base.join(".cache");
    fs::create_dir(&cache).unwrap();
    let location = KeyLocation {
        base: dirs.base.clone(),
        children: &[".cache"],
    };
    let anchor = dirs.project_anchor();
    // A group with other members, which could move a folder on the way to
    // the key away and put another folder of the user's in its place.
    let shared = |_: u32| false;
    let private = |_: u32| true;

    // This machine's setup: a home the group cannot write, and a cache
    // folder the user's private group writes.
    fs::set_permissions(&dirs.base, Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(&cache, Permissions::from_mode(0o775)).unwrap();
    assert!(cache_key_for(&location, &anchor, entropy, shared).is_err());
    assert!(!cache.join("mora").exists(), "a key folder was made");
    assert!(cache_key_for(&location, &anchor, entropy, private).is_ok());

    // A home the group can write, above a cache folder it cannot.
    fs::set_permissions(&cache, Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&dirs.base, Permissions::from_mode(0o770)).unwrap();
    assert!(cache_key_for(&location, &anchor, entropy, shared).is_err());
    assert!(cache_key_for(&location, &anchor, entropy, private).is_ok());

    // The same when the base itself holds `mora/`.
    let at_base = KeyLocation::at(&dirs.base);
    assert!(cache_key_for(&at_base, &anchor, entropy, shared).is_err());
    fs::set_permissions(&dirs.base, Permissions::from_mode(0o750)).unwrap();
    assert!(cache_key_for(&at_base, &anchor, entropy, shared).is_ok());

    // A folder above the base keeps the owner rules whatever its group.
    fs::set_permissions(&root, Permissions::from_mode(0o770)).unwrap();
    assert!(cache_key_for(&location, &anchor, entropy, shared).is_ok());
}

/// An access ACL widens the group bits into a mask, so a folder of the
/// user's private group can still let another user write it.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_with_an_access_acl_is_refused_whatever_its_group() {
    let dirs = Fixture::new("acl");
    let cache = dirs.base.join(".cache");
    fs::create_dir(&cache).unwrap();
    fs::set_permissions(&cache, Permissions::from_mode(0o755)).unwrap();
    let location = KeyLocation {
        base: dirs.base.clone(),
        children: &[".cache"],
    };
    let anchor = dirs.project_anchor();
    let private = |_: u32| true;
    assert!(cache_key_for(&location, &anchor, entropy, private).is_ok());
    fs::remove_dir_all(cache.join("mora")).unwrap();

    // An entry for the user's own uid needs no other account to exist.
    let acl = crate::trust::tests::acl_naming(nix::unistd::geteuid().as_raw());
    match rustix::fs::setxattr(
        &cache,
        c"system.posix_acl_access",
        &acl,
        rustix::fs::XattrFlags::empty(),
    ) {
        Ok(()) => {}
        Err(rustix::io::Errno::NOTSUP) => {
            eprintln!("skipped: this file system takes no ACL");
            return;
        }
        Err(errno) => panic!("the ACL was refused: {errno}"),
    }
    assert_eq!(fs::metadata(&cache).unwrap().mode() & 0o070, 0o070);
    assert!(cache_key_for(&location, &anchor, entropy, private).is_err());
    assert!(!cache.join("mora").exists(), "a key folder was made");
}

#[test]
fn a_folder_that_others_can_write_is_refused_wherever_it_is() {
    for (name, mode) in [("other", 0o757), ("world", 0o777)] {
        // The cache folder below the home folder.
        let dirs = Fixture::new(&format!("{name}-cache"));
        let cache = dirs.base.join(".cache");
        fs::create_dir(&cache).unwrap();
        fs::set_permissions(&cache, Permissions::from_mode(mode)).unwrap();
        let location = KeyLocation {
            base: dirs.base.clone(),
            children: &[".cache"],
        };
        assert!(cache_key_at(&location, &dirs.project_anchor(), entropy).is_err());
        assert!(!cache.join("mora").exists(), "{name}");

        // The base itself.
        let dirs = Fixture::new(&format!("{name}-base"));
        fs::set_permissions(&dirs.base, Permissions::from_mode(mode)).unwrap();
        assert!(dirs.create().is_err(), "{name}");
        assert!(!dirs.base.join("mora").exists(), "{name}");

        // A folder above the base, with no sticky bit.
        let dirs = Fixture::new(&format!("{name}-parent"));
        let root = dirs.base.parent().unwrap();
        fs::set_permissions(root, Permissions::from_mode(mode)).unwrap();
        assert!(dirs.create().is_err(), "{name}");
        assert!(!dirs.base.join("mora").exists(), "{name}");
    }
}

#[test]
fn a_key_folder_that_cannot_be_made_or_is_the_project_is_refused() {
    let dirs = Fixture::new("key-folder");
    if !nix::unistd::geteuid().is_root() {
        let _mode = mora_test_support::ModeGuard::set(&dirs.base, 0o500);
        let error = dirs.create().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    let private = dirs.base.join("mora");
    fs::create_dir(&private).unwrap();
    fs::set_permissions(&private, Permissions::from_mode(0o700)).unwrap();
    let inside = Directory::cache_root(&private).unwrap();
    let error = cache_key(&dirs.base, &inside).unwrap_err();
    assert_eq!(error.to_string(), "cache key storage is not private");
}

#[test]
fn a_base_with_parent_components_or_the_root_as_project_is_refused() {
    use super::unix::trusted_base;

    let dirs = Fixture::new("base-shapes");
    let anchor = dirs.project_anchor();
    let detour = dirs.base.join("..").join("user");
    assert!(trusted_base(&detour, &anchor).is_err());
    let root = Directory::cache_root(Path::new("/")).unwrap();
    assert!(trusted_base(&dirs.base, &root).is_err());
}

#[test]
fn a_link_is_followed_only_to_a_target_inside_its_own_folder_tree() {
    use super::unix::trusted_base_with;

    let dirs = Fixture::new("link-targets");
    let root = dirs.base.parent().unwrap().to_owned();
    let real = root.join("real");
    fs::create_dir_all(real.join("user")).unwrap();
    for folder in [&real, &real.join("user")] {
        fs::set_permissions(folder, Permissions::from_mode(0o700)).unwrap();
    }
    symlink("./real", root.join("dotted")).unwrap();
    symlink("../real", root.join("upward")).unwrap();
    let anchor = dirs.project_anchor();
    let any_owner = |_: u32| true;
    let wanted = fs::metadata(real.join("user")).unwrap().ino();
    let (found, missing) =
        trusted_base_with(&root.join("dotted").join("user"), &anchor, any_owner).unwrap();
    assert_eq!(found.handle().metadata().unwrap().ino(), wanted);
    assert!(missing.is_empty(), "folders were left to make");
    assert!(trusted_base_with(&root.join("upward").join("user"), &anchor, any_owner).is_err());
}

#[test]
fn key_creation_gives_up_on_names_taken_and_reports_what_it_cannot_install() {
    let dirs = Fixture::new("create-key");
    let directory = dirs.base.join("mora");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
    let pinned = Directory::cache_root(&directory).unwrap();
    let constant = |bytes: &mut [u8]| {
        bytes.fill(7);
        Ok(())
    };

    // Every attempt names the same temporary file, which is already there.
    let taken = directory.join(format!("key-{}", "07".repeat(16)));
    fs::write(&taken, b"another process").unwrap();
    let error = create_key(&pinned, constant, write_complete_key).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(error.to_string(), "cannot reserve a temporary cache key");
    assert_eq!(fs::read(&taken).unwrap(), b"another process");
    fs::remove_file(&taken).unwrap();

    // Another process installs its key between the check and the link.
    let winner = [9_u8; 32];
    let installed_first = |file, key: &[u8; 32]| {
        write_complete_key(file, key)?;
        fs::write(directory.join(KEY_FILE), winner)?;
        fs::set_permissions(directory.join(KEY_FILE), Permissions::from_mode(0o600))
    };
    assert_eq!(
        create_key(&pinned, entropy, installed_first).unwrap(),
        winner
    );

    // The temporary file is gone before the link is made.
    fs::remove_file(directory.join(KEY_FILE)).unwrap();
    let vanishing = |file, key: &[u8; 32]| {
        write_complete_key(file, key)?;
        for entry in fs::read_dir(&directory)? {
            fs::remove_file(entry?.path())?;
        }
        Ok(())
    };
    let error = create_key(&pinned, entropy, vanishing).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);

    // The folder cannot take a new file.
    if !nix::unistd::geteuid().is_root() {
        let _mode = mora_test_support::ModeGuard::set(&directory, 0o500);
        let error = create_key(&pinned, entropy, write_complete_key).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}

/// An absolute `XDG_CACHE_HOME` that does not exist yet is made, as a missing
/// `~/.cache` is: below the nearest folder that exists, which must be the
/// user's, each missing folder is made for the user alone.
#[test]
fn a_cache_base_that_does_not_exist_yet_is_made_for_the_user_alone() {
    let dirs = Fixture::new("missing-base");
    let anchor = dirs.project_anchor();
    let base = dirs.base.join("xdg").join("cache");
    let key = cache_key(&base, &anchor).unwrap();
    for folder in [dirs.base.join("xdg"), base.clone(), base.join("mora")] {
        let mode = fs::metadata(&folder).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700, "{}", folder.display());
    }
    assert!(key == cache_key(&base, &anchor).unwrap(), "the key changed");
}

/// The missing folders are made only below a folder of the user's: below
/// `/`, which is root's, nothing is made and the key is refused.
#[test]
fn a_missing_base_below_a_folder_that_is_not_the_users_is_refused() {
    // Root may write `/`, and its own folders pass, so root cannot see this.
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let dirs = Fixture::new("missing-base-root");
    let nowhere = Path::new("/").join(format!("mora-key-nowhere-{}", std::process::id()));
    let error = cache_key(&nowhere.join("cache"), &dirs.project_anchor()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
    assert!(!nowhere.exists());
}

/// Tells [`from_environment_in_child`] it runs in the child process.
const ENVIRONMENT_CHILD: &str = "MORA_KEY_TEST_ENVIRONMENT_CHILD";

/// Reads the location from the environment the parent gave this process, and
/// checks it against the one the parent expects: `MORA_KEY_TEST_EXPECT_BASE`
/// (unset when none is) and the names below it, joined by spaces.
#[test]
#[ignore = "runs in a child process"]
fn from_environment_in_child() {
    mora_test_support::only_in_child(ENVIRONMENT_CHILD, || {
        let location = KeyLocation::from_environment();
        let Some(base) = std::env::var_os("MORA_KEY_TEST_EXPECT_BASE") else {
            assert!(location.is_none());
            return;
        };
        let location = location.unwrap();
        let children = std::env::var("MORA_KEY_TEST_EXPECT_CHILDREN").unwrap();
        assert_eq!(location.base, PathBuf::from(base));
        assert_eq!(
            location.children,
            children
                .split(' ')
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
        );
    });
}

/// On Linux, an absolute `XDG_CACHE_HOME`, else `~/.cache` under an absolute
/// home. On macOS, `~/Library/Caches` under an absolute home regardless of
/// `XDG_CACHE_HOME`.
#[test]
fn the_location_comes_from_the_home_and_cache_variables() {
    type Case = (
        Option<&'static str>,
        Option<&'static str>,
        Option<(&'static str, &'static str)>,
    );
    #[cfg(target_os = "linux")]
    let cases: [Case; 4] = [
        (Some("/home/u"), Some("/xdg"), Some(("/xdg", ""))),
        (Some("/home/u"), None, Some(("/home/u", ".cache"))),
        (None, Some("/xdg"), Some(("/xdg", ""))),
        (None, None, None),
    ];
    #[cfg(target_os = "macos")]
    let cases: [Case; 3] = [
        (
            Some("/home/u"),
            Some("/xdg"),
            Some(("/home/u", "Library Caches")),
        ),
        (Some("/home/u"), None, Some(("/home/u", "Library Caches"))),
        (None, Some("/xdg"), None),
    ];
    for (home, xdg, expected) in cases {
        let mut child = mora_test_support::child_test(
            "cache::platform::key::tests::from_environment_in_child",
            ENVIRONMENT_CHILD,
        );
        child.env_remove("HOME").env_remove("XDG_CACHE_HOME");
        child.env_remove("MORA_KEY_TEST_EXPECT_BASE");
        if let Some(home) = home {
            child.env("HOME", home);
        }
        if let Some(xdg) = xdg {
            child.env("XDG_CACHE_HOME", xdg);
        }
        if let Some((base, children)) = expected {
            child
                .env("MORA_KEY_TEST_EXPECT_BASE", base)
                .env("MORA_KEY_TEST_EXPECT_CHILDREN", children);
        }
        mora_test_support::assert_child_passes(&mut child);
    }
}

/// A key that exists but cannot be used is reported as it is: no new key is
/// made over it, so the source of bytes is never asked.
#[test]
fn an_existing_key_that_is_invalid_never_asks_for_new_bytes() {
    let dirs = Fixture::new("invalid-key-no-fill");
    dirs.create().unwrap();
    fs::write(dirs.path(), [4; 31]).unwrap();
    fs::set_permissions(dirs.path(), Permissions::from_mode(0o600)).unwrap();
    let asked = std::cell::Cell::new(0);
    let counting = |bytes: &mut [u8]| {
        asked.set(asked.get() + 1);
        bytes.fill(9);
        Ok(())
    };
    let error = cache_key_with(&dirs.base, &dirs.project_anchor(), counting).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
    assert_eq!(asked.get(), 0);
    assert_eq!(fs::read(dirs.path()).unwrap(), [4; 31]);
}

/// A folder on the way that cannot be searched stops the walk with its
/// error: only a name that is not there is a folder to make.
#[test]
fn a_base_below_a_folder_the_user_cannot_search_is_an_error() {
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let dirs = Fixture::new("unsearchable");
    let blocked = dirs.base.join("blocked");
    fs::create_dir(&blocked).unwrap();
    fs::set_permissions(&blocked, Permissions::from_mode(0o700)).unwrap();
    let _mode = mora_test_support::ModeGuard::set(&blocked, 0o600);
    let result = super::unix::trusted_base(&blocked.join("cache"), &dirs.project_anchor());
    let Err(error) = result else {
        panic!("a folder that cannot be searched has nothing to make below it");
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
}

/// A chain of links is followed up to 16 of them, whatever each one points
/// at; the 17th ends the walk (a loop of links ends there too).
#[test]
fn sixteen_links_in_a_row_are_followed_and_a_seventeenth_is_refused() {
    use super::unix::trusted_base_with;

    for (count, followed) in [(16, true), (17, false)] {
        let dirs = Fixture::new("link-chain");
        let root = dirs.base.parent().unwrap().to_owned();
        let user = root.join("real").join("user");
        fs::create_dir_all(&user).unwrap();
        for folder in [root.join("real"), user] {
            fs::set_permissions(folder, Permissions::from_mode(0o700)).unwrap();
        }
        for step in 1..count {
            symlink(format!("l{}", step + 1), root.join(format!("l{step}"))).unwrap();
        }
        symlink("real", root.join(format!("l{count}"))).unwrap();
        let base = root.join("l1").join("user");
        let walked = trusted_base_with(&base, &dirs.project_anchor(), |_| true);
        assert_eq!(walked.is_ok(), followed, "{count} links");
    }
}

/// Someone else's folder (not root's) inside a folder that others can write
/// stops the walk wherever the walk meets it. The seam names `victim` as
/// owned by another account, since a test cannot make a folder of one.
mod foreign_owner {
    use std::os::unix::fs::MetadataExt;

    use super::super::unix::{check_user_folder, trusted_base_for};
    use super::*;

    struct Walk {
        dirs: Fixture,
        root: PathBuf,
        victim: PathBuf,
    }

    /// `root/open` (sticky, writable by all) holds `victim`; `root/via` is a
    /// link to `open`.
    fn walk(name: &str) -> Walk {
        let dirs = Fixture::new(name);
        let root = dirs.base.parent().unwrap().to_owned();
        let open = root.join("open");
        let victim = open.join("victim");
        let mine = open.join("mine");
        fs::create_dir_all(victim.join("leaf")).unwrap();
        fs::create_dir(&mine).unwrap();
        for (folder, mode) in [
            (&open, 0o1777),
            (&mine, 0o700),
            (&victim, 0o700),
            (&victim.join("leaf"), 0o700),
        ] {
            fs::set_permissions(folder, Permissions::from_mode(mode)).unwrap();
        }
        symlink("open", root.join("via")).unwrap();
        Walk { dirs, root, victim }
    }

    fn base_walk(walk: &Walk, base: &Path) -> io::Result<()> {
        let identity = |metadata: &fs::Metadata| (metadata.dev(), metadata.ino());
        let foreign = identity(&fs::metadata(&walk.victim).unwrap());
        let user = nix::unistd::geteuid().as_raw();
        let owner = move |metadata: &fs::Metadata| {
            if identity(metadata) == foreign {
                user.wrapping_add(1)
            } else {
                metadata.uid()
            }
        };
        trusted_base_for(base, &walk.dirs.project_anchor(), user, |_| true, owner).map(|_| ())
    }

    #[test]
    fn a_foreign_folder_in_the_middle_of_the_way_is_refused() {
        let walk = walk("foreign-middle");
        assert!(base_walk(&walk, &walk.victim.join("leaf")).is_err());
        // Its own folder, the same walk is accepted.
        assert!(base_walk(&walk, &walk.root.join("open/mine")).is_ok());
    }

    #[test]
    fn a_foreign_folder_reached_through_a_followed_link_is_refused() {
        let walk = walk("foreign-link");
        let base = walk.root.join("via").join("victim").join("leaf");
        assert!(base_walk(&walk, &base).is_err());
        let own = walk.root.join("via").join("mine");
        assert!(base_walk(&walk, &own).is_ok());
    }

    /// The owner of the folder being left is judged before anything in it is
    /// looked up: a folder that cannot be searched is refused as untrusted, not
    /// with the error of the lookup.
    #[test]
    fn the_owner_is_judged_before_the_folders_children_are_opened() {
        if nix::unistd::geteuid().is_root() {
            return;
        }
        let walk = walk("foreign-first");
        let _mode = mora_test_support::ModeGuard::set(&walk.victim, 0o400);
        let error = base_walk(&walk, &walk.victim.join("leaf")).unwrap_err();
        assert_eq!(error.to_string(), "cache key storage is not private");
    }

    /// The last folder is judged by `check_user_folder` against the real
    /// user: `/tmp`, root's and open to all, is not the user's.
    #[test]
    fn a_last_folder_that_is_not_the_users_is_refused() {
        if nix::unistd::geteuid().is_root() {
            return;
        }
        let tmp = fs::File::open("/tmp").unwrap();
        assert!(check_user_folder(&tmp).is_err());
        let anchor = Fixture::new("foreign-last").project_anchor();
        assert!(super::super::unix::trusted_base(Path::new("/tmp"), &anchor).is_err());
    }
}
