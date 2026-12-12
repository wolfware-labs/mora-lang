//! The AOT build of a run test (§20.1): the program is built ahead of time
//! with [`mora_driver::build`] and the toolchain of the development tree,
//! and its executable runs as a process of its own.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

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
    /// The number of the next build's folder.
    builds: AtomicU64,
}

impl Aot {
    /// Builds for `target` with `toolchain`, each build in a new folder
    /// under `dir`.
    pub fn new(toolchain: Toolchain, target: Target, dir: PathBuf) -> Aot {
        Aot {
            toolchain,
            target,
            dir,
            builds: AtomicU64::new(0),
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

    /// A new folder for one build in `profile`:
    /// `<dir>/build-<n>-<profile>-<pid>`, `<n>` counting this backend's
    /// builds from 0, removed with what the build left in it when the guard
    /// drops. The name is never shown, and one made from the case's path
    /// could not be kept unique and writable everywhere: lld cannot write to
    /// a path that holds `%`, a file system that ignores case reads `Foo`
    /// and `foo` as one name, and Windows reserves names such as `con`. The
    /// process id keeps it apart from the folders of a suite running beside
    /// this one and of a run killed before it cleaned up.
    ///
    /// # Panics
    ///
    /// When the folder cannot be created, or something has its name: a
    /// build never runs in a folder it did not make.
    pub(crate) fn build_dir(&self, profile: Profile) -> Scratch {
        // Only distinct numbers matter, not their order with other memory.
        let n = self.builds.fetch_add(1, Ordering::Relaxed);
        Scratch::new(&self.dir, &format!("build-{n}-{}", profile_name(profile)))
    }
}

/// An AOT backend for the host's target whose builds go under `dir`, for
/// the tests that never link: its toolchain is a folder `lib` that holds
/// nothing.
#[cfg(test)]
pub(crate) fn aot_in(dir: PathBuf) -> Aot {
    Aot::new(Toolchain::at("lib"), Target::host().unwrap(), dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name of `build`'s folder.
    fn name(build: &Scratch) -> String {
        build.file_name().unwrap().to_string_lossy().into_owned()
    }

    /// Builds in one profile at once get numbered folders of their own,
    /// `build-<n>-<profile>-<pid>`, and none is left when their guards drop.
    #[test]
    fn builds_at_once_get_numbered_folders_of_their_own() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds");
        let aot = aot_in(dir.to_path_buf());
        let first = aot.build_dir(Profile::dev());
        let second = aot.build_dir(Profile::dev());
        let release = aot.build_dir(Profile::release());
        let pid = std::process::id();
        assert_eq!(
            [name(&first), name(&second), name(&release)],
            [
                format!("build-0-debug-{pid}"),
                format!("build-1-debug-{pid}"),
                format!("build-2-release-{pid}"),
            ]
        );
        drop((first, second, release));
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
    }

    /// Builds started from several threads at once, as a suite runs its
    /// cases, never share a number.
    #[test]
    fn builds_from_several_threads_get_different_folders() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-builds-threads");
        let aot = aot_in(dir.to_path_buf());
        let mut names: Vec<String> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| name(&aot.build_dir(Profile::dev()))))
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect()
        });
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 8, "{names:?}");
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
    }
}
