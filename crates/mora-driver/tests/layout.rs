#![allow(clippy::unwrap_used)]

use std::fs;

use mora_driver::{Artifact, Layout};
use mora_target::ObjectFormat;
use mora_test_support::Scratch;

fn project(name: &str) -> Scratch {
    Scratch::new(env!("CARGO_TARGET_TMPDIR"), name)
}

#[test]
fn artifact_paths_are_scoped_to_target_and_the_requested_profile() {
    let root = project("layout-target-path");
    for (profile, target, format, expected) in [
        ("dev", None, ObjectFormat::Elf, "target/dev/app"),
        (
            "release",
            Some("custom"),
            ObjectFormat::Coff,
            "target/custom/release/app.exe",
        ),
    ] {
        let layout = Layout::prepare(&root, profile, target).unwrap();
        let work = layout.work_dir().unwrap();
        assert!(work.path().starts_with(root.join("target/mora/tmp")));
        let artifact = Artifact::Executable(format);
        fs::write(work.path().join(artifact.file_name("app")), b"program").unwrap();
        let executable = layout.publish(&work, "app", artifact).unwrap();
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
    let root = project("layout-previous-output");
    let layout = Layout::prepare(&root, "dev", None).unwrap();
    let artifact = Artifact::Executable(ObjectFormat::Elf);
    let original = root.join("target/dev/app");
    fs::write(&original, b"previous").unwrap();
    let work = layout.work_dir().unwrap();
    let owned = work.path().to_owned();
    fs::write(owned.join("partial.o"), b"partial").unwrap();
    assert!(layout.publish(&work, "app", artifact).is_err());
    assert_eq!(fs::read(original).unwrap(), b"previous");
    drop(work);
    assert!(!owned.exists());
}

#[test]
fn parallel_builds_keep_distinct_work_and_replace_completed_executables() {
    let root = project("layout-parallel");
    let barrier = std::sync::Barrier::new(2);
    let output = std::thread::scope(|scope| {
        let build = |content| {
            let layout = Layout::prepare(&root, "dev", None).unwrap();
            let work = layout.work_dir().unwrap();
            let path = work.path().to_owned();
            fs::write(path.join("app"), content).unwrap();
            barrier.wait();
            assert_eq!(fs::read(path.join("app")).unwrap(), content);
            layout
                .publish(&work, "app", Artifact::Executable(ObjectFormat::Elf))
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
    let root = project("layout-invalid-name");
    for target in ["../outside", "C:outside", "readonly/inner", "con"] {
        assert!(
            Layout::prepare(&root, "dev", Some(target)).is_err(),
            "{target}"
        );
    }
    assert!(!root.join("target").exists());
    let layout = Layout::prepare(&root, "dev", None).unwrap();
    let work = layout.work_dir().unwrap();
    assert!(
        layout
            .publish(&work, "../outside", Artifact::Executable(ObjectFormat::Elf))
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn linked_output_directories_are_refused() {
    use std::os::unix::fs::symlink;

    for (name, link) in [
        ("layout-linked-target", "target"),
        ("layout-linked-profile", "target/dev"),
        ("layout-linked-internal", "target/mora"),
        ("layout-linked-work", "target/mora/tmp"),
    ] {
        let root = project(name);
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let linked = root.join(link);
        fs::create_dir_all(linked.parent().unwrap()).unwrap();
        symlink(&outside, linked).unwrap();
        assert!(Layout::prepare(&root, "dev", None).is_err(), "{link}");
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}

#[cfg(unix)]
#[test]
fn publishing_replaces_a_final_symlink_without_following_it() {
    use std::os::unix::fs::symlink;

    let root = project("layout-linked-file");
    let outside = root.join("outside");
    fs::write(&outside, b"outside").unwrap();
    let layout = Layout::prepare(&root, "dev", None).unwrap();
    symlink(&outside, root.join("target/dev/app")).unwrap();
    let work = layout.work_dir().unwrap();
    fs::write(work.path().join("app"), b"complete").unwrap();
    let output = layout
        .publish(&work, "app", Artifact::Executable(ObjectFormat::Elf))
        .unwrap();
    assert!(!output.symlink_metadata().unwrap().is_symlink());
    assert_eq!(fs::read(output).unwrap(), b"complete");
    assert_eq!(fs::read(outside).unwrap(), b"outside");
}
