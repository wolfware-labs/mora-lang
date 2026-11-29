//! `cargo xtask runtime`: builds the runtime static libraries of §13.2 for
//! each target into `target/runtime/<target>/`, and with `--test` links C
//! programs against each one and checks how they end.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use mora_target::{Runtime, RuntimeBuild};

use crate::{paths, tools};

/// A C program `--test` links against each runtime, and how it must end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TestProgram {
    /// The source, from the repository's root.
    pub path: &'static str,
    /// The code the process exits with.
    pub exit_code: i32,
    /// What the process writes to stderr.
    pub stderr: &'static str,
}

/// The C programs `--test` links: one whose `__mora_main` returns 42, which
/// must be the process's exit code, and one that overflows its stack, which
/// the runtime reports as a panic (§13.10).
pub const TEST_PROGRAMS: [TestProgram; 2] = [
    TestProgram {
        path: "crates/mora-rt/tests/c/exit_code.c",
        exit_code: 42,
        stderr: "",
    },
    TestProgram {
        path: "crates/mora-rt/tests/c/stack_overflow.c",
        exit_code: 101,
        stderr: "panic: stack overflow\n",
    },
];

/// One build of the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    /// The file the toolchain ships.
    pub file: &'static str,
    /// The cargo features that select it.
    pub features: &'static str,
}

/// The release runtime and the debug runtime (§13.2).
pub const VARIANTS: [Variant; 2] = [
    Variant {
        file: Runtime::Hosted.library(RuntimeBuild::Release),
        features: "start",
    },
    Variant {
        file: Runtime::Hosted.library(RuntimeBuild::Debug),
        features: "start,debug",
    },
];

/// A runtime library and the system libraries a program linking it needs.
#[derive(Debug)]
pub struct Built {
    /// Where the library was copied.
    pub lib: PathBuf,
    /// Linker arguments such as `-lunwind`, as rustc reports them.
    pub native_libs: Vec<String>,
}

/// The linker arguments in rustc's `native-static-libs` note.
pub fn native_libs(rustc_output: &str) -> Option<Vec<String>> {
    rustc_output.lines().find_map(|line| {
        let (_, libs) = line.split_once("native-static-libs:")?;
        Some(libs.split_whitespace().map(str::to_owned).collect())
    })
}

/// The triple of the machine running the build.
pub fn host() -> Result<String, String> {
    let output = Command::new(tools::rustc())
        .arg("-vV")
        .output()
        .map_err(|err| format!("cannot run rustc: {err}"))?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| "rustc -vV printed no host".to_owned())
}

/// Builds `variant` for `target` with the release profile.
pub fn build(root: &Path, target: &str, variant: Variant) -> Result<Built, String> {
    let mut command = Command::new(tools::cargo());
    // Without color: CI forces it on, and the escape codes would end up in
    // the linker arguments read from rustc's note.
    command
        .current_dir(root)
        .args(["rustc", "-p", "mora-rt", "--release", "--locked"])
        .args(["--color", "never", "--target", target]);
    if !variant.features.is_empty() {
        command.args(["--features", variant.features]);
    }
    command.args(["--", "--print", "native-static-libs"]);
    let output = command
        .output()
        .map_err(|err| format!("cannot run cargo: {err}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(format!(
            "{target} {}: cargo failed:\n{stderr}",
            variant.file
        ));
    }
    let native_libs = native_libs(&stderr).ok_or_else(|| {
        format!(
            "{target} {}: rustc printed no native-static-libs",
            variant.file
        )
    })?;
    // Cargo runs in `root`, so it resolves the target directory as `paths` does.
    let target_dir = paths::target_dir(root);
    let built = target_dir.join(target).join("release/libmora_rt.a");
    let dir = target_dir.join("runtime").join(target);
    let lib = dir.join(variant.file);
    fs::create_dir_all(&dir)
        .and_then(|()| fs::copy(&built, &lib))
        .map_err(|err| format!("cannot copy {}: {err}", built.display()))?;
    Ok(Built { lib, native_libs })
}

/// Links each of [`TEST_PROGRAMS`] against `built` and checks how it ends;
/// see [`test_program`]. The host must be able to run programs for `target`.
pub fn test(root: &Path, target: &str, built: &Built) -> Result<(), String> {
    TEST_PROGRAMS
        .iter()
        .try_for_each(|program| test_program(root, target, built, program))
}

/// Links `program` against `built` with `$CC` (`cc` by default) and the
/// flags in `$CFLAGS`, runs it and checks its exit code and stderr.
fn test_program(
    root: &Path,
    target: &str,
    built: &Built,
    program: &TestProgram,
) -> Result<(), String> {
    let cc = tools::cc();
    let stem = |path: &Path| {
        path.file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
    };
    let exe = built.lib.with_file_name(format!(
        "{}_{}{}",
        stem(&built.lib),
        stem(Path::new(program.path)),
        env::consts::EXE_SUFFIX
    ));
    let mut command = Command::new(&cc);
    let cflags = env::var("CFLAGS").unwrap_or_default();
    command
        .current_dir(root)
        .args(cflags.split_whitespace())
        .arg(program.path)
        .arg(&built.lib)
        .arg("-o")
        .arg(&exe);
    // Rust ships some libraries a target needs, such as musl's libunwind,
    // beside its standard library. The C compiler links the test here;
    // `mora build` links with `target/sysroot` instead (§14.14).
    if let Some(dir) = self_contained(target) {
        command.arg(format!("-L{}", dir.display()));
    }
    command.args(&built.native_libs);
    let output = command
        .output()
        .map_err(|err| format!("cannot run {}: {err}", cc.to_string_lossy()))?;
    if !output.status.success() {
        return Err(format!(
            "{target}: linking {} failed:\n{}",
            built.lib.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let output = Command::new(&exe)
        .output()
        .map_err(|err| format!("cannot run {}: {err}", exe.display()))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() == Some(program.exit_code) && stderr == program.stderr {
        Ok(())
    } else {
        Err(format!(
            "{}: ended with {} and stderr {stderr:?}, expected exit code {} and stderr {:?}",
            exe.display(),
            output.status,
            program.exit_code,
            program.stderr
        ))
    }
}

/// The `self-contained` directory of the Rust standard library for `target`,
/// if it has one.
fn self_contained(target: &str) -> Option<PathBuf> {
    let output = Command::new(tools::rustc())
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    let sysroot = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let dir = Path::new(&sysroot)
        .join("lib/rustlib")
        .join(target)
        .join("lib/self-contained");
    dir.is_dir().then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_native_libraries_from_rustc() {
        let output = "   Compiling mora-rt v0.0.0\nnote: Link against the following native artifacts when linking against this static library.\nnote: native-static-libs: -lunwind -lc\n";
        assert_eq!(
            native_libs(output),
            Some(vec!["-lunwind".to_owned(), "-lc".to_owned()])
        );
        assert_eq!(native_libs("Finished"), None);
    }

    #[test]
    fn the_test_programs_define_the_program_entry() {
        for program in TEST_PROGRAMS {
            let text = fs::read_to_string(paths::root().join(program.path)).unwrap();
            assert!(
                text.contains("int32_t __mora_main(void)"),
                "{}",
                program.path
            );
        }
    }

    #[test]
    fn the_exit_code_program_returns_the_expected_code() {
        let program = TEST_PROGRAMS[0];
        let text = fs::read_to_string(paths::root().join(program.path)).unwrap();
        assert!(text.contains(&format!("return {};", program.exit_code)));
    }
}
