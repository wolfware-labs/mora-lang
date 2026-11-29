//! The development toolchain, which `cargo xtask sysroot` and
//! `cargo xtask runtime` install (§14.14).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The cargo target folder of the workspace, from `CARGO_TARGET_DIR` as
/// the tests run ([`target_dir_in`]).
fn target_dir() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    target_dir_in(&root, std::env::var_os("CARGO_TARGET_DIR"))
}

/// The cargo target folder of the workspace at `root` when
/// `CARGO_TARGET_DIR` is `variable`: that folder, against `root` when
/// relative, else `<root>/target`. xtask's `paths::target_dir`, which
/// installs the development toolchain there, has the same rule.
fn target_dir_in(root: &Path, variable: Option<OsString>) -> PathBuf {
    root.join(variable.unwrap_or_else(|| "target".into()))
}

/// The `lib/` folder of the development toolchain, `sysroot/` in the
/// cargo target folder of the workspace, when it holds the linker and the runtime of the target
/// named `name`, whose triple is `triple`.
///
/// # Errors
///
/// When it lacks either: the message gives the commands that install it.
pub fn dev_toolchain(name: &str, triple: &str) -> Result<PathBuf, String> {
    dev_toolchain_in(&target_dir().join("sysroot"), name, triple)
}

/// The toolchain folder `lib`, when it holds the linker (`ld/`) and the
/// runtime of the target named `name` (`rt/<name>/`), whose triple is
/// `triple`.
///
/// # Errors
///
/// When it lacks either: the message gives the commands that install it.
fn dev_toolchain_in(lib: &Path, name: &str, triple: &str) -> Result<PathBuf, String> {
    if lib.join("ld").is_dir() && lib.join("rt").join(name).is_dir() {
        return Ok(lib.to_owned());
    }
    Err(format!(
        "no development toolchain for {name} in {}; run `rustup target add {triple} \
         && cargo xtask sysroot && cargo xtask runtime`",
        lib.display()
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::Scratch;

    #[test]
    fn the_target_folder_is_the_workspace_s_unless_cargo_says_otherwise() {
        let root = Path::new("/work");
        assert_eq!(target_dir_in(root, None), root.join("target"));
        assert_eq!(target_dir_in(root, Some("out".into())), root.join("out"));
        let elsewhere = std::env::temp_dir().join("cargo-target");
        assert_eq!(
            target_dir_in(root, Some(elsewhere.clone().into())),
            elsewhere
        );
    }

    #[test]
    fn the_tests_find_the_target_folder_from_the_workspace_root() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(root.join("Cargo.lock").is_file(), "{}", root.display());
        assert_eq!(
            target_dir(),
            target_dir_in(&root, std::env::var_os("CARGO_TARGET_DIR"))
        );
    }

    #[test]
    fn the_development_toolchain_is_the_sysroot_of_the_target_folder() {
        let problem = dev_toolchain("no-such-os", "no-such-triple").unwrap_err();
        let lib = target_dir().join("sysroot");
        assert_eq!(
            problem,
            dev_toolchain_in(&lib, "no-such-os", "no-such-triple").unwrap_err()
        );
    }

    #[test]
    fn a_missing_toolchain_names_the_commands_that_install_it() {
        let problem = dev_toolchain_in(
            Path::new("/nonexistent/sysroot"),
            "alpha-os",
            "alpha-unknown-os",
        )
        .unwrap_err();
        assert_eq!(
            problem,
            "no development toolchain for alpha-os in /nonexistent/sysroot; run `rustup target add \
             alpha-unknown-os && cargo xtask sysroot && cargo xtask runtime`"
        );
    }

    #[test]
    fn a_toolchain_needs_its_linker_and_the_target_s_runtime() {
        let lib = Scratch::new(std::env::temp_dir(), "mora-test-support-toolchain");
        fs::create_dir(lib.join("ld")).unwrap();
        fs::create_dir_all(lib.join("rt/alpha-os")).unwrap();
        assert_eq!(
            dev_toolchain_in(&lib, "alpha-os", "a"),
            Ok(lib.to_path_buf())
        );
        assert!(dev_toolchain_in(&lib, "beta-os", "b").is_err());
        fs::remove_dir(lib.join("ld")).unwrap();
        assert!(dev_toolchain_in(&lib, "alpha-os", "a").is_err());
    }
}
