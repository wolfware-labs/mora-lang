//! The cache decision of one build, below the session.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use mora_codegen::BodyKey;
use mora_hir::{body, body_owners};
use mora_test_support::Scratch;

use super::{CacheBuild, CacheContext, CacheReport};
use crate::Database;

fn counts(report: &CacheReport) -> [u8; 3] {
    [report.hits, report.misses, report.rejected]
}

fn private(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_hit_that_lacks_a_requested_record_is_rejected_and_rewritten() {
    let scratch = Scratch::in_temp("cache-missing-record");
    private(scratch.path());
    let root = scratch.join("app");
    let keys = scratch.join("keys");
    for folder in [&root, &keys] {
        fs::create_dir(folder).unwrap();
        private(folder);
    }
    let db = Database::new();
    let std = db.unlisted()[0].project;
    let context = CacheContext::fixture([5; 32], keys);

    let cold = CacheBuild::begin(&db, &root, Some(&context)).finish(&db, true);
    assert_eq!(counts(&cold), [0, 1, 0]);
    assert_eq!(cold.unavailable, None);
    let [namespace]: [PathBuf; 1] = fs::read_dir(root.join("target/mora/std-cache"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let entry = namespace.join("entry");
    let stored = fs::metadata(&entry).unwrap().ino();

    // An owner without a body is not in the table, so the cached source has
    // no record for it and falls back to the source path.
    let (file, owner) = std
        .files(&db)
        .iter()
        .find_map(|&file| {
            body_owners(&db, file)
                .into_iter()
                .find(|&owner| body(&db, file, owner).root.is_none())
                .map(|owner| (file, owner))
        })
        .expect("the embedded standard library has an owner without a body");

    let warm = CacheBuild::begin(&db, &root, Some(&context));
    warm.source()
        .body(
            &db,
            BodyKey {
                project: std,
                file,
                owner,
                local: 0,
            },
        )
        .ok();
    let report = warm.finish(&db, true);
    assert_eq!(counts(&report), [0, 0, 1]);
    assert_eq!(report.unavailable, None);
    assert_ne!(fs::metadata(&entry).unwrap().ino(), stored, "not rewritten");

    let repaired = CacheBuild::begin(&db, &root, Some(&context)).finish(&db, true);
    assert_eq!(counts(&repaired), [1, 0, 0]);
}
