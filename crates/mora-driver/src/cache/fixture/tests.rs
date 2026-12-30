//! The fixture's own steps, below the entry points the benchmarks call.

use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

use mora_test_support::Scratch;

use super::*;

#[test]
fn a_removal_sample_takes_every_branch() {
    let rank = RemovalSample::prepare(64);
    let published = 1;
    let temporaries = 3;
    let odd = 1;
    let irregular_or_unreadable = 3;
    let other_entries = 64 - published - temporaries - odd - irregular_or_unreadable;
    let ranked_out = other_entries - 7;
    assert_eq!(rank(), 2 * ranked_out + 1);
}

#[test]
fn generated_constants_round_trip_and_feed_a_fresh_consumer() {
    let (source, app) = StdCacheSample::constant_sources();
    assert_eq!(source.matches("public const ").count(), 1_000);
    assert_eq!(app.matches("Std.").count(), 100);
    let producer = StdCacheSample::with_source(&source);
    let diagnostics = crate::compile::passes(&producer.db, producer.project);
    assert!(
        !diagnostics.iter().any(mora_diag::Diagnostic::is_error),
        "{diagnostics:?}"
    );
    let bytes = producer.encode().unwrap();
    let consumer = StdCacheSample::with_source(&source);
    let lower = consumer.prepare_consumer(&app, &bytes).unwrap();
    assert_eq!(lower().unwrap(), 1);
}

#[test]
fn preparing_a_miss_defers_encoding_and_publication_until_called() {
    let scratch = Scratch::in_temp("cache-fixture-publish");
    fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
    let project = scratch.join("project");
    fs::create_dir(&project).unwrap();
    let cache = CacheFixture::new([63; 32], scratch.join("base"));
    let sample = StdCacheSample::default();
    let publish = cache.prepare_publish(&project, &sample);
    assert!(!cache.has_entry(&project).unwrap());
    let report = publish();
    assert_eq!(report.unavailable, None);
    assert_eq!((report.hits, report.misses, report.rejected), (0, 1, 0));
    let entry = scratch.join("base/mora/std").join("3f".repeat(32));
    assert_eq!(
        fs::read(entry).unwrap(),
        CacheBuild::encode(&Database::new(), [63; 32]).unwrap()
    );
    assert_eq!(cache.read_entry(&project, &sample).hits, 1);
}

/// A second damage restores the entry: the flip undoes itself, where setting
/// the bit would leave it set.
#[test]
fn damaging_the_tag_flips_its_last_bit_and_nothing_else() {
    let scratch = Scratch::in_temp("cache-fixture-tag");
    fs::set_permissions(scratch.path(), Permissions::from_mode(0o700)).unwrap();
    let project = scratch.join("project");
    fs::create_dir(&project).unwrap();
    let base = scratch.join("base");
    DirBuilder::new().mode(0o700).create(&base).unwrap();
    let cache = CacheFixture::new([63; 32], base);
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
    let base = scratch.join("base");
    DirBuilder::new().mode(0o700).create(&base).unwrap();
    let stored = base.join("mora/std");
    let cache = CacheFixture::new([63; 32], base);
    assert!(!stored.exists());
    cache.prepare_folder(&project).unwrap();
    let folder = fs::metadata(&stored).unwrap();
    assert!(folder.is_dir());
    assert_eq!(folder.mode() & 0o777, 0o700);
}
