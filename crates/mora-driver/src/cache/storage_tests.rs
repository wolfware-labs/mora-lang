//! Filesystem publication of checked standard library snapshots.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use mora_test_support::Scratch;

use super::envelope;
use crate::layout::cache_directory;

fn directory(root: &std::path::Path, format: u32) -> std::path::PathBuf {
    root.join("target")
        .join("mora")
        .join("std-cache")
        .join(envelope::namespace(format).directory_component())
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

#[test]
fn failed_publication_cleans_its_workspace_and_preserves_the_destination() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-cache-publication-cleanup");
    let root = scratch.path().canonicalize().unwrap();
    let version = envelope::FORMAT_VERSION;
    let dir = directory(&root, version);
    let previous = dir.join("entry");
    fs::create_dir_all(&previous).unwrap();
    fs::write(previous.join("sentinel"), b"existing destination").unwrap();
    let pending = cache_directory(&root, envelope::namespace(version)).unwrap();
    assert!(pending.read().is_err());
    assert!(pending.publish(b"replacement").is_err());
    assert_eq!(
        fs::read(previous.join("sentinel")).unwrap(),
        b"existing destination"
    );
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}
