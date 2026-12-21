//! The development toolchain, which `cargo xtask sysroot` and
//! `cargo xtask runtime` install (§14.14).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The cargo target folder of the workspace, from `CARGO_TARGET_DIR` as
/// the tests run ([`target_dir_in`]).
fn target_dir() -> PathBuf {
    target_dir_in(crate::repo_root(), std::env::var_os("CARGO_TARGET_DIR"))
}

/// The cargo target folder of the workspace at `root` when
/// `CARGO_TARGET_DIR` is `variable`: that folder, against `root` when
/// relative, else `<root>/target`. xtask's `paths::target_dir`, which
/// installs the development toolchain there, has the same rule.
fn target_dir_in(root: &Path, variable: Option<OsString>) -> PathBuf {
    root.join(variable.unwrap_or_else(|| "target".into()))
}

/// The `lib/` folder of the development toolchain, `sysroot/` in the
/// cargo target folder of the workspace, when it holds each file `files`
/// lists for it ([`toolchain_at`]).
///
/// # Errors
///
/// What `files` returns, or, when the folder lacks one of the files it
/// lists, a message that names each missing file and gives the commands
/// that install the toolchain.
pub fn dev_toolchain(
    name: &str,
    triple: &str,
    files: impl FnOnce(&Path) -> Result<Vec<PathBuf>, String>,
) -> Result<PathBuf, String> {
    toolchain_at(&target_dir().join("sysroot"), name, triple, files)
}

/// The toolchain folder `lib` when it holds each of the files `files`
/// lists for it: the paths under `lib/` that the target named `name`, whose
/// triple is `triple`, links with. The caller takes them from the linker
/// driver (`mora_link::toolchain_files`), which reads the folder's list of
/// system libraries to name them; this crate depends on no workspace crate.
///
/// # Errors
///
/// What `files` returns, or, when `lib` lacks one of the files it lists, a
/// message that names each missing file and gives the commands that
/// install the toolchain.
pub fn toolchain_at(
    lib: &Path,
    name: &str,
    triple: &str,
    files: impl FnOnce(&Path) -> Result<Vec<PathBuf>, String>,
) -> Result<PathBuf, String> {
    dev_toolchain_in(lib, name, &files(lib)?, || {
        format!("run `rustup target add {triple} && cargo xtask sysroot && cargo xtask runtime`")
    })
}

/// Checks the files for a requested guest. `cargo xtask sysroot --guest <name>`
/// rejects unpinned names and lists the guests it pins.
///
/// # Errors
///
/// Returns the file listing error or the missing files and guest install commands.
pub fn guest_toolchain(
    name: &str,
    triple: &str,
    files: impl FnOnce(&Path) -> Result<Vec<PathBuf>, String>,
) -> Result<PathBuf, String> {
    guest_toolchain_at(&target_dir().join("sysroot"), name, triple, files)
}

/// Checks the guest toolchain rooted at `lib`.
///
/// # Errors
///
/// Returns the same errors as [`guest_toolchain`].
pub fn guest_toolchain_at(
    lib: &Path,
    name: &str,
    triple: &str,
    files: impl FnOnce(&Path) -> Result<Vec<PathBuf>, String>,
) -> Result<PathBuf, String> {
    dev_toolchain_in(lib, name, &files(lib)?, || {
        format!(
            "for a pinned guest, run `cargo xtask sysroot --guest {name} && \
             cargo xtask runtime {triple}`. The sysroot command rejects unpinned names \
             and lists the guests it pins."
        )
    })
}

/// The toolchain folder `lib`, when each of `files`, relative to it, is a
/// file there ([`toolchain_at`]).
///
/// # Errors
///
/// When it lacks one of `files`: the message names each missing file and
/// gives the commands that install the toolchain.
fn dev_toolchain_in(
    lib: &Path,
    name: &str,
    files: &[PathBuf],
    advice: impl FnOnce() -> String,
) -> Result<PathBuf, String> {
    let missing: Vec<String> = files
        .iter()
        .filter(|file| !lib.join(file).is_file())
        .map(|file| file.display().to_string())
        .collect();
    let Some((last, rest)) = missing.split_last() else {
        return Ok(lib.to_owned());
    };
    let lacks = if rest.is_empty() {
        last.clone()
    } else {
        format!("{} and {last}", rest.join(", "))
    };
    Err(format!(
        "no development toolchain for {name} in {}, which lacks {lacks}; {}",
        lib.display(),
        advice()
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
        assert_eq!(
            target_dir(),
            target_dir_in(crate::repo_root(), std::env::var_os("CARGO_TARGET_DIR"))
        );
    }

    #[test]
    fn the_development_toolchain_is_the_sysroot_of_the_target_folder() {
        let files = [PathBuf::from("rt/no-such-os/libmora_rt.a")];
        let problem =
            dev_toolchain("no-such-os", "no-such-triple", |_| Ok(files.to_vec())).unwrap_err();
        let lib = target_dir().join("sysroot");
        assert_eq!(
            problem,
            toolchain_at(&lib, "no-such-os", "no-such-triple", |_| Ok(files.to_vec())).unwrap_err()
        );
    }

    #[test]
    fn the_files_are_listed_for_the_folder_and_their_problem_is_kept() {
        let lib = Path::new("/nonexistent/sysroot");
        let problem = toolchain_at(lib, "alpha-os", "a", |at| {
            assert_eq!(at, lib);
            Err("bad list".to_owned())
        });
        assert_eq!(problem, Err("bad list".to_owned()));
        let problem = toolchain_at(lib, "alpha-os", "a", |_| Ok(vec![PathBuf::from("x")]));
        assert_eq!(
            problem,
            dev_toolchain_in(lib, "alpha-os", &[PathBuf::from("x")], || {
                "run `rustup target add a && cargo xtask sysroot && cargo xtask runtime`".to_owned()
            })
        );
    }

    #[test]
    fn a_missing_guest_file_names_the_guest_install_commands() {
        let at = Path::new("/nonexistent/sysroot");
        let problem = guest_toolchain_at(at, "alpha-os", "alpha-unknown-os", |lib| {
            assert_eq!(lib, at);
            Ok(vec![PathBuf::from("crt1.o")])
        });
        assert_eq!(
            problem.unwrap_err(),
            "no development toolchain for alpha-os in /nonexistent/sysroot, which lacks \
             crt1.o; for a pinned guest, run `cargo xtask sysroot --guest alpha-os && \
             cargo xtask runtime alpha-unknown-os`. The sysroot command rejects unpinned \
             names and lists the guests it pins."
        );
        let error = guest_toolchain_at(at, "alpha-os", "a", |_| Err("bad list".to_owned()));
        assert_eq!(error.unwrap_err(), "bad list");
    }

    #[test]
    fn a_missing_guest_toolchain_lists_every_missing_file() {
        let problem = guest_toolchain("alpha-os", "alpha-unknown-os", |_| {
            Ok(["a", "b", "c"].map(PathBuf::from).to_vec())
        });
        let lib = target_dir().join("sysroot");
        assert_eq!(
            problem.unwrap_err(),
            format!(
                "no development toolchain for alpha-os in {}, which lacks a, b and c; \
                 for a pinned guest, run `cargo xtask sysroot --guest alpha-os && \
                 cargo xtask runtime alpha-unknown-os`. The sysroot command rejects unpinned \
                 names and lists the guests it pins.",
                lib.display()
            )
        );
    }

    #[test]
    fn a_missing_toolchain_names_the_commands_that_install_it() {
        let problem = toolchain_at(
            Path::new("/nonexistent/sysroot"),
            "alpha-os",
            "alpha-unknown-os",
            |_| {
                Ok(vec![
                    PathBuf::from("ld/bin/ld.lld"),
                    PathBuf::from("rt/alpha-os/a.libs"),
                ])
            },
        )
        .unwrap_err();
        assert_eq!(
            problem,
            "no development toolchain for alpha-os in /nonexistent/sysroot, which lacks \
             ld/bin/ld.lld and rt/alpha-os/a.libs; run `rustup target add alpha-unknown-os \
             && cargo xtask sysroot && cargo xtask runtime`"
        );
    }

    #[test]
    fn three_or_more_missing_files_are_listed_with_commas_and_a_last_and() {
        let problem = toolchain_at(
            Path::new("/nonexistent/sysroot"),
            "alpha-os",
            "alpha-unknown-os",
            |_| Ok(["a", "b", "c", "d"].map(PathBuf::from).to_vec()),
        )
        .unwrap_err();
        assert_eq!(
            problem,
            "no development toolchain for alpha-os in /nonexistent/sysroot, which lacks \
             a, b, c and d; run `rustup target add alpha-unknown-os && cargo xtask sysroot \
             && cargo xtask runtime`"
        );
    }

    #[test]
    fn a_toolchain_needs_every_file_the_caller_names() {
        let lib = Scratch::new(std::env::temp_dir(), "mora-test-support-toolchain");
        let files = [
            PathBuf::from("ld/bin/ld.lld"),
            PathBuf::from("rt/alpha-os/libmora_rt.a"),
            PathBuf::from("rt/alpha-os/libmora_rt_debug.a"),
            PathBuf::from("rt/alpha-os/libmora_rt.libs"),
        ];
        for file in &files {
            fs::create_dir_all(lib.join(file).parent().unwrap()).unwrap();
            fs::write(lib.join(file), "").unwrap();
        }
        assert_eq!(
            toolchain_at(&lib, "alpha-os", "a", |_| Ok(files.to_vec())),
            Ok(lib.to_path_buf())
        );
        // A partial install: each file missing in turn is named.
        for file in &files {
            fs::remove_file(lib.join(file)).unwrap();
            let problem = toolchain_at(&lib, "alpha-os", "a", |_| Ok(files.to_vec())).unwrap_err();
            assert!(
                problem.contains(&format!("which lacks {};", file.display())),
                "{problem}"
            );
            fs::write(lib.join(file), "").unwrap();
        }
        // A folder where a file belongs is no file.
        fs::remove_file(lib.join(&files[0])).unwrap();
        fs::create_dir(lib.join(&files[0])).unwrap();
        assert!(toolchain_at(&lib, "alpha-os", "a", |_| Ok(files.to_vec())).is_err());
    }
}
