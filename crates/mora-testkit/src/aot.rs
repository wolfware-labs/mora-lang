//! The AOT build of a run test (§20.1): the program is built ahead of time
//! with [`mora_driver::build`] and the toolchain of the development tree,
//! and its executable runs as a process of its own.

use std::fs;
use std::path::{Component, Path, PathBuf};

use mora_link::{Host, Toolchain};
use mora_target::Target;
use mora_test_support::Scratch;

use crate::Profile;
use crate::compiler::profile_name;

/// What the AOT backend builds with, and where.
pub struct Aot {
    /// The toolchain that links the executables.
    pub(crate) toolchain: Toolchain,
    /// The target the executables are built for, the host's.
    pub(crate) target: Target,
    /// The folder each build gets a folder of its own in.
    pub(crate) dir: PathBuf,
}

impl Aot {
    /// Builds for `target` with `toolchain`, each build in a new folder
    /// under `dir`.
    pub fn new(toolchain: Toolchain, target: Target, dir: PathBuf) -> Aot {
        Aot {
            toolchain,
            target,
            dir,
        }
    }

    /// Builds for the host's target with the development toolchain, which
    /// `cargo xtask sysroot` and `cargo xtask runtime` install into
    /// `<CARGO_TARGET_DIR, else <workspace>/target>/sysroot`, each build in a
    /// new folder under `dir`, which is created when missing.
    ///
    /// # Errors
    ///
    /// When the host has no built-in target, the linker driver cannot link
    /// for it, the toolchain lacks one of the files its links read (the
    /// linker, a start file, either build of the runtime of that target, its
    /// list of system libraries or one of those libraries), or `dir` cannot
    /// be created: the message names the missing files and gives the
    /// commands that install the toolchain.
    pub fn dev(dir: PathBuf) -> Result<Aot, String> {
        let target = Target::host().map_err(|error| error.to_string())?;
        let host = Host {
            sdk: None,
            windows: cfg!(windows),
        };
        let lib = mora_test_support::dev_toolchain(&target.name, &target.triple, |lib| {
            mora_link::toolchain_files(lib, &target, &host).map_err(|error| error.to_string())
        })?;
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Aot::new(Toolchain::at(lib), target, dir))
    }

    /// A new folder for the build of the case at `path`, relative to the
    /// tree, in `profile`: `<dir>/<case>-<profile>-<pid>`, removed with what
    /// the build left in it when the guard drops. `<case>` is `path` without
    /// `.mr`, each `+` written `++` and each separator `+_`, so two cases
    /// never share a folder and none is left behind. Not `%`: `ld.lld`
    /// replaces each `%` of its output path with a random character when it
    /// names the file it writes first. The process id keeps it apart from
    /// the folders of a suite running beside this one and of a run killed
    /// before it cleaned up.
    ///
    /// # Panics
    ///
    /// When `path` is not a path inside the tree (it is empty or absolute,
    /// starts with `.`, or holds `..`), when the folder cannot be created,
    /// or when something has its name: a build never runs in a folder it did
    /// not make.
    pub(crate) fn build_dir(&self, path: &str, profile: Profile) -> Scratch {
        let case = Path::new(path.strip_suffix(".mr").unwrap_or(path));
        let parts: Vec<String> = case
            .components()
            .map(|component| match component {
                Component::Normal(part) => part.to_string_lossy().replace('+', "++"),
                _ => panic!("not a case path inside the tree: {path:?}"),
            })
            .collect();
        assert!(
            !parts.is_empty(),
            "not a case path inside the tree: {path:?}"
        );
        let case = parts.join("+_");
        Scratch::new(&self.dir, &format!("{case}-{}", profile_name(profile)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_case_and_profile_builds_in_a_folder_of_its_own() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds");
        let aot = aot_in(&dir);
        let debug = aot.build_dir("tests/run/hello.mr", Profile::Debug);
        let release = aot.build_dir("tests/run/hello.mr", Profile::Release);
        let names = (debug.path().to_owned(), release.path().to_owned());
        drop((debug, release));
        let pid = std::process::id();
        assert_eq!(names.0, dir.join(format!("tests+_run+_hello-debug-{pid}")));
        assert_eq!(
            names.1,
            dir.join(format!("tests+_run+_hello-release-{pid}"))
        );
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
    }

    /// An AOT backend whose builds go under `dir`.
    fn aot_in(dir: &Scratch) -> Aot {
        Aot::new(
            Toolchain::at("lib"),
            Target::host().unwrap(),
            dir.to_path_buf(),
        )
    }

    /// Case paths that only a separator tells apart build in different
    /// folders, which exist at once.
    #[test]
    fn case_paths_that_differ_by_a_separator_build_apart() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds-apart");
        let aot = aot_in(&dir);
        let flat = aot.build_dir("tests/run/a-b.mr", Profile::Debug);
        let nested = aot.build_dir("tests/run/a/b.mr", Profile::Debug);
        // Names that spell the escape of a separator, and of the escape.
        let spelled = aot.build_dir("tests/run/a+_b.mr", Profile::Debug);
        let plus = aot.build_dir("tests/run/a+/b.mr", Profile::Debug);
        let after = aot.build_dir("tests/run/a/+b.mr", Profile::Debug);
        let builds = [&flat, &nested, &spelled, &plus, &after];
        for (at, build) in builds.iter().enumerate() {
            assert!(build.is_dir(), "{build:?}");
            assert!(
                builds[at + 1..]
                    .iter()
                    .all(|other| other.path() != build.path()),
                "{builds:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "not a case path inside the tree")]
    fn a_case_path_that_leaves_the_tree_is_refused() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds-up");
        let _build = aot_in(&dir).build_dir("tests/../../x.mr", Profile::Debug);
    }

    #[test]
    #[should_panic(expected = "not a case path inside the tree")]
    fn an_empty_case_path_is_refused() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds-empty");
        let _build = aot_in(&dir).build_dir(".mr", Profile::Debug);
    }

    #[test]
    #[should_panic(expected = "not a case path inside the tree")]
    fn a_case_path_that_starts_with_this_folder_is_refused() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds-here");
        let _build = aot_in(&dir).build_dir("./x.mr", Profile::Debug);
    }

    #[test]
    #[should_panic(expected = "not a case path inside the tree")]
    fn an_absolute_case_path_is_refused() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds-root");
        let absolute = std::env::temp_dir().join("x.mr");
        let _build = aot_in(&dir).build_dir(absolute.to_str().unwrap(), Profile::Debug);
    }
}
