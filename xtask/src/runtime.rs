//! `cargo xtask runtime`: builds the runtime static libraries of §13.2 for
//! each target into `target/runtime/<triple>/`, installs each one with its
//! [`LIBS_FILE`] into `target/sysroot/rt/<target>/` as §19.2 lays out
//! `lib/rt/`, and with `--test` links C programs against each one and checks
//! how they end.

use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use mora_target::{
    LIBS_FILE, LinkerFlavor, MACOS_DEPLOYMENT_TARGET, ObjectFormat, Runtime, RuntimeBuild, Target,
    builtin_names, is_library_name,
};
use object::read::archive::ArchiveFile;
use object::{Object as _, ObjectSection as _};

use crate::sysroot::{self, BuildTool};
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

/// Every `ld.lld` executable links statically (§14.14), whatever rustc
/// defaults to for the target. The guest's `rust-std` has `crt-static`
/// off by default. Without `+crt-static`, rustc asks for `-lgcc_s`,
/// which the musl sysroot lacks.
fn runtime_rustflags(target: &Target, sysroot: Option<&Path>) -> Vec<OsString> {
    let mut flags = Vec::new();
    if let Some(root) = sysroot {
        flags.push("--sysroot".into());
        flags.push(root.into());
    }
    if target.linker.flavor == LinkerFlavor::LdLld {
        flags.push("-C".into());
        flags.push("target-feature=+crt-static".into());
    }
    flags
}

/// Keeps a sysroot path with spaces in one argument. Setting
/// `CARGO_ENCODED_RUSTFLAGS` overrides `RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS`,
/// `build.rustflags` and `target.<triple>.rustflags`. Only the caller's
/// encoded flags or, failing those, `RUSTFLAGS` carry over.
fn encoded_rustflags(
    encoded: Option<OsString>,
    plain: Option<OsString>,
    extra: &[OsString],
) -> Result<OsString, String> {
    let mut flags = if let Some(encoded) = encoded {
        encoded
            .into_string()
            .map_err(|_| "CARGO_ENCODED_RUSTFLAGS is not UTF-8")?
    } else {
        let plain = plain
            .unwrap_or_default()
            .into_string()
            .map_err(|_| "RUSTFLAGS is not UTF-8")?;
        plain
            .split(' ')
            .filter(|flag| !flag.is_empty())
            .collect::<Vec<_>>()
            .join("\x1f")
    };
    for flag in extra {
        if !flags.is_empty() {
            flags.push('\x1f');
        }
        flags.push_str(flag.to_str().ok_or("runtime flag is not UTF-8")?);
    }
    Ok(flags.into())
}

/// Builds `variant` for `target` with the release profile.
pub fn build(root: &Path, target: &Target, variant: Variant) -> Result<Built, String> {
    let triple = &target.triple;
    // Cargo runs in `root`, so it resolves the target directory as `paths` does.
    let target_dir = paths::target_dir(root);
    let sysroot = sysroot::guest_std(&target_dir, triple)?;
    let extra = runtime_rustflags(target, sysroot.as_deref());
    let mut command = Command::new(tools::cargo());
    if !extra.is_empty() {
        let flags = encoded_rustflags(
            env::var_os("CARGO_ENCODED_RUSTFLAGS"),
            env::var_os("RUSTFLAGS"),
            &extra,
        )?;
        command.env("CARGO_ENCODED_RUSTFLAGS", flags);
    }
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
    let built = target_dir.join(triple).join("release").join("libmora_rt.a");
    let dir = target_dir.join("runtime").join(triple);
    let lib = dir.join(variant.file);
    fs::create_dir_all(&dir)
        .and_then(|()| fs::copy(&built, &lib))
        .map_err(|err| format!("cannot copy {}: {err}", built.display()))?;
    // The copy carries the DWARF of the runtime and of the prebuilt standard
    // library, which a macOS link would record in the executable's debug map
    // by the archive's absolute path (§13.2).
    strip_debug(&target_dir, &lib)?;
    Ok(Built { lib, native_libs })
}

/// The pinned `llvm-objcopy` installed under `target_dir` by
/// `cargo xtask sysroot`.
pub fn strip_tool(target_dir: &Path) -> PathBuf {
    BuildTool::Objcopy.installed(target_dir)
}

/// Strips debug information from the objects in `lib`, preserving symbol
/// tables and COFF short imports used to link the Windows runtime.
///
/// # Errors
///
/// Returns the failing archive or tool path if stripping fails.
pub fn strip_debug(target_dir: &Path, lib: &Path) -> Result<(), String> {
    let tool = strip_tool(target_dir);
    if !tool.is_file() {
        return Err(format!(
            "the strip tool {} is missing; run `cargo xtask sysroot` first",
            tool.display()
        ));
    }
    let data = fs::read(lib).map_err(paths::error_at(lib))?;
    let archive = ArchiveFile::parse(&*data).map_err(paths::error_at(lib))?;
    let mut members = Vec::new();
    let mut objects = HashSet::new();
    let mut mixed = false;
    for member in archive.members() {
        let member = member.map_err(paths::error_at(lib))?;
        let bytes = member.data(&*data).map_err(paths::error_at(lib))?;
        let is_object = object::File::parse(bytes).is_ok();
        if is_object {
            objects.insert(member.name());
        } else {
            mixed = true;
        }
        members.push((member.name(), bytes, is_object));
    }
    if !mixed {
        return strip_file(&tool, lib);
    }
    if objects.is_empty() {
        return Ok(());
    }

    // Replace objects in a copy so llvm-ar retains the archive format and
    // rebuilds its symbol index, including the symbols of short imports.
    let work = StripDir::create(lib)?;
    let copy = work.0.join("runtime.a");
    fs::copy(lib, &copy).map_err(paths::error_at(lib))?;
    let mut inputs = String::new();
    for (index, (name, bytes, is_object)) in members.into_iter().enumerate() {
        // Replace all occurrences of a selected name, in their original
        // order. Different directories keep duplicate names distinct.
        if !objects.contains(name) {
            continue;
        }
        let name = std::str::from_utf8(name).map_err(paths::error_at(lib))?;
        if !is_archive_member_name(name) {
            return Err(format!("invalid runtime object member name {name:?}"));
        }
        let dir = work.0.join(index.to_string());
        fs::create_dir(&dir).map_err(paths::error_at(&dir))?;
        let file = dir.join(name);
        fs::write(&file, bytes).map_err(paths::error_at(&file))?;
        if is_object {
            strip_file(&tool, &file)?;
        }
        // Writing to a String cannot fail.
        let _ = writeln!(inputs, "{index}/{name}");
    }
    // A response file also fits Windows command-line limits.
    let list = work.0.join("members.rsp");
    fs::write(&list, inputs).map_err(paths::error_at(&list))?;
    let archiver = BuildTool::Ar.installed(target_dir);
    let output = Command::new(&archiver)
        .current_dir(&work.0)
        .args(["r", "runtime.a", "@members.rsp"])
        .output()
        .map_err(paths::error_at(&archiver))?;
    if !output.status.success() {
        return Err(format!(
            "{}: {}",
            archiver.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    fs::rename(&copy, lib).map_err(paths::error_at(lib))
}

/// Whether the archive member name is one plain path component on every host.
fn is_archive_member_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && !mora_target::is_reserved_device_name(name)
}

struct StripDir(PathBuf);

impl StripDir {
    fn create(lib: &Path) -> Result<Self, String> {
        let dir = lib.with_added_extension("strip");
        match fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(paths::error_at(&dir)(err)),
        }
        fs::create_dir(&dir).map_err(paths::error_at(&dir))?;
        Ok(Self(dir))
    }
}

impl Drop for StripDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn strip_file(tool: &Path, lib: &Path) -> Result<(), String> {
    let output = Command::new(tool)
        .arg("--strip-debug")
        .arg(lib)
        .output()
        .map_err(|err| format!("cannot run {}: {err}", tool.display()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{} --strip-debug {} failed:\n{}",
        tool.display(),
        lib.display(),
        String::from_utf8_lossy(&output.stderr)
    ))
}

/// The members of the archive `lib` that have a DWARF section: `.debug_*` in
/// an ELF or COFF object, `__DWARF,__debug_*` in a Mach-O one.
pub fn members_with_debug_info(lib: &Path) -> Result<Vec<String>, String> {
    let fail = |err: &dyn std::fmt::Display| format!("cannot read {}: {err}", lib.display());
    let data = fs::read(lib).map_err(|err| fail(&err))?;
    let archive = ArchiveFile::parse(&*data).map_err(|err| fail(&err))?;
    let mut found = Vec::new();
    for member in archive.members() {
        let member = member.map_err(|err| fail(&err))?;
        let bytes = member.data(&*data).map_err(|err| fail(&err))?;
        // A member that is no object file holds no section.
        let has_debug = object::File::parse(bytes).is_ok_and(|file| {
            file.sections().any(|section| {
                let name = section.name().unwrap_or_default();
                name.starts_with(".debug_") || name.starts_with("__debug_")
            })
        });
        if has_debug {
            found.push(String::from_utf8_lossy(member.name()).into_owned());
        }
    }
    Ok(found)
}

/// Checks that no member of the archive `lib` has debug information.
pub fn check_stripped(lib: &Path) -> Result<(), String> {
    let members = members_with_debug_info(lib)?;
    if members.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} still has debug information in {}",
        lib.display(),
        members.join(", ")
    ))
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

/// Checks that `built` has no debug information, then links each of
/// [`TEST_PROGRAMS`] against it and checks how it ends;
/// see [`test_program`]. The host must be able to run programs for `target`.
pub fn test(root: &Path, target: &str, built: &Built) -> Result<(), String> {
    check_stripped(&built.lib)?;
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

    /// An object with the function `answer` and a debug section, in the
    /// format `format` (ELF, or Mach-O whose DWARF is `__DWARF,__debug_info`).
    fn object_with_debug(format: object::BinaryFormat, debug: bool) -> Vec<u8> {
        use object::write::{Object, Symbol, SymbolSection};
        use object::{Architecture, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope};

        let mut file = Object::new(format, Architecture::X86_64, Endianness::Little);
        let (segment, text, info) = if format == object::BinaryFormat::MachO {
            (&b"__TEXT"[..], &b"__text"[..], &b"__debug_info"[..])
        } else {
            (&b""[..], &b".text"[..], &b".debug_info"[..])
        };
        let section = file.add_section(segment.to_vec(), text.to_vec(), SectionKind::Text);
        file.set_section_data(section, vec![0xc3], 1);
        file.add_symbol(Symbol {
            name: b"answer".to_vec(),
            value: 0,
            size: 1,
            kind: SymbolKind::Text,
            scope: SymbolScope::Dynamic,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
        if debug {
            let segment = if format == object::BinaryFormat::MachO {
                b"__DWARF".to_vec()
            } else {
                Vec::new()
            };
            let dwarf = file.add_section(segment, info.to_vec(), SectionKind::Debug);
            file.set_section_data(dwarf, vec![0; 8], 1);
        }
        file.write().unwrap()
    }

    /// The bytes of an `ar` archive of `members`, by name.
    fn archive_of(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut bytes = b"!<arch>\n".to_vec();
        for (name, data) in members {
            // BSD extended names carry a literal slash in the name payload.
            let extended = name.contains('/');
            let (label, prefix) = if extended {
                (format!("#1/{}", name.len()), name.as_bytes())
            } else {
                (format!("{name}/"), &[][..])
            };
            let size = prefix.len() + data.len();
            let header = format!(
                "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                label, 0, 0, 0, 644, size
            );
            bytes.extend_from_slice(header.as_bytes());
            bytes.extend_from_slice(prefix);
            bytes.extend_from_slice(data);
            if size % 2 == 1 {
                bytes.push(b'\n');
            }
        }
        bytes
    }

    #[test]
    fn a_member_with_a_debug_section_is_found_in_either_format() {
        let dir = paths::scratch("debug-members");
        for format in [object::BinaryFormat::Elf, object::BinaryFormat::MachO] {
            let (with, without) = (
                object_with_debug(format, true),
                object_with_debug(format, false),
            );
            let archive = dir.join(format!("{format:?}.a"));
            fs::write(&archive, archive_of(&[("a.o", &without), ("b.o", &with)])).unwrap();
            assert_eq!(
                members_with_debug_info(&archive).unwrap(),
                ["b.o"],
                "{format:?}"
            );
            let message = check_stripped(&archive).unwrap_err();
            assert!(
                message.contains("b.o") && !message.contains("a.o"),
                "{message}"
            );
            fs::write(&archive, archive_of(&[("a.o", &without)])).unwrap();
            check_stripped(&archive).unwrap();
        }
    }

    /// CI runs `cargo xtask sysroot` first. A missing llvm-objcopy fails this
    /// test with the required tool's path and the command to install it.
    #[test]
    fn stripping_keeps_the_symbols_and_drops_every_debug_section() {
        let dir = paths::scratch("strip");
        let archive = dir.join("libx.a");
        let object = object_with_debug(object::BinaryFormat::Elf, true);
        fs::write(&archive, archive_of(&[("x.o", &object)])).unwrap();
        assert_eq!(members_with_debug_info(&archive).unwrap(), ["x.o"]);
        strip_debug(&paths::target_dir(&paths::root()), &archive).unwrap();
        check_stripped(&archive).unwrap();
        // The symbol table stays: a backtrace names Rust frames from it.
        let data = fs::read(&archive).unwrap();
        let members = object::read::archive::ArchiveFile::parse(&*data).unwrap();
        let mut names = Vec::new();
        for member in members.members() {
            let member = member.unwrap();
            let file = object::File::parse(member.data(&*data).unwrap()).unwrap();
            names.extend(
                object::Object::symbols(&file).filter_map(|symbol| {
                    object::ObjectSymbol::name(&symbol).ok().map(str::to_owned)
                }),
            );
        }
        assert!(names.contains(&"answer".to_owned()), "{names:?}");
    }

    #[test]
    fn stripping_a_mixed_archive_preserves_opaque_members_and_their_order() {
        let dir = paths::scratch("strip-mixed");
        let archive = dir.join("libmixed.a");
        let object = object_with_debug(object::BinaryFormat::Coff, true);
        let members: &[(&str, &[u8])] = &[
            ("x.o", b"first opaque member"),
            ("x.o", &object),
            ("extra", b"second opaque member"),
            ("y.o", &object),
        ];
        let work = dir.join("libmixed.a.strip");
        fs::create_dir(&work).unwrap();
        fs::write(work.join("stale"), b"previous run").unwrap();
        fs::write(&archive, archive_of(members)).unwrap();
        assert_eq!(members_with_debug_info(&archive).unwrap(), ["x.o", "y.o"]);
        strip_debug(&paths::target_dir(&paths::root()), &archive).unwrap();
        check_stripped(&archive).unwrap();
        let data = fs::read(&archive).unwrap();
        assert!(!work.exists());
        let result = ArchiveFile::parse(&*data).unwrap();
        let mut symbols = result.symbols().unwrap().unwrap();
        assert!(symbols.any(|s| s.unwrap().name() == b"answer"));
        let result: Vec<_> = result
            .members()
            .map(|member| {
                let member = member.unwrap();
                (member.name(), member.data(&*data).unwrap())
            })
            .collect();
        assert_eq!(result.len(), members.len());
        assert_eq!(result[0], (b"x.o".as_slice(), members[0].1));
        assert_eq!(result[2], (b"extra".as_slice(), members[2].1));
        for index in [1, 3] {
            assert_eq!(result[index].0, members[index].0.as_bytes());
            object::File::parse(result[index].1).unwrap();
        }
    }

    fn close_handle_import(target_dir: &Path) -> Vec<u8> {
        let lib = target_dir.join("sysroot/sysroot/x86_64-windows/libkernel32.a");
        let data = fs::read(lib).unwrap();
        let archive = ArchiveFile::parse(&*data).unwrap();
        archive
            .members()
            .map(|m| m.unwrap().data(&*data).unwrap())
            .find(|bytes| {
                object::read::coff::ImportFile::parse(*bytes)
                    .is_ok_and(|import| import.symbol() == b"CloseHandle")
            })
            .unwrap()
            .to_vec()
    }

    #[test]
    fn an_import_only_archive_stays_byte_for_byte_identical() {
        let dir = paths::scratch("strip-import-only");
        let target = paths::target_dir(&paths::root());
        let archive = dir.join("imports.a");
        let import = close_handle_import(&target);
        let bytes = archive_of(&[("kernel32.dll", &import)]);
        fs::write(&archive, &bytes).unwrap();
        strip_debug(&target, &archive).unwrap();
        assert_eq!(fs::read(&archive).unwrap(), bytes);
    }

    #[test]
    fn stripping_preserves_a_short_import_and_indexes_its_symbol() {
        let dir = paths::scratch("strip-short-import");
        let target = paths::target_dir(&paths::root());
        let archive = dir.join("mixed.a");
        let import = close_handle_import(&target);
        let object = object_with_debug(object::BinaryFormat::Coff, true);
        let bytes = archive_of(&[("x.o", &object), ("kernel32.dll", &import)]);
        fs::write(&archive, bytes).unwrap();
        strip_debug(&target, &archive).unwrap();
        check_stripped(&archive).unwrap();
        let bytes = fs::read(&archive).unwrap();
        let result = ArchiveFile::parse(&*bytes).unwrap();
        let mut symbols = result.symbols().unwrap().unwrap();
        let symbol = symbols
            .find(|s| s.as_ref().unwrap().name() == b"CloseHandle")
            .unwrap()
            .unwrap();
        let member = result.member(symbol.offset()).unwrap();
        assert_eq!(member.name(), b"kernel32.dll");
        assert_eq!(member.data(&*bytes).unwrap(), import);
    }

    #[test]
    fn an_unsafe_member_name_leaves_the_archive_untouched() {
        let dir = paths::scratch("strip-member-name");
        let target = paths::target_dir(&paths::root());
        let archive = dir.join("mixed.a");
        let object = object_with_debug(object::BinaryFormat::Coff, true);
        for name in ["..", "a/b", "con.o", "x."] {
            let bytes = archive_of(&[(name, &object), ("extra", b"opaque")]);
            fs::write(&archive, &bytes).unwrap();
            let message = strip_debug(&target, &archive).unwrap_err();
            assert!(message.contains(&format!("{name:?}")), "{message}");
            assert_eq!(fs::read(&archive).unwrap(), bytes);
        }
    }

    #[test]
    fn member_names_refuse_single_and_double_dots() {
        assert!(!is_archive_member_name(".") && !is_archive_member_name(".."));
    }

    #[test]
    fn member_names_refuse_path_separators() {
        assert!(!is_archive_member_name("a/b") && !is_archive_member_name(r"a\b"));
    }

    #[test]
    fn member_names_refuse_a_trailing_dot() {
        assert!(!is_archive_member_name("x."));
    }

    #[test]
    fn member_names_refuse_a_reserved_device() {
        assert!(!is_archive_member_name("CON.o"));
    }

    #[test]
    fn member_names_refuse_empty_names() {
        assert!(!is_archive_member_name(""));
    }

    #[test]
    fn member_names_refuse_characters_outside_the_portable_set() {
        assert!(!is_archive_member_name("a b") && !is_archive_member_name("é"));
    }

    #[test]
    fn member_names_accept_a_plain_component() {
        assert!(is_archive_member_name("unit-A_2.o"));
    }

    #[test]
    fn stripping_a_mixed_archive_cleans_up_after_a_tool_failure() {
        let dir = paths::scratch("strip-failure");
        let archive = dir.join("libx.a");
        let mut object = object_with_debug(object::BinaryFormat::Coff, true);
        // The COFF header and section table parse, but the first section's
        // PointerToRawData points past the member, so llvm-objcopy fails.
        object[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(object::File::parse(&*object).is_ok());
        let original = archive_of(&[("x.o", &object), ("extra", b"opaque")]);
        fs::write(&archive, &original).unwrap();
        let work = dir.join("libx.a.strip");
        fs::create_dir(&work).unwrap();
        let err = strip_debug(&paths::target_dir(&paths::root()), &archive).unwrap_err();
        assert!(err.contains("--strip-debug"), "{err}");
        assert_eq!(fs::read(&archive).unwrap(), original);
        assert!(!work.exists());
    }

    #[test]
    fn a_missing_strip_tool_is_an_error_that_names_its_path() {
        let dir = paths::scratch("no-strip");
        let tool = strip_tool(&dir);
        assert!(
            tool.starts_with(dir.join("sysroot-tools/bin")),
            "{}",
            tool.display()
        );
        let message = strip_debug(&dir, &dir.join("libx.a")).unwrap_err();
        assert!(message.contains(&tool.display().to_string()), "{message}");
    }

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
    fn an_ld_lld_target_builds_its_runtime_crt_static() {
        let flags = ["-C", "target-feature=+crt-static"];
        for name in builtin_names() {
            let target = Target::builtin(name).unwrap();
            let extra = runtime_rustflags(&target, None);
            if target.linker.flavor == LinkerFlavor::LdLld {
                assert_eq!(extra, flags, "{name}");
            } else {
                assert!(extra.is_empty(), "{name}");
            }
        }
        let mut target = Target::builtin("x86_64-linux").unwrap();
        target.linker.args.retain(|arg| arg != "-static");
        assert_eq!(runtime_rustflags(&target, None), flags);
    }

    #[test]
    fn a_staged_std_is_the_sysroot() {
        let target = Target::builtin("riscv64gc-linux").unwrap();
        let root = Path::new("a folder with 100% spaces");
        let extra = runtime_rustflags(&target, Some(root));
        assert_eq!(
            encoded_rustflags(None, None, &extra).unwrap(),
            "--sysroot\x1fa folder with 100% spaces\x1f-C\x1ftarget-feature=+crt-static"
        );
    }

    #[test]
    fn cargo_s_flags_come_first() {
        let extra = ["-C".into(), "target-feature=+crt-static".into()];
        let flags = |encoded, plain| encoded_rustflags(encoded, plain, &extra).unwrap();
        let plain = Some("-D  warnings ".into());
        assert_eq!(
            flags(Some("-A\x1fdead_code".into()), plain.clone()),
            "-A\x1fdead_code\x1f-C\x1ftarget-feature=+crt-static"
        );
        assert_eq!(
            flags(Some("".into()), plain.clone()),
            "-C\x1ftarget-feature=+crt-static"
        );
        assert_eq!(
            flags(None, plain),
            "-D\x1fwarnings\x1f-C\x1ftarget-feature=+crt-static"
        );
        assert_eq!(flags(None, None), "-C\x1ftarget-feature=+crt-static");
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let invalid = OsString::from_vec(vec![0xff]);
            assert!(encoded_rustflags(Some(invalid.clone()), None, &extra).is_err());
            assert!(encoded_rustflags(None, Some(invalid), &extra).is_err());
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
