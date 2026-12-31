// Test code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Builds of executables with the development toolchain, linked and run
//! (§14.14). They need `cargo xtask sysroot` and `cargo xtask runtime` to
//! have installed the toolchain for the host's target.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use mora_driver::{BuildError, Database, Loaded, Profile, ProjectFile, ProjectInput};
use mora_hir::test_support::codes;
use mora_link::{Host, Toolchain};
use mora_span::ProjectKind;
#[cfg(windows)]
use mora_target::LIBS_FILE;
use mora_target::Target;
use mora_test_support::Scratch;

/// A project folder's name that starts with `-` and holds a space and
/// quotes; Windows allows no `"` in a file name.
const ODD_NAME: &str = if cfg!(windows) { "-a b'c" } else { "-a b'c\"" };

/// The development toolchain, for the host's target, with every file its
/// links read.
fn dev_toolchain(target: &Target) -> Toolchain {
    let host = Host {
        sdk: None,
        windows: cfg!(windows),
    };
    let lib = mora_test_support::dev_toolchain(&target.name, &target.triple, |lib| {
        mora_link::toolchain_files(lib, target, &host).map_err(|error| error.to_string())
    })
    .unwrap_or_else(|problem| panic!("{problem}"));
    Toolchain::at(lib)
}

/// A new, empty folder of the test `name` under
/// `<CARGO_TARGET_TMPDIR>/mora-driver`, removed on drop.
fn scratch(name: &str) -> Scratch {
    Scratch::resolved(
        Path::new(env!("CARGO_TARGET_TMPDIR")).join("mora-driver"),
        name,
    )
}

/// The variable that names a file to copy the ELF test's executable to, so
/// that CI can read it after the test; CI sets it, a local run need not.
#[cfg(target_os = "linux")]
const KEEP_EXECUTABLE: &str = "MORA_KEEP_EXECUTABLE";

/// Copies `executable` to `to`, which must not exist: the copy is made by
/// an exclusive create, so it never replaces, removes or writes through
/// anything already there, a link included.
fn keep_executable(executable: &Path, to: &Path) -> io::Result<()> {
    let mut kept = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    io::copy(&mut fs::File::open(executable)?, &mut kept)?;
    Ok(())
}

#[test]
fn a_kept_executable_never_replaces_what_is_there() {
    let dir = scratch("kept-executable");
    let executable = dir.join("program");
    fs::write(&executable, "first").unwrap();
    let kept = dir.join("kept");
    keep_executable(&executable, &kept).unwrap();
    assert_eq!(fs::read(&kept).unwrap(), b"first");
    fs::write(&executable, "second").unwrap();
    let error = keep_executable(&executable, &kept).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&kept).unwrap(), b"first");
}

#[cfg(unix)]
#[test]
fn a_kept_executable_never_writes_through_a_link() {
    let dir = scratch("kept-executable-link");
    let executable = dir.join("program");
    fs::write(&executable, "program").unwrap();
    let elsewhere = dir.join("elsewhere");
    let link = dir.join("kept");
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let error = keep_executable(&executable, &link).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert!(!elsewhere.exists(), "the copy went through the link");
}

const HELLO: &str = "Console.WriteLine(\"Hello, world!\");\n";

/// Loads `text` as the entry file of the app `name` with the given `namespace`.
fn load_app(db: &mut Database, name: &str, namespace: Option<&str>, text: &str) -> Loaded {
    let entry = "src/Program.mr";
    mora_driver::load(
        db,
        ProjectInput {
            name: name.to_owned(),
            namespace: namespace.map(str::to_owned),
            kind: ProjectKind::App,
            entry: entry.to_owned(),
            files: vec![ProjectFile {
                path: entry.to_owned(),
                shown: entry.to_owned(),
                bytes: text.as_bytes().to_vec(),
            }],
            name_span: None,
            namespace_span: None,
        },
    )
    .unwrap()
}

/// Builds `text` as the entry file of an app into `out_dir` for the host in
/// `profile`.
fn build(text: &str, profile: Profile, out_dir: &Path) -> Result<PathBuf, BuildError> {
    let target = Target::host().unwrap();
    let toolchain = dev_toolchain(&target);
    mora_driver::on_compiler_stack(|| {
        let mut db = Database::shared();
        let loaded = load_app(&mut db, "users-api", None, text);
        mora_driver::build(&db, &loaded, &target, &profile, &toolchain, out_dir)
    })
    .unwrap()
}

fn run(executable: &Path) -> Output {
    Command::new(executable).output().unwrap()
}

#[test]
fn hello_builds_and_runs_in_both_profiles() {
    for profile in [Profile::dev(), Profile::release()] {
        let dir = scratch(&format!("hello-{}", profile.name.as_str()));
        let executable = build(HELLO, profile, &dir).unwrap();
        assert_eq!(executable.parent(), Some(&*dir));
        assert!(executable.with_extension("o").is_file());
        let output = run(&executable);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
            "Hello, world!\n"
        );
        assert_eq!(String::from_utf8_lossy(&output.stderr), "");
        assert_eq!(output.status.code(), Some(0), "{profile:?}");
    }
}

/// A panic below `Main` prints a backtrace that steps through the frames of
/// compiled code and names them by their symbols, demangled (§11.4, §13.7):
/// the unwind tables of the object are what let the unwinder pass them.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_backtrace_names_the_mora_functions_it_passes_through() {
    let text = "F(): int => panic(\"boom\");\nMain(): int { return F(); }\n";
    let dir = scratch("backtrace-names");
    let executable = build(text, Profile::dev(), &dir).unwrap();
    let output = run(&executable);
    assert_eq!(output.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let (first, second) = (stderr.find("UsersApi.F()"), stderr.find("UsersApi.Main"));
    assert!(
        matches!((first, second), (Some(first), Some(second)) if first < second),
        "{stderr}"
    );
    assert!(!stderr.contains("_M8UsersApi"), "{stderr}");
}

/// A build asked for the MIR writes it beside the executable: each function
/// once, one line between two, and none before the first.
#[test]
fn a_session_build_publishes_the_mir_it_was_asked_for() {
    let root = scratch("session-mir");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("mora.toml"), "[project]\nname = 'app'\n").unwrap();
    fs::write(
        root.join("src/Program.mr"),
        "Helper(): int { return 2; }\nreturn Helper();\n",
    )
    .unwrap();
    let target = Target::host().unwrap();
    let toolchain = dev_toolchain(&target);
    let report = mora_driver::on_compiler_stack(|| {
        mora_driver::Session::open(&root)
            .unwrap()
            .build(mora_driver::DiskBuild {
                target: mora_driver::TargetChoice::Host(&target),
                profile: mora_driver::ProfileName::Dev,
                emit: Some(mora_driver::Emit::Mir),
                toolchain: &toolchain,
                keep_for_run: false,
            })
    })
    .unwrap();
    let (built, diagnostics) = report.result.unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let mir = fs::read_to_string(built.output().with_extension("mir")).unwrap();
    assert!(!mir.starts_with('\n'), "{mir:?}");
    assert!(mir.contains("Helper"), "{mir}");
    assert!(mir.contains("\n\n"), "two functions, one line apart: {mir}");
}

/// A build asked for the Cranelift IR writes it beside the executable: one
/// function for each symbol of the object, the entry last.
#[test]
fn a_session_build_publishes_the_clif_it_was_asked_for() {
    let root = scratch("session-clif");
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("mora.toml"), "[project]\nname = 'app'\n").unwrap();
    fs::write(
        root.join("src/Program.mr"),
        "Helper(): int { return 2; }\nreturn Helper();\n",
    )
    .unwrap();
    let target = Target::host().unwrap();
    let toolchain = dev_toolchain(&target);
    let report = mora_driver::on_compiler_stack(|| {
        mora_driver::Session::open(&root)
            .unwrap()
            .build(mora_driver::DiskBuild {
                target: mora_driver::TargetChoice::Host(&target),
                profile: mora_driver::ProfileName::Dev,
                emit: Some(mora_driver::Emit::Clif),
                toolchain: &toolchain,
                keep_for_run: false,
            })
    })
    .unwrap();
    let (built, diagnostics) = report.result.unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let clif = fs::read_to_string(built.output().with_extension("clif")).unwrap();
    let headers: Vec<&str> = clif
        .lines()
        .filter_map(|line| line.strip_prefix("; "))
        .collect();
    assert_eq!(headers.last(), Some(&"__mora_main"), "{clif}");
    assert!(
        headers.iter().any(|symbol| symbol.contains("Helper")),
        "{clif}"
    );
    assert_eq!(clif.matches("function ").count(), headers.len(), "{clif}");
}

#[test]
fn a_project_in_an_odd_folder_builds_and_runs() {
    let dir = scratch("odd");
    let out_dir = dir.join(ODD_NAME);
    fs::create_dir(&out_dir).unwrap();
    let executable = build(HELLO, Profile::dev(), &out_dir).unwrap();
    assert!(executable.starts_with(&out_dir), "{}", executable.display());
    let output = run(&executable);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "Hello, world!\n"
    );
}

#[test]
fn a_program_with_an_error_is_not_linked() {
    let dir = scratch("error");
    let error = build("let x: int = \"one\";\n", Profile::dev(), &dir).unwrap_err();
    assert!(matches!(error, BuildError::Program(_)), "{error:?}");
    assert_eq!(error.to_string(), "the project reported diagnostics");
    assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
}

/// lld cannot write to a folder whose path holds `%`, so a build there is
/// refused with a link error that names the executable.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn an_output_folder_with_a_percent_is_a_link_error() {
    let dir = scratch("percent");
    let out_dir = dir.join("a%41b");
    fs::create_dir(&out_dir).unwrap();
    let error = build(HELLO, Profile::dev(), &out_dir).unwrap_err();
    let BuildError::Link(link) = &error else {
        panic!("{error:?}");
    };
    let mora_link::LinkError::PercentInOutput(path) = link else {
        panic!("{link:?}");
    };
    assert!(path.starts_with(&out_dir), "{}", path.display());
    let message = link.to_string();
    assert!(
        message.contains("use a folder whose path holds no `%`"),
        "{message}"
    );
}

const RETURN_THREE: &str = "let x = 4;\nreturn x - 1;\n";

#[test]
fn builders_require_an_entry_point_for_an_error_free_app() {
    use mora_codegen::CodegenError;

    let target = Target::host().unwrap();
    mora_driver::on_compiler_stack(|| {
        let mut db = Database::shared();
        let loaded = load_app(&mut db, "users-api", None, "class Only {}\n");
        assert!(mora_driver::check_loaded(&db, &loaded, None).is_empty());
        let profile = Profile::dev();
        for (builder, error) in [
            ("jit", mora_driver::jit(&db, &loaded, &profile).err()),
            (
                "object",
                mora_driver::object(&db, &loaded, &target, &profile).err(),
            ),
        ] {
            assert!(
                matches!(
                    error,
                    Some(BuildError::Internal(CodegenError::NoEntryPoint))
                ),
                "{builder}: {error:?}"
            );
        }
    })
    .unwrap();
}

#[test]
fn a_project_under_std_is_refused_before_code_generation() {
    let target = Target::host().unwrap();
    for (name, namespace) in [
        ("users-api", Some("Std")),
        ("users-api", Some("Std.Tools")),
        ("std", None),
    ] {
        let refused = |builder: &str, error: Option<BuildError>| {
            assert!(
                matches!(&error, Some(BuildError::Program(d)) if codes(d) == ["MR0503"]),
                "{builder} for {name} with namespace {namespace:?}: {error:?}"
            );
        };
        mora_driver::on_compiler_stack(|| {
            let mut db = Database::shared();
            let loaded = load_app(&mut db, name, namespace, RETURN_THREE);
            for profile in [Profile::dev(), Profile::release()] {
                refused("jit", mora_driver::jit(&db, &loaded, &profile).err());
                refused(
                    "object",
                    mora_driver::object(&db, &loaded, &target, &profile).err(),
                );
            }
        })
        .unwrap();
        let dir = scratch("under-std");
        refused(
            "build",
            build_named(name, namespace, RETURN_THREE, &dir).err(),
        );
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
    }
}

#[test]
fn a_std_like_namespace_still_builds() {
    let target = Target::host().unwrap();
    for namespace in [Some("StdLib"), None] {
        mora_driver::on_compiler_stack(|| {
            let mut db = Database::shared();
            let loaded = load_app(&mut db, "users-api", namespace, RETURN_THREE);
            let profile = Profile::dev();
            let jit = mora_driver::jit(&db, &loaded, &profile).unwrap();
            assert_eq!(jit.run_main(), 3);
            let bytes = mora_driver::object(&db, &loaded, &target, &profile).unwrap();
            assert!(!bytes.is_empty());
        })
        .unwrap();
        let dir = scratch("std-like");
        let error = build_named("users-api", namespace, RETURN_THREE, &dir).unwrap_err();
        assert!(matches!(error, BuildError::Link(_)), "{error:?}");
        assert!(dir.join("users-api.o").is_file());
    }
}

#[test]
fn a_missing_toolchain_is_a_link_error() {
    let dir = scratch("no-toolchain");
    let error = build_named("users-api", Some("UsersApi"), HELLO, &dir).err();
    assert!(matches!(error, Some(BuildError::Link(_))), "{error:?}");
}

/// Builds the app `name` of `text` into `out_dir` with a toolchain that
/// does not exist.
fn build_named(
    name: &str,
    namespace: Option<&str>,
    text: &str,
    out_dir: &Path,
) -> Result<PathBuf, BuildError> {
    let target = Target::host().unwrap();
    let toolchain = Toolchain::at(out_dir.join("missing"));
    mora_driver::on_compiler_stack(|| {
        let mut db = Database::shared();
        let loaded = load_app(&mut db, name, namespace, text);
        mora_driver::build(&db, &loaded, &target, &Profile::dev(), &toolchain, out_dir)
    })
    .unwrap()
}

/// The project's name becomes the names of the files the build writes, so
/// a name that is not one plain file name on every host (§17.2), such as one
/// that would reach out of the output folder, a device name Windows reserves
/// or one longer than 64 bytes, is refused before anything is written.
#[test]
fn a_project_name_that_is_not_a_plain_file_name_is_refused() {
    let dir = scratch("bad-name");
    let out_dir = dir.join("out");
    fs::create_dir(&out_dir).unwrap();
    let absolute = dir.join("abs").display().to_string();
    let long = "a".repeat(65);
    for name in [
        "../x",
        absolute.as_str(),
        "a/b",
        "a\\b",
        "..",
        "",
        "Users",
        "con",
        long.as_str(),
        "-x",
        "-",
    ] {
        let error = build_named(name, Some("UsersApi"), HELLO, &out_dir).err();
        assert!(
            matches!(&error, Some(BuildError::ProjectName(refused)) if refused == name),
            "{name}: {error:?}"
        );
    }
    // The name is checked before the program, so a program with an error
    // is refused for its name too.
    let error = build_named(
        "../x",
        Some("UsersApi"),
        "let x: int = \"one\";\n",
        &out_dir,
    )
    .err();
    assert!(
        matches!(&error, Some(BuildError::ProjectName(refused)) if refused == "../x"),
        "{error:?}"
    );
    assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 0);
}

#[test]
fn an_object_file_that_cannot_be_written_is_reported() {
    let dir = scratch("no-out-dir");
    let out_dir = dir.join("missing");
    let error = build_named("users-api", Some("UsersApi"), HELLO, &out_dir).err();
    assert!(
        matches!(&error, Some(BuildError::Write { path, .. }) if *path == out_dir.join("users-api.o")),
        "{error:?}"
    );
}

/// The executable is a static position-independent ELF file with no
/// interpreter and no shared library, a stack that is not executable,
/// relocations made read-only and bound at start, and an index of its
/// unwind tables for backtraces (§14.14). When `MORA_KEEP_EXECUTABLE`
/// names a file, the executable is copied there, where CI also shows what
/// `file` makes of it.
#[cfg(target_os = "linux")]
#[test]
fn a_linux_executable_is_static_pie_and_hardened() {
    use object::elf;
    use object::read::elf::{Dyn, ElfFile64, FileHeader, ProgramHeader};

    let dir = scratch("static-pie");
    let executable = build(HELLO, Profile::release(), &dir).unwrap();
    if let Some(to) = std::env::var_os(KEEP_EXECUTABLE) {
        keep_executable(&executable, Path::new(&to))
            .unwrap_or_else(|error| panic!("{KEEP_EXECUTABLE}={}: {error}", to.display()));
    }
    let data = fs::read(&executable).unwrap();
    let file = ElfFile64::<object::Endianness>::parse(&*data).unwrap();
    let endian = file.endian();
    assert_eq!(file.elf_header().e_type(endian), elf::ET_DYN);
    let headers = file.elf_program_headers();
    let of_type = |kind| headers.iter().filter(move |h| h.p_type(endian) == kind);
    assert_eq!(of_type(elf::PT_INTERP).count(), 0, "an interpreter");
    let stack: Vec<_> = of_type(elf::PT_GNU_STACK).collect();
    assert_eq!(stack.len(), 1);
    assert!(
        !stack[0].p_flags(endian).contains(elf::PF_X),
        "an executable stack"
    );
    assert_eq!(of_type(elf::PT_GNU_RELRO).count(), 1, "no RELRO");
    assert_eq!(
        of_type(elf::PT_GNU_EH_FRAME).count(),
        1,
        "no unwind table index, so a backtrace finds no frames"
    );
    let dynamic = headers
        .iter()
        .find_map(|h| h.dynamic(endian, &*data).unwrap())
        .expect("a dynamic segment");
    let tags: Vec<_> = dynamic
        .iter()
        .map(|d| (d.d_tag(endian), d.d_val(endian)))
        .collect();
    assert!(
        !tags.iter().any(|(tag, _)| *tag == elf::DT_NEEDED),
        "{tags:?}"
    );
    let flags = tags.iter().find(|(tag, _)| *tag == elf::DT_FLAGS);
    assert!(
        flags.is_some_and(|(_, value)| elf::DynamicFlags(*value).contains(elf::DF_BIND_NOW)),
        "{tags:?}"
    );
}

/// A Windows executable imports only system DLLs, and takes its C runtime
/// from the Universal CRT, never the legacy `msvcrt.dll` (§14.14).
#[cfg(windows)]
#[test]
fn a_windows_executable_imports_only_system_dlls() {
    let target = Target::host().unwrap();
    let toolchain = dev_toolchain(&target);
    for profile in [Profile::dev(), Profile::release()] {
        let dir = scratch(&format!("imports-{}", profile.name.as_str()));
        let executable = build(HELLO, profile, &dir).unwrap();
        let data = fs::read(&executable).unwrap();
        assert_system_imports(&toolchain, &target, &data);
    }
}

/// Asserts that the Windows executable `data`, linked for `target` with
/// `toolchain`, imports at least one DLL of the Universal CRT
/// (`api-ms-win-crt-*`) and no DLL but those and the system ones its link
/// brings: the Windows API sets (`api-ms-win-core-*`) and
/// `bcryptprimitives.dll`, which the runtime's standard library imports by
/// name, the DLL of each library the runtime recorded in its [`LIBS_FILE`],
/// and those of the system libraries the linker line adds. `msvcrt.dll` is
/// none of them.
#[cfg(windows)]
fn assert_system_imports(toolchain: &Toolchain, target: &Target, data: &[u8]) {
    let libs_path = toolchain.lib.join("rt").join(&target.name).join(LIBS_FILE);
    let text = fs::read_to_string(&libs_path).unwrap();
    let allowed: Vec<String> = mora_link::recorded_libs(&libs_path, &text)
        .unwrap()
        .into_iter()
        .chain([
            "advapi32",
            "shell32",
            "user32",
            "kernel32",
            "bcryptprimitives",
        ])
        .map(|name| format!("{name}.dll"))
        .collect();
    let dlls: Vec<String> = imported_dlls(data)
        .iter()
        .map(|dll| dll.to_ascii_lowercase())
        .collect();
    assert!(
        dlls.iter().any(|dll| dll.starts_with("api-ms-win-crt-")),
        "no DLL of the Universal CRT: {dlls:?}"
    );
    assert!(
        !dlls.iter().any(|dll| dll == "msvcrt.dll"),
        "the legacy C runtime: {dlls:?}"
    );
    for dll in &dlls {
        assert!(
            dll.starts_with("api-ms-win-crt-")
                || dll.starts_with("api-ms-win-core-")
                || allowed.contains(dll),
            "{dll} is no system DLL the link brings: {dlls:?}"
        );
    }
}

/// The DLLs the Windows executable `data` imports, from its import table
/// and its delay-load import table, in the order they appear.
#[cfg(windows)]
fn imported_dlls(data: &[u8]) -> Vec<String> {
    use object::LittleEndian as LE;
    use object::read::pe::PeFile64;

    let file = PeFile64::parse(data).unwrap();
    let mut dlls = Vec::new();
    if let Some(table) = file.import_table().unwrap() {
        let mut descriptors = table.descriptors().unwrap();
        while let Some(descriptor) = descriptors.next().unwrap() {
            let name = table.name(descriptor.name.get(LE)).unwrap();
            dlls.push(String::from_utf8_lossy(name).into_owned());
        }
    }
    if let Some(table) = file.delay_load_import_table().unwrap() {
        let mut descriptors = table.descriptors().unwrap();
        while let Some(descriptor) = descriptors.next().unwrap() {
            let name = table.name(descriptor.dll_name_rva.get(LE)).unwrap();
            dlls.push(String::from_utf8_lossy(name).into_owned());
        }
    }
    dlls
}
