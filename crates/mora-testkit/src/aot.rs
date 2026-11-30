//! The AOT build of a run test (§20.1): the program is built ahead of time
//! with [`mora_driver::build`] and the toolchain of the development tree,
//! and its executable runs as a process of its own.

use std::fs;
use std::path::PathBuf;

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
    /// be created: the message names the
    /// missing files and gives the commands that install the toolchain.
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

    /// A new folder for the build of the case at `path` in `profile`:
    /// `<dir>/<path>-<profile>-<pid>`, `/` and `.mr` left out of the path,
    /// removed with what the build left in it when the guard drops. The
    /// process id keeps it apart from the folders of a suite running beside
    /// this one and of a run killed before it cleaned up.
    ///
    /// # Panics
    ///
    /// When the folder cannot be created, or something has its name: a
    /// build never runs in a folder it did not make.
    pub(crate) fn build_dir(&self, path: &str, profile: Profile) -> Scratch {
        let case = path
            .strip_suffix(".mr")
            .unwrap_or(path)
            .replace(['/', '\\'], "-");
        Scratch::new(&self.dir, &format!("{case}-{}", profile_name(profile)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_case_and_profile_builds_in_a_folder_of_its_own() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds");
        let aot = Aot::new(
            Toolchain::at("lib"),
            Target::host().unwrap(),
            dir.to_path_buf(),
        );
        let debug = aot.build_dir("tests/run/hello.mr", Profile::Debug);
        let release = aot.build_dir("tests/run/hello.mr", Profile::Release);
        let names = (debug.path().to_owned(), release.path().to_owned());
        drop((debug, release));
        let pid = std::process::id();
        assert_eq!(names.0, dir.join(format!("tests-run-hello-debug-{pid}")));
        assert_eq!(names.1, dir.join(format!("tests-run-hello-release-{pid}")));
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
    }
}
