//! The cache decision of one build, below the session.

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use mora_codegen::BodyKey;
use mora_hir::{body, body_owners};
use mora_test_support::Scratch;

use super::build::read_error;
use super::{CacheBuild, CacheContext, CacheReport};
use crate::Database;
use crate::fs::{ReadProblem, Refusal};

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
    let base = scratch.join("base");
    for folder in [&root, &base] {
        fs::create_dir(folder).unwrap();
        private(folder);
    }
    let db = Database::new();
    let std = db.unlisted()[0].project;
    let entry = base.join("mora/std").join("05".repeat(32));
    let context = CacheContext::fixture([5; 32], base);

    let cold = CacheBuild::begin(&db, &root, Some(&context)).finish(true);
    assert_eq!(counts(&cold), [0, 1, 0]);
    assert_eq!(cold.unavailable, None);
    assert!(!root.join("target/mora/std-cache").exists());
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
    let report = warm.finish(true);
    assert_eq!(counts(&report), [0, 0, 1]);
    assert_eq!(report.unavailable, None);
    assert_ne!(fs::metadata(&entry).unwrap().ino(), stored, "not rewritten");

    let repaired = CacheBuild::begin(&db, &root, Some(&context)).finish(true);
    assert_eq!(counts(&repaired), [1, 0, 0]);
}

fn cache_fixture(name: &str) -> (Scratch, PathBuf, CacheContext) {
    let scratch = Scratch::in_temp(name);
    private(scratch.path());
    let root = scratch.join("app");
    let base = scratch.join("base");
    for folder in [&root, &base] {
        fs::create_dir(folder).unwrap();
        private(folder);
    }
    (scratch, root, CacheContext::fixture([5; 32], base))
}

#[test]
fn encoding_without_a_standard_library_is_refused() {
    let db = Database::on(salsa::Storage::default());
    assert_eq!(
        CacheBuild::encode(&db, [5; 32]),
        Err("standard library source failed its checks".to_owned())
    );
}

#[test]
fn a_database_that_is_still_loading_the_standard_library_uses_no_cache() {
    let (_scratch, root, context) = cache_fixture("cache-loading-std");
    let db = Database::on(salsa::Storage::default());
    let report = CacheBuild::begin(&db, &root, Some(&context)).finish(true);
    assert_eq!(counts(&report), [0, 0, 0]);
    assert_eq!(report.unavailable, None);
    assert!(!root.join("target").exists());
}

#[test]
fn a_broken_callers_library_cannot_change_which_library_is_published() {
    let (scratch, root, context) = cache_fixture("cache-broken-std");
    let storage = salsa::Storage::default();
    let db = Database::on(storage);
    let mut first = true;
    let mut next = 0;
    let std = mora_std::project(&db, |path, text| {
        let text = if std::mem::take(&mut first) {
            format!("{text}\nmissing_name_for_the_test\n")
        } else {
            text.to_owned()
        };
        next += 1;
        mora_span::SourceFile::new(
            &db,
            mora_span::FileId::new(next - 1),
            path.to_owned(),
            mora_span::SourceText::new(text).unwrap(),
        )
    });
    let db = db.with_std(std);
    assert_eq!(
        CacheBuild::encode(&db, [5; 32]).unwrap_err(),
        "standard library source failed its checks"
    );
    let report = CacheBuild::begin(&db, &root, Some(&context)).finish(true);
    assert_eq!(counts(&report), [0, 1, 0]);
    assert_eq!(report.unavailable, None);
    assert!(!root.join("target/mora/std-cache").exists());
    let entry = scratch.join("base/mora/std").join("05".repeat(32));
    assert_eq!(
        fs::read(entry).unwrap(),
        CacheBuild::encode(&Database::new(), [5; 32]).unwrap()
    );
}

#[test]
fn an_owner_the_table_defers_is_answered_with_its_waiting_record() {
    use mora_mir::StdBodies;
    let db = Database::on(salsa::Storage::default());
    let file = mora_span::SourceFile::new(
        &db,
        mora_span::FileId::new(0),
        "src/Later.mr".to_owned(),
        mora_span::SourceText::new("public Later(values: int[]): int => 0;".to_owned()).unwrap(),
    );
    let std = mora_span::Project::new(
        &db,
        "std".into(),
        vec![file],
        "Std".into(),
        mora_span::ProjectKind::Lib,
        "src/Program.mr".into(),
        Vec::new(),
        true,
    );
    let db = db.with_std(std);
    let bytes = StdBodies::encode(&db, std, 1024 * 1024).unwrap();
    let decoded = StdBodies::decode(&db, std, &bytes, 1024 * 1024).unwrap();
    let owner = body_owners(&db, file)[0];
    let wait = mora_mir::waiting(&db, std, file, owner)
        .clone()
        .expect("the owner waits");
    let warm = CacheBuild::from_bodies(std, decoded);
    let key = BodyKey {
        project: std,
        file,
        owner,
        local: 0,
    };
    assert_eq!(warm.source().body(&db, key).err(), Some(wait));
    assert_eq!(counts(&warm.finish(true)), [1, 0, 0]);
}

#[test]
fn a_refused_read_becomes_an_error_that_says_why() {
    let long = read_error(ReadProblem::Refused(Refusal::TooLong(5)));
    assert_eq!(long.kind(), io::ErrorKind::InvalidData);
    assert_eq!(long.to_string(), "cache entry is too large");
    let irregular = read_error(ReadProblem::Refused(Refusal::NonRegular));
    assert_eq!(irregular.to_string(), "expected a regular cache path");
}
