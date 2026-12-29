//! The fixture's own steps, below the entry points the benchmarks call.

use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

use mora_test_support::Scratch;

use super::*;

/// A second damage restores the entry: the flip undoes itself, where setting
/// the bit would leave it set.
#[test]
fn damaging_the_tag_flips_its_last_bit_and_nothing_else() {
    let scratch = Scratch::in_temp("cache-fixture-tag");
    fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
    let project = scratch.join("project");
    fs::create_dir(&project).unwrap();
    let keys = scratch.join("keys");
    DirBuilder::new().mode(0o700).create(&keys).unwrap();
    let cache = CacheFixture::new([63; 32], keys);
    let mut entry = cache.stage_entry(&project, b"a payload").unwrap();
    let undamaged = entry.bytes.clone();
    entry.damage_tag();
    assert_eq!(entry.bytes.len(), undamaged.len());
    let (last, rest) = entry.bytes.split_last().unwrap();
    assert_eq!(rest, &undamaged[..undamaged.len() - 1]);
    assert_eq!(*last, undamaged[undamaged.len() - 1] ^ 1);
    entry.damage_tag();
    assert_eq!(entry.bytes, undamaged);
}

#[test]
fn preparing_the_folder_makes_it_for_the_user_alone() {
    let scratch = Scratch::in_temp("cache-fixture-prepare");
    fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
    let project = scratch.join("project");
    fs::create_dir(&project).unwrap();
    let keys = scratch.join("keys");
    DirBuilder::new().mode(0o700).create(&keys).unwrap();
    let stored = keys.join("mora/std");
    let cache = CacheFixture::new([63; 32], keys);
    assert!(!stored.exists());
    cache.prepare_folder(&project).unwrap();
    let folder = fs::metadata(&stored).unwrap();
    assert!(folder.is_dir());
    assert_eq!(folder.mode() & 0o777, 0o700);
}
