#![allow(clippy::unwrap_used)]

use std::fs;

use mora_driver::{Artifact, BuildFolders, ProfileName, Sidecars, WorkFolder};
use mora_target::ObjectFormat;
use mora_test_support::Scratch;

fn project(name: &str) -> Scratch {
    Scratch::resolved(env!("CARGO_TARGET_TMPDIR"), name)
}

#[test]
fn artifact_paths_are_scoped_to_target_and_the_requested_profile() {
    let root = project("build-folders-target-path");
    for (profile, target, format, expected) in [
        (ProfileName::Dev, None, ObjectFormat::Elf, "target/dev/app"),
        (
            ProfileName::Release,
            Some("custom"),
            ObjectFormat::Coff,
            "target/custom/release/app.exe",
        ),
    ] {
        let folders = BuildFolders::prepare(&root, profile, target).unwrap();
        let work: WorkFolder = folders.work_folder().unwrap();
        assert!(work.path().starts_with(root.join("target/mora/tmp")));
        let artifact = Artifact::Executable(format);
        fs::write(work.path().join(artifact.file_name("app")), b"program").unwrap();
        let build = folders
            .publish(work, "app", format, Sidecars::default())
            .unwrap();
        let executable = build.output();
        assert_eq!(executable, root.join(expected));
        assert_eq!(fs::read(executable).unwrap(), b"program");
    }
    let top_level: Vec<_> = fs::read_dir(root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(top_level, ["target"]);
}

#[test]
fn a_failed_build_leaves_the_previous_executable_and_cleans_its_work() {
    let root = project("build-folders-previous-output");
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let original = root.join("target/dev/app");
    fs::write(&original, b"previous").unwrap();
    let work = folders.work_folder().unwrap();
    let owned = work.path().to_owned();
    fs::write(owned.join("partial.o"), b"partial").unwrap();
    assert!(
        folders
            .publish(work, "app", ObjectFormat::Elf, Sidecars::default())
            .is_err()
    );
    assert_eq!(fs::read(original).unwrap(), b"previous");
    assert!(!owned.exists());
}

#[test]
fn parallel_builds_keep_distinct_work_and_replace_completed_executables() {
    let root = project("build-folders-parallel");
    let barrier = std::sync::Barrier::new(2);
    let output = std::thread::scope(|scope| {
        let build = |content| {
            let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
            let work = folders.work_folder().unwrap();
            let path = work.path().to_owned();
            fs::write(path.join("app"), content).unwrap();
            barrier.wait();
            assert_eq!(fs::read(path.join("app")).unwrap(), content);
            folders
                .publish(work, "app", ObjectFormat::Elf, Sidecars::default())
                .unwrap();
            path
        };
        let one = scope.spawn(move || build(b"one"));
        let two = scope.spawn(move || build(b"two"));
        [one.join().unwrap(), two.join().unwrap()]
    });
    assert_ne!(output[0], output[1]);
    assert!(output.iter().all(|path| !path.exists()));
    let installed = fs::read(root.join("target/dev/app")).unwrap();
    assert!(installed == b"one" || installed == b"two");
}

#[test]
fn invalid_joined_names_are_refused() {
    let root = project("build-folders-invalid-name");
    for target in ["../outside", "C:outside", "readonly/inner", "con"] {
        assert!(
            BuildFolders::prepare(&root, ProfileName::Dev, Some(target)).is_err(),
            "{target}"
        );
    }
    assert!(!root.join("target").exists());
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    let work = folders.work_folder().unwrap();
    let error = folders
        .publish(work, "../outside", ObjectFormat::Elf, Sidecars::default())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("invalid project name \"../outside\"")
    );
}

#[cfg(unix)]
#[test]
fn linked_output_folders_are_refused() {
    use std::os::unix::fs::symlink;

    for (name, link) in [
        ("build-folders-linked-target", "target"),
        ("build-folders-linked-profile", "target/dev"),
        ("build-folders-linked-internal", "target/mora"),
        ("build-folders-linked-work", "target/mora/tmp"),
    ] {
        let root = project(name);
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let linked = root.join(link);
        fs::create_dir_all(linked.parent().unwrap()).unwrap();
        symlink(&outside, linked).unwrap();
        assert!(
            BuildFolders::prepare(&root, ProfileName::Dev, None).is_err(),
            "{link}"
        );
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}

#[cfg(unix)]
#[test]
fn publishing_replaces_a_final_symlink_without_following_it() {
    use std::os::unix::fs::symlink;

    let root = project("build-folders-linked-file");
    let outside = root.join("outside");
    fs::write(&outside, b"outside").unwrap();
    let folders = BuildFolders::prepare(&root, ProfileName::Dev, None).unwrap();
    symlink(&outside, root.join("target/dev/app")).unwrap();
    let work = folders.work_folder().unwrap();
    fs::write(work.path().join("app"), b"complete").unwrap();
    let build = folders
        .publish(work, "app", ObjectFormat::Elf, Sidecars::default())
        .unwrap();
    let output = build.output();
    assert!(!output.symlink_metadata().unwrap().is_symlink());
    assert_eq!(fs::read(output).unwrap(), b"complete");
    assert_eq!(fs::read(outside).unwrap(), b"outside");
}

#[test]
fn build_folders_accept_the_same_target_names_as_target_descriptions() {
    let root = project("build-folders-target-names");
    let description = include_str!("../../../targets/x86_64-linux.toml");
    let original = "name = \"x86_64-linux\"";
    assert!(description.contains(original));
    for name in [
        "abc_64-custom",
        "0",
        "mine_",
        "",
        "_name",
        "UPPER",
        "con",
        "bad.name",
        "a/b",
        &"x".repeat(65),
    ] {
        let text = description.replace(original, &format!("name = {name:?}"));
        let valid = mora_target::Target::parse(&text).is_ok();
        let folders = BuildFolders::prepare(&root, ProfileName::Dev, Some(name));
        assert_eq!(folders.is_ok(), valid, "{name:?}: {folders:?}");
    }
}

#[test]
fn overlapping_emitting_builds_publish_a_pair_from_the_same_build() {
    let root = project("build-folders-overlapping-outputs");
    let staged = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for content in [b"first", b"other"] {
            let root = &root;
            let staged = &staged;
            scope.spawn(move || {
                let folders = BuildFolders::prepare(root, ProfileName::Dev, None).unwrap();
                let work = folders.work_folder().unwrap();
                fs::write(work.path().join("app"), content).unwrap();
                fs::write(work.path().join("app.o"), content).unwrap();
                staged.wait();
                folders
                    .publish(
                        work,
                        "app",
                        ObjectFormat::Elf,
                        Sidecars::new([Artifact::Object]),
                    )
                    .unwrap();
            });
        }
    });
    let output = root.join("target/dev");
    assert_eq!(
        fs::read(output.join("app")).unwrap(),
        fs::read(output.join("app.o")).unwrap()
    );
}
