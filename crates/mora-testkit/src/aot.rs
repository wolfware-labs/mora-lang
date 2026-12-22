//! The AOT build of a run test (§20.1): the program is built ahead of time
//! with [`mora_driver::build`] and the toolchain of the development tree,
//! and its executable runs as a process of its own.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use mora_link::{Host, Toolchain};
use mora_target::Target;
use mora_test_support::Scratch;

use crate::Profile;
use crate::compiler::profile_name;

/// A requested guest and its emulator. `cargo xtask sysroot --guest <name>`
/// rejects unpinned names and lists the guests it pins.
pub struct Guest {
    target: String,
    emulator: PathBuf,
}

impl Guest {
    /// The variable naming the requested guest.
    pub const TARGET: &str = "MORA_RUN_TARGET";
    /// The variable naming the emulator executable.
    pub const EMULATOR: &str = "MORA_RUN_EMULATOR";

    /// Reads the guest settings. With neither set the suite runs on the host.
    ///
    /// # Errors
    ///
    /// A guest needs both a nonempty UTF-8 target and an absolute emulator path.
    pub fn from_values(
        target: Option<OsString>,
        emulator: Option<OsString>,
    ) -> Result<Option<Self>, String> {
        let (target, emulator) = match (target, emulator) {
            (None, None) => return Ok(None),
            (Some(target), Some(emulator)) => (target, PathBuf::from(emulator)),
            _ => {
                return Err(format!(
                    "set {} and {} together",
                    Self::TARGET,
                    Self::EMULATOR
                ));
            }
        };
        let target = target
            .into_string()
            .map_err(|_| format!("{} must be UTF-8", Self::TARGET))?;
        if target.is_empty() {
            return Err(format!("{} must name a built-in target", Self::TARGET));
        }
        if !emulator.is_absolute() {
            return Err(format!("{} must be an absolute path", Self::EMULATOR));
        }
        Ok(Some(Self { target, emulator }))
    }
}

fn toolchain_files(target: &Target, lib: &Path) -> Result<Vec<PathBuf>, String> {
    let host = Host {
        sdk: None,
        windows: cfg!(windows),
    };
    mora_link::toolchain_files(lib, target, &host).map_err(|error| error.to_string())
}

/// QEMU reads these variables as command-line options.
fn qemu_settings(names: impl Iterator<Item = OsString>) -> impl Iterator<Item = OsString> {
    names.filter(|name| name.as_encoded_bytes().starts_with(b"QEMU_"))
}

/// What the AOT backend builds with, and where.
pub struct Aot {
    /// The toolchain that links the executables.
    pub(crate) toolchain: Toolchain,
    /// The target the executables are built for.
    pub(crate) target: Target,
    /// The folder each build gets a folder of its own in.
    pub(crate) dir: PathBuf,
    /// The program that runs each executable, if any.
    emulator: Option<PathBuf>,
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
            emulator: None,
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
        Self::for_target(target, dir, |target| {
            mora_test_support::dev_toolchain(&target.name, &target.triple, |lib| {
                toolchain_files(target, lib)
            })
        })
    }

    /// Builds for the requested guest and runs each executable under its
    /// emulator. Use `cargo xtask sysroot --guest <name>` to install the
    /// sysroot. It rejects unpinned names and lists the guests it pins.
    ///
    /// # Errors
    ///
    /// Rejects unknown targets, missing emulator files and toolchain or
    /// build folder errors as in [`Self::dev`].
    pub fn guest(guest: Guest, dir: PathBuf) -> Result<Aot, String> {
        let target = Target::builtin(&guest.target).map_err(|error| error.to_string())?;
        if !guest.emulator.is_file() {
            return Err(format!(
                "{} is not an emulator file",
                guest.emulator.display()
            ));
        }
        let aot = Self::for_target(target, dir, |target| {
            mora_test_support::guest_toolchain(&target.name, &target.triple, |lib| {
                toolchain_files(target, lib)
            })
        })?;
        Ok(aot.with_emulator(guest.emulator))
    }

    fn for_target(
        target: Target,
        dir: PathBuf,
        lookup: impl FnOnce(&Target) -> Result<PathBuf, String>,
    ) -> Result<Aot, String> {
        let lib = lookup(&target)?;
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        Ok(Aot::new(Toolchain::at(lib), target, dir))
    }

    /// Runs each executable as the emulator's only argument.
    #[must_use]
    pub fn with_emulator(mut self, emulator: PathBuf) -> Self {
        self.emulator = Some(emulator);
        self
    }

    pub(crate) fn command(&self, executable: &Path) -> Command {
        self.command_in(executable, || std::env::vars_os().map(|(name, _)| name))
    }

    fn command_in<I>(&self, executable: &Path, names: impl FnOnce() -> I) -> Command
    where
        I: Iterator<Item = OsString>,
    {
        let Some(emulator) = &self.emulator else {
            return crate::runner::program_command(executable);
        };
        let mut command = crate::runner::program_command(emulator);
        for name in qemu_settings(names()) {
            command.env_remove(name);
        }
        command.arg(executable);
        command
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

/// An AOT backend for tests that never link. Builds go under `dir` and
/// the toolchain is a folder `lib` that holds nothing.
#[cfg(test)]
pub(crate) fn aot_for(target: Target, dir: PathBuf) -> Aot {
    Aot::new(Toolchain::at("lib"), target, dir)
}

/// [`aot_for`] with the host's target.
#[cfg(test)]
pub(crate) fn aot_in(dir: PathBuf) -> Aot {
    aot_for(Target::host().unwrap(), dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guest_needs_both_settings_and_an_absolute_emulator() {
        let name = mora_target::builtin_names().next().unwrap();
        let path = std::env::temp_dir().join("an emulator");
        assert!(Guest::from_values(None, None).unwrap().is_none());
        for (target, emulator) in [
            (Some(name.into()), None),
            (None, Some(path.clone().into())),
            (Some("".into()), Some(path.clone().into())),
            (Some(name.into()), Some("".into())),
            (Some(name.into()), Some("bin/emulator".into())),
            (Some(name.into()), Some("emulator".into())),
        ] {
            assert!(Guest::from_values(target, emulator).is_err());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let bad = std::ffi::OsString::from_vec(vec![0xff]);
            assert!(Guest::from_values(Some(bad), Some(path.clone().into())).is_err());
        }
        let guest = Guest::from_values(Some(name.into()), Some(path.clone().into()))
            .unwrap()
            .unwrap();
        assert_eq!(guest.target, name);
        assert_eq!(guest.emulator, path);
    }

    #[test]
    fn the_emulator_drops_every_qemu_setting() {
        let names = ["QEMUX", "QEMU_NOT_IN_ANY_LIST", "PATH", "QEMU_VERSION"];
        let removed = qemu_settings(names.into_iter().map(OsString::from));
        assert_eq!(
            removed.collect::<Vec<_>>(),
            ["QEMU_NOT_IN_ANY_LIST", "QEMU_VERSION"]
        );

        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let setting = OsString::from_vec(b"QEMU_\xff".to_vec());
            let other = OsString::from_vec(b"\xffQEMU_".to_vec());
            let removed = qemu_settings([other, setting.clone()].into_iter());
            assert_eq!(removed.collect::<Vec<_>>(), [setting]);
        }
    }

    #[test]
    fn only_the_emulator_command_removes_qemu_settings() {
        let dir = std::env::temp_dir();
        let exe = dir.join("program");
        let emulator = dir.join("emulator");
        let aot = aot_in(dir);
        let names = || ["PATH", "QEMU_VERSION"].into_iter().map(OsString::from);
        let direct = aot.command_in(&exe, names);
        let emulated = aot.with_emulator(emulator).command_in(&exe, names);
        let setting = "QEMU_VERSION";
        assert!(direct.get_envs().all(|(name, _)| name != setting));
        assert_eq!(
            emulated.get_envs().find(|(name, _)| *name == setting),
            Some((setting.as_ref(), None))
        );
        assert!(emulated.get_envs().all(|(name, _)| name != "PATH"));
    }

    #[cfg(unix)]
    const EMULATOR_CHILD: &str = "MORA_TESTKIT_EMULATOR_CHILD";

    #[cfg(unix)]
    #[test]
    fn the_emulator_does_not_inherit_qemu_settings() {
        let dir = Scratch::new(std::env::temp_dir(), "mora-testkit-emulator");
        mora_test_support::write_script(
            &dir.join("emulator"),
            r#"printf '%s\n' "${QEMU_VERSION-unset}" "$MORA_TESTKIT_EMULATOR_CHILD" > "$1"
"#,
        );
        mora_test_support::assert_child_passes(
            mora_test_support::child_test("aot::tests::child_runs_the_emulator", EMULATOR_CHILD)
                .current_dir(dir.path())
                .env("QEMU_VERSION", "test"),
        );
        assert_eq!(
            fs::read_to_string(dir.join("environment")).unwrap(),
            "unset\n1\n"
        );
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "runs in a child process"]
    fn child_runs_the_emulator() {
        mora_test_support::only_in_child(EMULATOR_CHILD, || {
            assert_eq!(std::env::var("QEMU_VERSION").unwrap(), "test");
            let dir = std::env::current_dir().unwrap();
            let aot = aot_in(dir.clone()).with_emulator(dir.join("emulator"));
            let status = aot.command(&dir.join("environment")).status().unwrap();
            assert!(status.success(), "{status}");
        });
    }

    #[test]
    fn only_the_emulator_takes_the_executable_as_an_argument() {
        let dir = std::env::temp_dir();
        let exe = dir.join("program 50%");
        let emulator = dir.join("an emulator");
        let aot = aot_in(dir);
        let direct = aot.command(&exe);
        assert_eq!(direct.get_program(), exe);
        assert_eq!(direct.get_args().len(), 0);
        let emulated = aot.with_emulator(emulator.clone()).command(&exe);
        assert_eq!(emulated.get_program(), emulator);
        assert_eq!(emulated.get_args().collect::<Vec<_>>(), [exe.as_os_str()]);
        for command in [direct, emulated] {
            let setting = mora_rt::BACKTRACE_SETTING;
            assert_eq!(
                command.get_envs().find(|(name, _)| *name == setting),
                Some((setting.as_ref(), None))
            );
        }
    }

    const GUEST_CHILD: &str = "MORA_TESTKIT_GUEST_CHILD";

    /// This checks the advice for any built-in target. The error from
    /// `cargo xtask sysroot --guest` lists the guests it pins.
    #[test]
    fn guest_setup_checks_the_target_and_emulator_and_defers_pins_to_xtask() {
        let dir = Scratch::in_temp("guest-tools");
        mora_test_support::assert_child_passes(
            mora_test_support::child_test("aot::tests::child_checks_guest_setup", GUEST_CHILD)
                .current_dir(dir.path())
                .env("CARGO_TARGET_DIR", dir.path()),
        );
    }

    #[test]
    #[ignore = "runs in a child process"]
    fn child_checks_guest_setup() {
        mora_test_support::only_in_child(GUEST_CHILD, || {
            let dir = std::env::current_dir().unwrap();
            let name = mora_target::builtin_names().next().unwrap();
            let emulator = dir.join("emulator");
            let build = dir.join("build");
            let lib = dir.join("sysroot");
            let guest = |name: &str| Guest {
                target: name.to_owned(),
                emulator: emulator.clone(),
            };
            let unknown = Aot::guest(guest("no-such-target"), build.clone())
                .err()
                .unwrap();
            assert!(unknown.contains("no-such-target"), "{unknown}");
            let missing = Aot::guest(guest(name), build.clone()).err().unwrap();
            assert!(
                missing.contains(&emulator.display().to_string()),
                "{missing}"
            );
            fs::write(&emulator, "").unwrap();
            let target = Target::builtin(name).unwrap();
            let missing = Aot::guest(guest(name), build.clone()).err().unwrap();
            let advice = format!(
                "for a pinned guest, run `cargo xtask sysroot --guest {} && cargo xtask runtime {}`. \
                 The sysroot command rejects unpinned names and lists the guests it pins.",
                target.name, target.triple
            );
            assert!(missing.contains(&advice), "{missing}");
            assert!(!build.exists());
            fs::create_dir(&lib).unwrap();
            for file in toolchain_files(&target, &lib).unwrap() {
                let path = lib.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "").unwrap();
            }
            let aot = Aot::guest(guest(name), build.clone()).unwrap();
            assert!(build.is_dir());
            assert_eq!(aot.target.name, name);
            assert_eq!(aot.command(&build.join("program")).get_program(), emulator);
        });
    }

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
