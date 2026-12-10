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
fn the_source_folder_must_be_a_real_directory() {
    use std::os::unix::fs::symlink;
    let root = project("discover-source-link");
    fs::create_dir_all(root.join("source/src")).unwrap();
    fs::write(root.join("source/src/Outside.mr"), "return 0;").unwrap();
    symlink(root.join("source/src"), root.join("src")).unwrap();
    let (names, errors) = bounded(root.path());
    assert!(names.is_empty());
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].0, "MR0507");
}

#[cfg(unix)]
#[test]
fn the_project_root_and_the_folders_above_it_may_be_links() {
    use std::os::unix::fs::symlink;
    let root = project("discover-root-links");
    fs::create_dir_all(root.join("source/src")).unwrap();
    fs::write(root.join("source/src/Inside.mr"), "return 0;").unwrap();
    symlink(root.join("source"), root.join("alias")).unwrap();
    symlink(root.join("source"), root.join("above")).unwrap();
    for folder in [root.join("source"), root.join("alias"), root.join("above")] {
        let (names, errors) = bounded(&folder);
        assert_eq!(names, ["src/Inside.mr"], "{}", folder.display());
        assert!(
            errors.iter().all(|(code, _)| code != "MR0507"),
            "{}",
            folder.display()
        );
    }
    // The project itself is a real folder, reached through a linked folder above it.
    fs::create_dir_all(root.join("source/app/src")).unwrap();
    fs::write(root.join("source/app/src/Inside.mr"), "return 0;").unwrap();
    let (names, errors) = bounded(&root.join("alias/app"));
    assert_eq!(names, ["src/Inside.mr"]);
    assert!(errors.iter().all(|(code, _)| code != "MR0507"));
}

#[cfg(unix)]
#[test]
fn a_traverse_only_folder_above_the_project_root_is_accepted() {
    use std::os::unix::fs::PermissionsExt;
    if std::process::Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|out| out.stdout == b"0\n")
    {
        return;
    }
    let outer = project("discover-traverse-only");
    let root = outer.join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/Inside.mr"), "return 0;").unwrap();
    /// Gives the folder its normal mode back even when the test fails.
    struct Restore<'a>(&'a Path);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            fs::set_permissions(self.0, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let _restore = Restore(outer.path());
    fs::set_permissions(outer.path(), fs::Permissions::from_mode(0o311)).unwrap();
    let (names, errors) = bounded(&root);
    assert_eq!(names, ["src/Inside.mr"]);
    assert!(errors.iter().all(|(code, _)| code != "MR0507"));
}

/// Linux file systems take any byte but `/` and NUL in a name; APFS on macOS
/// refuses a name that is not valid UTF-8 (`EILSEQ`), so the file cannot be made.
#[cfg(target_os = "linux")]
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
fn a_source_directory_junction_is_refused() {
    let root = project("discover-junction");
    fs::create_dir(root.join("outside")).unwrap();
    fs::write(root.join("outside/Outside.mr"), "return 0;").unwrap();
    junction(&root.join("src"), &root.join("outside"));
    let (names, errors) = bounded(&root);
    assert!(names.is_empty());
    assert_eq!(errors, [("MR0507".to_owned(), "src".to_owned())]);
}

#[cfg(windows)]
#[test]
fn the_project_may_be_reached_through_a_junction_above_it() {
    let root = project("discover-junction-above");
    fs::create_dir_all(root.join("real/app/src")).unwrap();
    fs::write(root.join("real/app/src/Inside.mr"), "return 0;").unwrap();
    junction(&root.join("above"), &root.join("real"));
    let (names, errors) = bounded(&root.join("above/app"));
    assert_eq!(names, ["src/Inside.mr"]);
    assert!(
        errors.iter().all(|(code, _)| code != "MR0507"),
        "{errors:?}"
    );
}

#[cfg(windows)]
#[test]
fn the_project_folder_may_itself_be_a_junction() {
    let root = project("discover-junction-root");
    fs::create_dir_all(root.join("real/src")).unwrap();
    fs::write(root.join("real/src/Inside.mr"), "return 0;").unwrap();
    junction(&root.join("alias"), &root.join("real"));
    let (names, errors) = bounded(&root.join("alias"));
    assert_eq!(names, ["src/Inside.mr"]);
    assert!(
        errors.iter().all(|(code, _)| code != "MR0507"),
        "{errors:?}"
    );
}
