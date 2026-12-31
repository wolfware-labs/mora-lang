use std::fs;
use std::io::{self, Read};

use mora_test_support::Scratch;

use super::{Directory, MAX_TREE_DEPTH, read_bounded};

/// A chain of `levels` folders named `d` under `root/name`, with a file at
/// the bottom; returns the bottom folder.
fn nested(root: &std::path::Path, name: &str, levels: usize) -> std::path::PathBuf {
    let mut bottom = root.join(name);
    for _ in 0..levels {
        bottom.push("d");
    }
    fs::create_dir_all(&bottom).unwrap();
    fs::write(bottom.join("file"), "x").unwrap();
    bottom
}

/// The identity of the folder `name` of `dir`, as a caller that made or
/// judged it holds it.
fn id_of(dir: &Directory, name: &str) -> super::EntryId {
    dir.open_dir(name.as_ref()).unwrap().id().unwrap()
}

#[test]
fn a_folder_has_one_identity_however_it_is_opened() {
    let root = Scratch::in_temp("folder-identity");
    fs::create_dir(root.join("a")).unwrap();
    fs::create_dir(root.join("b")).unwrap();
    let dir = Directory::root(&root).unwrap();
    let by_name = id_of(&dir, "a");
    assert_eq!(
        Directory::root(&root.join("a")).unwrap().id().unwrap(),
        by_name
    );
    assert_ne!(id_of(&dir, "b"), by_name);
}

#[test]
fn a_child_folder_opens_only_while_it_is_the_one_held() {
    let root = Scratch::in_temp("open-dir-if");
    let dir = Directory::root(&root).unwrap();
    fs::create_dir(root.join("work")).unwrap();
    let held = id_of(&dir, "work");
    let open = |name: &str| dir.open_dir_if(name.as_ref(), held);
    assert_eq!(open("work").unwrap().id().unwrap(), held);

    fs::rename(root.join("work"), root.join("moved")).unwrap();
    assert_eq!(open("work").unwrap_err().kind(), io::ErrorKind::NotFound);
    fs::create_dir(root.join("work")).unwrap();
    let error = open("work").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert_eq!(
        error.to_string(),
        "the name no longer refers to the folder that was checked"
    );
    fs::write(root.join("file"), b"data").unwrap();
    assert_eq!(
        open("file").unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn a_path_of_folders_opens_part_by_part() {
    let root = Scratch::in_temp("open-path");
    fs::create_dir_all(root.join("a/b")).unwrap();
    let open = |parts: &[&str]| Directory::root(&root).unwrap().open_path(parts);
    let nested = Directory::root(&root.join("a/b")).unwrap();
    assert_eq!(
        open(&["a", "b"]).unwrap().id().unwrap(),
        nested.id().unwrap()
    );
    let dir = Directory::root(&root).unwrap();
    assert_eq!(open(&[]).unwrap().id().unwrap(), dir.id().unwrap());
    assert!(matches!(
        open(&["a", "missing"]),
        Err(super::OpenProblem::Io(error)) if error.kind() == io::ErrorKind::NotFound
    ));

    #[cfg(unix)]
    {
        fs::rename(root.join("a"), root.join("moved")).unwrap();
        std::os::unix::fs::symlink("moved", root.join("a")).unwrap();
        assert!(matches!(
            open(&["a", "b"]),
            Err(super::OpenProblem::NonRegular)
        ));
    }
}

#[test]
fn a_made_folder_is_handed_back_empty() {
    let root = Scratch::in_temp("create-dir-handle");
    let dir = Directory::root(&root).unwrap();
    let made = dir.create_dir("1-0".as_ref()).unwrap();
    assert!(made.entries().unwrap().next().is_none());
    assert_eq!(made.id().unwrap(), id_of(&dir, "1-0"));
}

/// Between making a folder and opening it (Unix gives no handle for a new
/// folder), another could rename a kept folder onto the new name; a folder
/// that is not empty is not the one just made, and is left as it is.
#[cfg(unix)]
#[test]
fn a_folder_swapped_in_for_a_new_one_is_not_taken_for_it() {
    let root = Scratch::in_temp("create-dir-swapped");
    let dir = Directory::root(&root).unwrap();
    fs::create_dir(root.join("1-0")).unwrap();
    fs::write(root.join("1-0/.previous"), b"backup").unwrap();
    // The kind `BuildFolders::work_folder` reads as "take the next name".
    let error = dir.open_created_dir("1-0".as_ref()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(root.join("1-0/.previous")).unwrap(), b"backup");
}

#[test]
fn a_folder_renamed_into_the_name_is_not_removed_in_place_of_the_one_judged() {
    let root = Scratch::in_temp("remove-tree-identity");
    fs::create_dir(root.join("work")).unwrap();
    let dir = Directory::root(&root).unwrap();
    let judged = id_of(&dir, "work");
    // The folder judged moves away, and another takes its name.
    fs::rename(root.join("work"), root.join("moved")).unwrap();
    let other = nested(&root, "work", 1);
    let error = dir.remove_tree("work".as_ref(), judged).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the name no longer refers to the folder that was checked"
    );
    assert!(other.join("file").exists());
    // Under its own identity, the folder the name refers to is removed.
    let moved = id_of(&dir, "moved");
    dir.remove_tree("moved".as_ref(), moved).unwrap();
    assert!(!root.join("moved").exists());
}

#[test]
fn an_empty_folder_renamed_into_the_name_is_not_removed_in_place_of_the_one_judged() {
    let root = Scratch::in_temp("remove-empty-dir-if");
    let dir = Directory::root(&root).unwrap();
    fs::create_dir(root.join("work")).unwrap();
    let judged = id_of(&dir, "work");
    fs::rename(root.join("work"), root.join("moved")).unwrap();
    fs::create_dir(root.join("work")).unwrap();
    let error = dir
        .remove_empty_dir_if("work".as_ref(), judged)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the name no longer refers to the folder that was checked"
    );
    assert!(root.join("work").exists());
    dir.remove_empty_dir_if("moved".as_ref(), judged).unwrap();
    assert!(!root.join("moved").exists());
}

#[test]
fn a_tree_with_a_read_only_file_is_removed() {
    let root = Scratch::in_temp("remove-tree-read-only");
    let file = nested(&root, "tree", 1).join("file");
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    let dir = Directory::root(&root).unwrap();
    dir.remove_tree("tree".as_ref(), id_of(&dir, "tree"))
        .unwrap();
    assert!(!root.join("tree").exists());
}

#[test]
fn a_tree_whose_file_is_still_open_elsewhere_is_removed() {
    let root = Scratch::in_temp("remove-tree-open-file");
    let file = nested(&root, "tree", 1).join("file");
    // Opened as a virus scanner opens a fresh file, sharing delete.
    let held = fs::File::open(&file).unwrap();
    let dir = Directory::root(&root).unwrap();
    dir.remove_tree("tree".as_ref(), id_of(&dir, "tree"))
        .unwrap();
    assert!(!root.join("tree").exists());
    drop(held);
}

#[test]
fn a_tree_is_removed_down_to_the_depth_bound_and_refused_below_it() {
    let root = Scratch::in_temp("remove-tree-depth");
    nested(&root, "shallow", MAX_TREE_DEPTH);
    let deep = nested(&root, "deep", MAX_TREE_DEPTH + 1);
    let dir = Directory::root(&root).unwrap();
    dir.remove_tree("shallow".as_ref(), id_of(&dir, "shallow"))
        .unwrap();
    assert!(!root.join("shallow").exists());
    let error = dir
        .remove_tree("deep".as_ref(), id_of(&dir, "deep"))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    // The walk stops before it removes anything below the bound.
    assert!(deep.join("file").exists());
}

#[test]
fn a_reader_is_not_read_at_all_when_metadata_is_over_the_limit() {
    struct NeverRead;
    impl Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("an oversized file must not be read");
        }
    }
    assert!(matches!(
        read_bounded(NeverRead, 1 << 32, u32::MAX.into()),
        Err(super::ReadProblem::Refused(super::Refusal::TooLong(
            4_294_967_296
        )))
    ));
    assert!(matches!(
        read_bounded(NeverRead, 1025, 1024),
        Err(super::ReadProblem::Refused(super::Refusal::TooLong(1025)))
    ));
}

#[test]
fn a_file_that_grew_during_the_read_is_still_bounded() {
    assert_eq!(read_bounded(&b"1234"[..], 1, 4).unwrap(), b"1234");
    assert!(matches!(
        read_bounded(&b"123456789"[..], 1, 4),
        Err(super::ReadProblem::Refused(super::Refusal::TooLong(5)))
    ));
}

#[test]
fn a_reader_whose_size_is_exactly_the_limit_is_read() {
    assert_eq!(read_bounded(&b"1234"[..], 4, 4).unwrap(), b"1234");
}

#[cfg(unix)]
#[test]
fn a_read_failure_from_a_real_handle_keeps_the_io_error() {
    let root = Scratch::in_temp("a-directory-read");
    let dir = fs::File::open(root.path()).unwrap();
    let error = read_bounded(dir, 0, 8).unwrap_err();
    assert!(
        matches!(error, super::ReadProblem::Io(error) if error.kind() == io::ErrorKind::IsADirectory)
    );
}

mod make_unique {
    use super::super::make_unique;
    use std::io::{self, ErrorKind};

    #[test]
    fn only_collisions_retry_and_the_bound_is_exact() {
        let mut attempts = 0;
        let result = make_unique(
            3,
            || Ok("taken"),
            |_| {
                attempts += 1;
                Err::<(), _>(io::Error::from(ErrorKind::AlreadyExists))
            },
        );
        assert_eq!(result.unwrap(), None);
        assert_eq!(attempts, 3);
    }

    #[test]
    fn a_name_error_stops_before_creation() {
        let mut attempts = 0;
        let result = make_unique(
            3,
            || {
                attempts += 1;
                Err::<String, _>(io::Error::from(ErrorKind::AlreadyExists))
            },
            |_| -> io::Result<()> { panic!("cannot create without a name") },
        );
        assert_eq!(result.unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!(attempts, 1);
    }

    #[test]
    fn another_create_error_stops_immediately() {
        let mut attempts = 0;
        let result = make_unique(
            3,
            || Ok("denied"),
            |_| {
                attempts += 1;
                Err::<(), _>(io::Error::from(ErrorKind::PermissionDenied))
            },
        );
        assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(attempts, 1);
    }

    #[test]
    fn a_later_success_returns_the_matching_name_and_value() {
        let mut next = 0;
        let made = make_unique(
            3,
            || {
                next += 1;
                Ok(next.to_string())
            },
            |name| {
                if name == "1" {
                    Err(io::Error::from(ErrorKind::AlreadyExists))
                } else {
                    Ok(42)
                }
            },
        );
        assert_eq!(made.unwrap(), Some(("2".to_owned(), 42)));
        assert_eq!(next, 2);
    }
}

#[test]
fn a_root_is_an_absolute_path_without_parent_components() {
    let scratch = Scratch::in_temp("root-precondition");
    let up = crate::test_support::with_parent_component(&scratch);
    let cases = [
        std::path::Path::new("."),
        std::path::Path::new("src"),
        up.as_path(),
        std::path::Path::new("relative"),
        std::path::Path::new("/a/../b"),
    ];
    for path in cases {
        let refused = Directory::root(path);
        assert!(
            matches!(&refused, Err(super::OpenProblem::Io(error))
                if error.kind() == io::ErrorKind::InvalidInput
                    && error.to_string() == "expected an absolute directory path without parent components"),
            "{}: {refused:?}",
            path.display()
        );
    }
    assert!(Directory::root(&scratch).is_ok());
}
