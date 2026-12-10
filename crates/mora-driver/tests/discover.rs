#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use mora_diag::Sources;
use mora_driver::{Database, ProjectInput, discover, load};
use mora_span::{ProjectKind, SourceText};
use mora_test_support::Scratch;

fn project(name: &str) -> Scratch {
    Scratch::new(env!("CARGO_TARGET_TMPDIR"), name)
}

fn inspect(root: &Path) -> (Vec<String>, Vec<(String, String)>) {
    let mut db = Database::new();
    let manifest = db
        .file("mora.toml", "mora.toml", SourceText::default())
        .id(&db);
    let found = discover(&mut db, root, manifest).unwrap();
    let names = found.files.iter().map(|input| input.path.clone()).collect();
    let mut diagnostics = found.diagnostics;
    let input = ProjectInput {
        name: "app".to_owned(),
        namespace: None,
        kind: ProjectKind::App,
        entry: "src/Program.mr".to_owned(),
        files: found.files,
        name_span: None,
        namespace_span: None,
    };
    if let Err(errors) = load(&mut db, input) {
        diagnostics.extend(errors);
    }
    let errors = diagnostics
        .into_iter()
        .map(|error| {
            (
                error.code.to_string(),
                db.path(error.primary.span.file).to_owned(),
            )
        })
        .collect();
    (names, errors)
}

fn bounded(root: &Path) -> (Vec<String>, Vec<(String, String)>) {
    let root = root.to_owned();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || sender.send(inspect(&root)).unwrap());
    receiver.recv_timeout(Duration::from_secs(10)).unwrap()
}

#[test]
fn source_discovery_finds_regular_project_files_sorted_by_path() {
    let root = project("discover-sources");
    fs::create_dir_all(root.join("src/Z")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    for path in [
        "src/Z/Second.mr",
        "src/Program.mr",
        "src/Program.tests.mr",
        "src/Z/Second.tests.mr",
        "src/Z/UPPER.MR",
        "src/Notes.txt",
        "tests/Integration.mr",
    ] {
        fs::write(root.join(path), "return 0;").unwrap();
    }
    let (names, diagnostics) = inspect(&root);
    assert_eq!(names, ["src/Program.mr", "src/Z/Second.mr"]);
    assert!(diagnostics.is_empty());
}

#[test]
fn source_text_has_the_regular_driver_diagnostics() {
    let root = project("discover-source-bytes");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/Invalid.mr"), [0xff]).unwrap();
    let (names, errors) = inspect(&root);
    assert_eq!(names, ["src/Invalid.mr"]);
    assert_eq!(errors, [("MR0001".to_owned(), "src/Invalid.mr".to_owned())]);
}

#[cfg(unix)]
#[test]
fn source_discovery_refuses_special_files_and_links_in_path_order() {
    use std::os::unix::fs::symlink;
    let root = project("discover-special-files");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("Outside.mr"), "return 0;").unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.join("src/B.mr"))
            .status()
            .unwrap()
            .success()
    );
    symlink(root.join("src"), root.join("src/A")).unwrap();
    symlink(root.join("Outside.mr"), root.join("src/C.mr")).unwrap();
    let (names, errors) = bounded(&root);
    assert!(names.is_empty());
    assert_eq!(
        errors,
        ["src/A", "src/B.mr", "src/C.mr"].map(|path| ("MR0507".to_owned(), path.to_owned()))
    );
}

#[cfg(unix)]
#[test]
fn root_source_folder_and_its_ancestors_must_be_real_directories() {
    use std::os::unix::fs::symlink;
    let root = project("discover-root-links");
    fs::create_dir_all(root.join("source/src")).unwrap();
    fs::write(root.join("source/src/Outside.mr"), "return 0;").unwrap();
    symlink(root.join("source"), root.join("alias")).unwrap();
    symlink(root.join("source/src"), root.join("src")).unwrap();
    for folder in [root.path().to_owned(), root.join("alias")] {
        let (names, errors) = bounded(&folder);
        assert!(names.is_empty());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, "MR0507");
    }
    symlink(root.join("source"), root.join("above")).unwrap();
    let (names, errors) = bounded(&root.join("above/src"));
    assert!(names.is_empty());
    assert_eq!(errors[0].0, "MR0507");
}

#[cfg(unix)]
#[test]
fn a_non_unicode_source_name_is_reported_without_opening_it() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let root = project("discover-non-unicode");
    fs::create_dir(root.join("src")).unwrap();
    let invalid = OsStr::from_bytes(b"\xff.mr");
    fs::write(root.join("src").join(invalid), "return 0;").unwrap();
    let (names, errors) = bounded(&root);
    assert!(names.is_empty());
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].0, "MR0507");
}

#[cfg(windows)]
#[test]
fn a_source_directory_junction_is_refused() {
    let root = project("discover-junction");
    fs::create_dir(root.join("outside")).unwrap();
    fs::write(root.join("outside/Outside.mr"), "return 0;").unwrap();
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(root.join("src"))
        .arg(root.join("outside"))
        .status()
        .unwrap();
    assert!(status.success());
    let (names, errors) = bounded(&root);
    assert!(names.is_empty());
    assert_eq!(errors, [("MR0507".to_owned(), "src".to_owned())]);
}
