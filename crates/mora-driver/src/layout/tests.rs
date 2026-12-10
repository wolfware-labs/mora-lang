use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use super::*;

#[test]
fn an_overlapping_publication_waits_for_the_first_writer() {
    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "layout-writer-lock");
    let first = Layout::prepare(&root, ProfileName::Dev, None).unwrap();
    let second = Layout::prepare(&root, ProfileName::Dev, None).unwrap();
    let stage = |layout: &Layout, value| {
        let work = layout.work_dir().unwrap();
        fs::write(work.path().join("app"), value).unwrap();
        fs::write(work.path().join("app.o"), value).unwrap();
        work
    };
    let mut first_work = stage(&first, b"one");
    let second_work = stage(&second, b"two");
    let output = first.output.join("app");
    let source = first_work.path().join("app");
    let lock = first.lock().unwrap();
    let (started, starting) = channel();
    let (published, publishing) = channel();

    std::thread::scope(|scope| {
        scope.spawn(move || {
            started.send(()).unwrap();
            second
                .publish(
                    second_work,
                    "app",
                    ObjectFormat::Elf,
                    Some(Artifact::Object),
                    false,
                )
                .unwrap();
            published.send(()).unwrap();
        });
        starting.recv().unwrap();
        let before = publishing.recv_timeout(Duration::from_millis(150));
        let written = first
            .install(
                &mut first_work,
                "app",
                Some(Artifact::Object),
                &source,
                &output,
            )
            .and_then(|()| fs::read(&output).map_err(|error| write_error(&output, error)));
        drop(lock);
        assert_eq!(written.unwrap(), b"one");
        assert_eq!(before, Err(RecvTimeoutError::Timeout));
        publishing.recv().unwrap();
        assert_eq!(fs::read(&output).unwrap(), b"two");
        assert_eq!(fs::read(output.with_extension("o")).unwrap(), b"two");
    });
}

#[cfg(unix)]
#[test]
fn publishing_refuses_a_linked_lock_file() {
    use std::os::unix::fs::symlink;

    let root = mora_test_support::Scratch::new(std::env::temp_dir(), "layout-linked-lock");
    let layout = Layout::prepare(&root, ProfileName::Dev, None).unwrap();
    let outside = root.join("outside");
    fs::write(&outside, b"untouched").unwrap();
    symlink(&outside, &layout.lock).unwrap();
    let work = layout.work_dir().unwrap();
    fs::write(work.path().join("app"), b"completed").unwrap();

    assert!(
        layout
            .publish(work, "app", ObjectFormat::Elf, None, false)
            .is_err()
    );
    assert!(!layout.output.join("app").exists());
    assert_eq!(fs::read(outside).unwrap(), b"untouched");
}
