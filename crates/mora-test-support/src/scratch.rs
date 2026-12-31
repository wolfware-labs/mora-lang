//! A folder of one test's own.

use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// Lowers the mode of a folder or file for a test and gives the old mode back
/// when it drops, a panic of the test included.
///
/// Declare it after the [`Scratch`] that holds the path: values drop in the
/// reverse order, so the mode is back before the folder is removed, and a
/// test that fails midway still leaves a tree that can be deleted.
#[cfg(unix)]
#[derive(Debug)]
pub struct ModeGuard {
    path: PathBuf,
    original: fs::Permissions,
}

#[cfg(unix)]
impl ModeGuard {
    /// Sets the mode of `path` to `mode`, keeping the old one.
    ///
    /// # Panics
    ///
    /// When the mode of `path` cannot be read or set.
    pub fn set(path: impl AsRef<Path>, mode: u32) -> ModeGuard {
        use std::os::unix::fs::PermissionsExt;

        let path = path.as_ref().to_owned();
        let original = fs::metadata(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
            .permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        ModeGuard { path, original }
    }
}

#[cfg(unix)]
impl Drop for ModeGuard {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, self.original.clone());
    }
}

/// A new, empty folder of one test's own, removed with what it holds when
/// the value drops, a panic of the test included.
///
/// It is always made by an exclusive create, which fails when the name is
/// taken, so a test never works in, or removes, a folder it did not make.
#[derive(Debug)]
pub struct Scratch(PathBuf);

impl Scratch {
    /// The folder `<parent>/<name>-<pid>` of this process, `parent` made
    /// when missing.
    ///
    /// # Panics
    ///
    /// When `parent` or the folder cannot be created, the folder exists, or
    /// `name` holds a character Windows rejects in a file name (`<>:"/\|?*`,
    /// or a control character), so a name built with `{:?}` of a struct
    /// fails on Linux as it would on Windows.
    pub fn new(parent: impl AsRef<Path>, name: &str) -> Scratch {
        assert!(
            !name
                .chars()
                .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c)),
            "{name:?} is not a name every platform accepts"
        );
        let parent = parent.as_ref();
        Self::make_parent(parent);
        Scratch::create(parent.join(format!("{name}-{}", std::process::id())))
    }

    fn make_parent(parent: &Path) {
        fs::create_dir_all(parent).unwrap_or_else(|error| panic!("{}: {error}", parent.display()));
    }

    /// Creates a scratch folder under the resolved system temporary directory.
    ///
    /// # Panics
    ///
    /// When the temporary directory cannot be resolved or the folder cannot be created.
    pub fn in_temp(name: &str) -> Scratch {
        Self::resolved(std::env::temp_dir(), name)
    }

    /// Creates a scratch folder under the resolved path of `parent`, making
    /// the parent first if it is missing.
    ///
    /// # Panics
    ///
    /// When `parent` cannot be created or resolved, or [`Scratch::new`] panics.
    pub fn resolved(parent: impl AsRef<Path>, name: &str) -> Scratch {
        let parent = parent.as_ref();
        Self::make_parent(parent);
        let resolved = parent
            .canonicalize()
            .unwrap_or_else(|error| panic!("{}: {error}", parent.display()));
        Scratch::new(resolved, name)
    }

    /// The folder `dir`, which must not exist; its parent must.
    ///
    /// # Panics
    ///
    /// When the folder cannot be created, or exists: something else made
    /// it, or a test that stopped before it cleaned up left it.
    fn create(dir: PathBuf) -> Scratch {
        // Fails when the name is taken.
        fs::create_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
        Scratch(dir)
    }

    /// The folder's path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Makes `link` a junction to the folder `target`.
#[cfg(windows)]
pub fn junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .unwrap_or_else(|error| panic!("cannot start mklink: {error}"));
    assert!(status.success());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A parent folder of these tests' own, under the system's temporary
    /// folder, which unit tests have no cargo folder for.
    fn parent(name: &str) -> Scratch {
        Scratch::new(std::env::temp_dir(), &format!("mora-test-support-{name}"))
    }

    #[cfg(unix)]
    #[test]
    fn a_mode_comes_back_when_the_test_panics() {
        let parent = parent("mode-guard");
        let path = parent.join("case");
        let inner = path.join("inner");
        let ended = std::panic::catch_unwind(|| {
            let dir = Scratch::create(path.clone());
            fs::create_dir(dir.join("inner")).unwrap();
            let _guard = ModeGuard::set(&*dir, 0o0);
            panic!("the test fails");
        });
        assert!(ended.is_err());
        // The folder and what it held are gone, so the mode was given back.
        assert!(!inner.exists());
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_guard_whose_path_is_gone_drops_quietly() {
        let parent = parent("mode-guard-gone");
        let file = parent.join("file");
        fs::write(&file, "x").unwrap();
        let guard = ModeGuard::set(&file, 0o0);
        fs::remove_file(&file).unwrap();
        drop(guard);
        assert!(!file.exists());
    }

    #[test]
    #[should_panic(expected = "not a name every platform accepts")]
    fn a_name_windows_rejects_is_refused_on_every_platform() {
        let parent = parent("refused");
        let _ = Scratch::new(&*parent, "imports-Profile { name: Dev }");
    }

    #[test]
    fn a_scratch_folder_is_new_empty_and_named_for_the_process() {
        let parent = parent("named");
        let dir = Scratch::new(parent.join("made"), "case");
        assert_eq!(
            dir.path(),
            parent
                .join("made")
                .join(format!("case-{}", std::process::id()))
        );
        assert!(dir.is_dir());
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
    }

    #[test]
    fn a_resolved_scratch_folder_uses_the_canonical_path_of_a_new_parent() {
        let parent = parent("resolved");
        let dir = Scratch::resolved(parent.join("missing").join("..").join("made"), "case");
        assert!(
            !dir.path()
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        );
        assert_eq!(
            dir.path(),
            parent
                .canonicalize()
                .unwrap()
                .join("made")
                .join(format!("case-{}", std::process::id()))
        );
        assert!(dir.is_dir());
    }

    #[test]
    fn a_scratch_folder_goes_with_what_it_holds() {
        let parent = parent("dropped");
        let dir = Scratch::create(parent.join("case"));
        fs::create_dir(dir.join("inner")).unwrap();
        fs::write(dir.join("inner/file"), "x").unwrap();
        drop(dir);
        assert_eq!(fs::read_dir(&*parent).unwrap().count(), 0);
    }

    #[test]
    fn a_scratch_folder_goes_when_its_test_panics() {
        let parent = parent("panicked");
        let path = parent.join("case");
        let ended = std::panic::catch_unwind(|| {
            let _dir = Scratch::create(path.clone());
            panic!("the test fails");
        });
        assert!(ended.is_err());
        assert!(!path.exists());
    }

    #[test]
    fn a_taken_name_is_never_reused() {
        let parent = parent("taken");
        let path = parent.join("case");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("kept"), "x").unwrap();
        let taken = std::panic::catch_unwind(|| Scratch::create(path.clone()));
        let message = *taken.unwrap_err().downcast::<String>().unwrap();
        assert!(
            message.starts_with(&path.display().to_string()),
            "{message}"
        );
        assert!(path.join("kept").is_file(), "the other folder was emptied");
    }
}
