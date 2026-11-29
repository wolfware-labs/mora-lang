//! The AOT build of a run test (§20.1): the program is built ahead of time
//! with [`mora_driver::build`] and the toolchain of the development tree,
//! and its executable runs as a process of its own.

use std::fs;
use std::path::{Path, PathBuf};

use mora_link::Toolchain;
use mora_target::Target;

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
    /// When the host has no built-in target, the toolchain lacks its linker
    /// or the runtime of that target, or `dir` cannot be created: the
    /// message gives the commands that install the toolchain.
    pub fn dev(dir: PathBuf) -> Result<Aot, String> {
        let target = Target::host().map_err(|error| error.to_string())?;
        let toolchain = dev_toolchain(&dev_target_dir().join("sysroot"), &target)?;
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Aot::new(toolchain, target, dir))
    }

    /// A new folder for the build of the case at `path` in `profile`:
    /// `<dir>/<path>-<profile>`, `/` and `.mr` left out of the path, removed
    /// with what the build left in it when the guard drops.
    ///
    /// # Panics
    ///
    /// When the folder cannot be created, or something has its name, as a
    /// build that stopped before it cleaned up leaves: a build never runs in
    /// a folder it did not make.
    pub(crate) fn build_dir(&self, path: &str, profile: Profile) -> BuildDir {
        let case = path
            .strip_suffix(".mr")
            .unwrap_or(path)
            .replace(['/', '\\'], "-");
        let dir = self.dir.join(format!("{case}-{}", profile_name(profile)));
        // A new folder of our own: fails if the name is already taken.
        fs::create_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
        BuildDir(dir)
    }
}

/// The folder of one build, removed on drop.
pub(crate) struct BuildDir(PathBuf);

impl BuildDir {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for BuildDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The cargo target directory of the workspace: `CARGO_TARGET_DIR` as the
/// tests run, against the workspace root when relative, else
/// `<workspace>/target`. A copy of the rule of xtask's `paths::target_dir`,
/// which installs the toolchain there; mora-driver's and mora-link's tests
/// hold the others, since none of them may depend on xtask.
fn dev_target_dir() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.join(std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()))
}

/// The toolchain at `lib`, when it holds the linker (`ld/`) and the
/// runtime of `target` (`rt/<target>/`).
fn dev_toolchain(lib: &Path, target: &Target) -> Result<Toolchain, String> {
    if lib.join("ld").is_dir() && lib.join("rt").join(&target.name).is_dir() {
        return Ok(Toolchain::at(lib));
    }
    Err(format!(
        "no development toolchain for {} in {}; run `rustup target add {} && cargo xtask sysroot && cargo xtask runtime`",
        target.name,
        lib.display(),
        target.triple
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_toolchain_names_the_commands_that_install_it() {
        let target = Target::host().unwrap();
        let problem = dev_toolchain(Path::new("/nonexistent/sysroot"), &target).unwrap_err();
        assert_eq!(
            problem,
            format!(
                "no development toolchain for {} in /nonexistent/sysroot; run `rustup target add {} \
                 && cargo xtask sysroot && cargo xtask runtime`",
                target.name, target.triple
            )
        );
    }

    #[test]
    fn a_toolchain_without_the_target_s_runtime_is_missing() {
        let mut names = mora_target::builtin_names();
        let with = Target::builtin(names.next().unwrap()).unwrap();
        let without = Target::builtin(names.next().unwrap()).unwrap();
        let lib = std::env::temp_dir().join(format!("mora-testkit-{}-no-rt", std::process::id()));
        // A new folder of our own: fails if the name is already taken.
        fs::create_dir(&lib).unwrap_or_else(|error| panic!("{}: {error}", lib.display()));
        fs::create_dir_all(lib.join("ld")).unwrap();
        fs::create_dir_all(lib.join("rt").join(&with.name)).unwrap();
        let found = (dev_toolchain(&lib, &with), dev_toolchain(&lib, &without));
        fs::remove_dir(lib.join("ld")).unwrap();
        let no_linker = dev_toolchain(&lib, &with);
        fs::remove_dir_all(&lib).unwrap();
        assert_eq!(found.0.unwrap(), Toolchain::at(&lib));
        assert!(found.1.is_err());
        assert!(no_linker.is_err());
    }

    #[test]
    fn each_case_and_profile_builds_in_a_folder_of_its_own() {
        let dir = std::env::temp_dir().join(format!("mora-testkit-{}-builds", std::process::id()));
        // A new folder of our own: fails if the name is already taken.
        fs::create_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
        let aot = Aot::new(Toolchain::at("lib"), Target::host().unwrap(), dir.clone());
        let debug = aot.build_dir("tests/run/hello.mr", Profile::Debug);
        let release = aot.build_dir("tests/run/hello.mr", Profile::Release);
        let names = (debug.path().to_owned(), release.path().to_owned());
        drop((debug, release));
        let left = fs::read_dir(&dir).unwrap().count();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(names.0, dir.join("tests-run-hello-debug"));
        assert_eq!(names.1, dir.join("tests-run-hello-release"));
        assert_eq!(left, 0);
    }
}
