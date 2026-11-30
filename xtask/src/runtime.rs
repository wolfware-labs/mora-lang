//! `cargo xtask runtime`: builds the runtime static libraries of §13.2 for
//! each target into `target/runtime/<triple>/`, installs each one with its
//! [`LIBS_FILE`] into `target/sysroot/rt/<target>/` as §19.2 lays out
//! `lib/rt/`, and with `--test` links C programs against each one and checks
//! how they end.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use mora_target::{
    LIBS_FILE, MACOS_DEPLOYMENT_TARGET, ObjectFormat, Runtime, RuntimeBuild, Target, builtin_names,
    is_library_name,
};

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

/// The built-in target whose triple is `triple`, which names the folder the
/// runtime is installed into.
pub fn builtin_for_triple(triple: &str) -> Result<Target, String> {
    for name in builtin_names() {
        let target = Target::builtin(name).map_err(|err| err.to_string())?;
        if target.triple == triple {
            return Ok(target);
        }
    }
    Err(format!("no built-in target has the triple `{triple}`"))
}

/// The text of [`LIBS_FILE`] for `native_libs`; an error when one of them is
/// not `-l<name>` with a name [`is_library_name`] accepts, which `mora-link`
/// would refuse to read.
pub fn libs_file(native_libs: &[String]) -> Result<String, String> {
    let mut text = String::new();
    for lib in native_libs {
        if !lib.strip_prefix("-l").is_some_and(is_library_name) {
            return Err(format!(
                "rustc asks for `{lib}`, but {LIBS_FILE} holds only `-l<name>` libraries"
            ));
        }
        text.push_str(lib);
        text.push('\n');
    }
    Ok(text)
}

/// The variable that sets the oldest macOS a build for `target` runs on, and
/// its value, for a macOS target; none for the others.
pub fn deployment_target(target: &Target) -> Option<(&'static str, &'static str)> {
    (target.object_format == ObjectFormat::Macho)
        .then_some(("MACOSX_DEPLOYMENT_TARGET", MACOS_DEPLOYMENT_TARGET))
}

/// Builds `variant` for `target` with the release profile.
pub fn build(root: &Path, target: &Target, variant: Variant) -> Result<Built, String> {
    let triple = &target.triple;
    let mut command = Command::new(tools::cargo());
    if let Some((key, value)) = deployment_target(target) {
        command.env(key, value);
    }
    // Without color: CI forces it on, and the escape codes would end up in
    // the linker arguments read from rustc's note.
    command
        .current_dir(root)
        .args(["rustc", "-p", "mora-rt", "--release", "--locked"])
        .args(["--color", "never", "--target", triple]);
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
            "{triple} {}: cargo failed:\n{stderr}",
            variant.file
        ));
    }
    let native_libs = native_libs(&stderr).ok_or_else(|| {
        format!(
            "{triple} {}: rustc printed no native-static-libs",
            variant.file
        )
    })?;
    // Cargo runs in `root`, so it resolves the target directory as `paths` does.
    let target_dir = paths::target_dir(root);
    let built = target_dir.join(triple).join("release").join("libmora_rt.a");
    let dir = target_dir.join("runtime").join(triple);
    let lib = dir.join(variant.file);
    fs::create_dir_all(&dir)
        .and_then(|()| fs::copy(&built, &lib))
        .map_err(|err| format!("cannot copy {}: {err}", built.display()))?;
    Ok(Built { lib, native_libs })
}

/// Copies `built` into `<target_dir>/sysroot/rt/<name>/` as `file` and
/// writes [`LIBS_FILE`] beside it, as §19.2 lays out `lib/rt/<target>/`.
/// Returns the folder.
pub fn install(
    target_dir: &Path,
    name: &str,
    file: &str,
    built: &Built,
) -> Result<PathBuf, String> {
    let libs = libs_file(&built.native_libs)?;
    let dir = target_dir.join("sysroot").join("rt").join(name);
    fs::create_dir_all(&dir)
        .and_then(|()| fs::copy(&built.lib, dir.join(file)))
        .and_then(|_| fs::write(dir.join(LIBS_FILE), libs))
        .map_err(paths::error_at(&dir))?;
    Ok(dir)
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
        .join("lib")
        .join("rustlib")
        .join(target)
        .join("lib")
        .join("self-contained");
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
    fn each_builtin_is_found_by_its_triple() {
        for name in mora_target::builtin_names() {
            let target = Target::builtin(name).unwrap();
            assert_eq!(builtin_for_triple(&target.triple).unwrap().name, name);
        }
        let message = builtin_for_triple("x86_64-unknown-freebsd").unwrap_err();
        assert!(
            message.contains("no built-in target has the triple `x86_64-unknown-freebsd`"),
            "{message}"
        );
    }

    #[test]
    fn the_libs_file_holds_one_library_per_line() {
        let libs = ["-lunwind", "-lc"].map(str::to_owned);
        assert_eq!(libs_file(&libs).unwrap(), "-lunwind\n-lc\n");
        assert_eq!(libs_file(&[]).unwrap(), "");
    }

    #[test]
    fn the_libs_file_refuses_anything_but_a_library() {
        for token in [
            "-framework",
            "-l",
            "/DEFAULTLIB:kernel32",
            "unwind",
            "-L/usr/lib",
            "-lsub/x",
            "-l:libc.a",
        ] {
            let libs = ["-lc".to_owned(), token.to_owned()];
            let message = libs_file(&libs).unwrap_err();
            assert!(
                message.contains(&format!("`{token}`")) && message.contains(LIBS_FILE),
                "{token}: {message}"
            );
        }
    }

    #[test]
    fn only_macos_builds_get_the_deployment_target() {
        for name in ["aarch64-macos", "x86_64-macos"] {
            let target = Target::builtin(name).unwrap();
            assert_eq!(
                deployment_target(&target),
                Some(("MACOSX_DEPLOYMENT_TARGET", "11.0")),
                "{name}"
            );
        }
        for name in [
            "x86_64-linux",
            "aarch64-linux",
            "x86_64-windows",
            "riscv64gc-linux",
        ] {
            let target = Target::builtin(name).unwrap();
            assert_eq!(deployment_target(&target), None, "{name}");
        }
    }

    #[test]
    fn install_copies_the_library_and_writes_the_libs_file() {
        let scratch = paths::scratch("runtime-install");
        let lib = scratch.join("built.a");
        fs::write(&lib, "archive").unwrap();
        let built = Built {
            lib,
            native_libs: vec!["-lunwind".to_owned(), "-lc".to_owned()],
        };
        let target_dir = scratch.join("target");
        let dir = install(&target_dir, "x-os", "libmora_rt.a", &built).unwrap();
        assert_eq!(dir, target_dir.join("sysroot/rt/x-os"));
        assert_eq!(
            fs::read_to_string(dir.join("libmora_rt.a")).unwrap(),
            "archive"
        );
        assert_eq!(
            fs::read_to_string(dir.join(LIBS_FILE)).unwrap(),
            "-lunwind\n-lc\n"
        );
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
