//! `command`: the line of each flavor, paths taken from a project, the
//! recorded libraries, and what is refused.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use mora_link::{
    Host, LinkCommand, LinkError, LinkJob, MacosSdk, Toolchain, command, dsymutil, toolchain_files,
};
use mora_target::{LIBS_FILE, LinkerFlavor, ObjectFormat, Runtime, RuntimeBuild, Target};

use crate::fake::{self, HOSTED, PROJECT};

/// The SDK a macOS host reports in these tests.
fn sdk() -> MacosSdk {
    MacosSdk {
        path: PathBuf::from("/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk"),
        version: "15.2".to_owned(),
    }
}

/// The host each target links on natively.
fn native_host(target: &Target) -> Host {
    match target.object_format {
        ObjectFormat::Macho => Host {
            sdk: Some(sdk()),
            windows: false,
        },
        ObjectFormat::Coff => Host {
            sdk: None,
            windows: true,
        },
        ObjectFormat::Elf | ObjectFormat::Wasm => Host::default(),
    }
}

/// The command linking `objects` into `output` for `target`.
fn line(
    lib: &Path,
    target: &Target,
    objects: &[PathBuf],
    output: &Path,
    build: RuntimeBuild,
    host: &Host,
) -> Result<LinkCommand, LinkError> {
    let job = LinkJob {
        target,
        objects,
        output,
        build,
        dsym: None,
    };
    command(&Toolchain::at(lib), &job, host)
}

/// The objects and the output of a project in `<dir>/<PROJECT>`.
fn project(dir: &Path, target: &Target) -> (PathBuf, Vec<PathBuf>, PathBuf) {
    let project = dir.join(PROJECT);
    let objects = vec![project.join("main.o"), project.join("util.o")];
    let output = project.join(fake::executable(target));
    (project, objects, output)
}

fn builtin(name: &str) -> Target {
    Target::builtin(name).unwrap()
}

#[test]
fn each_hosted_target_links_with_its_flavor_line() {
    let dir = fake::scratch("lines");
    let targets = HOSTED.map(builtin);
    let lib = fake::toolchain(&dir, &targets.each_ref());
    let mut failures = Vec::new();
    for target in &targets {
        let (project, objects, output) = project(&dir, target);
        let host = native_host(target);
        let command = line(
            &lib,
            target,
            &objects,
            &output,
            RuntimeBuild::Release,
            &host,
        )
        .unwrap();
        let rendered = fake::render(&command, &lib, &project);
        failures.extend(fake::check_golden(&target.name, &rendered));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn the_debug_build_links_the_debug_runtime() {
    let dir = fake::scratch("debug-runtime");
    for name in HOSTED {
        let target = builtin(name);
        let lib = fake::toolchain(&dir, &[&target]);
        let (_, objects, output) = project(&dir, &target);
        let host = native_host(&target);
        let command = line(&lib, &target, &objects, &output, RuntimeBuild::Debug, &host).unwrap();
        let rt = lib.join("rt").join(name);
        assert!(
            command
                .args
                .contains(&rt.join("libmora_rt_debug.a").into_os_string()),
            "{name}: {command:?}"
        );
        assert!(
            !command
                .args
                .contains(&rt.join("libmora_rt.a").into_os_string()),
            "{name}: {command:?}"
        );
    }
}

#[test]
fn the_linker_program_has_the_host_suffix() {
    let dir = fake::scratch("host-suffix");
    let linux = builtin("x86_64-linux");
    let windows = builtin("x86_64-windows");
    let lib = fake::toolchain(&dir, &[&linux, &windows]);
    let bin = lib.join("ld").join("bin");
    let unix_host = Host::default();
    let windows_host = Host {
        sdk: None,
        windows: true,
    };
    for (target, host, program) in [
        (&linux, &unix_host, "ld.lld"),
        (&linux, &windows_host, "ld.lld.exe"),
        (&windows, &unix_host, "lld-link"),
        (&windows, &windows_host, "lld-link.exe"),
    ] {
        let (_, objects, output) = project(&dir, target);
        let command = line(&lib, target, &objects, &output, RuntimeBuild::Release, host).unwrap();
        assert_eq!(command.program, bin.join(program), "{}", target.name);
    }
}

#[test]
fn a_windows_target_links_from_another_host_with_the_same_arguments() {
    let dir = fake::scratch("cross-windows");
    let target = builtin("x86_64-windows");
    let lib = fake::toolchain(&dir, &[&target]);
    let (_, objects, output) = project(&dir, &target);
    let build = RuntimeBuild::Release;
    let native = line(
        &lib,
        &target,
        &objects,
        &output,
        build,
        &native_host(&target),
    )
    .unwrap();
    let cross = line(&lib, &target, &objects, &output, build, &Host::default()).unwrap();
    assert_eq!(cross.args, native.args);
}

/// The argument that names `output` on `target`'s line.
fn output_arg(target: &Target, output: &Path) -> OsString {
    match target.linker.flavor {
        LinkerFlavor::LldLink => {
            let mut arg = OsString::from("-out:");
            arg.push(output);
            arg
        }
        _ => output.as_os_str().to_owned(),
    }
}

#[test]
fn project_paths_are_whole_absolute_arguments() {
    let dir = fake::scratch("project-paths");
    let targets = HOSTED.map(builtin);
    let lib = fake::toolchain(&dir, &targets.each_ref());
    for target in &targets {
        let (_, objects, output) = project(&dir, target);
        let host = native_host(target);
        let command = line(
            &lib,
            target,
            &objects,
            &output,
            RuntimeBuild::Release,
            &host,
        )
        .unwrap();
        for path in objects.iter().chain([&output]) {
            assert!(path.is_absolute());
            let arg = if *path == output {
                output_arg(target, path)
            } else {
                path.as_os_str().to_owned()
            };
            let count = command.args.iter().filter(|a| **a == arg).count();
            assert_eq!(count, 1, "{}: {path:?} in {command:?}", target.name);
        }
    }
}

#[test]
fn relative_paths_become_absolute() {
    let dir = fake::scratch("relative-paths");
    let cwd = std::env::current_dir().unwrap();
    for name in HOSTED {
        let target = builtin(name);
        let lib = fake::toolchain(&dir, &[&target]);
        let objects = [Path::new(PROJECT).join("main.o")];
        let output = Path::new(PROJECT).join(fake::executable(&target));
        let host = native_host(&target);
        let command = line(
            &lib,
            &target,
            &objects,
            &output,
            RuntimeBuild::Release,
            &host,
        )
        .unwrap();
        assert!(
            command
                .args
                .contains(&cwd.join(&objects[0]).into_os_string()),
            "{name}: {command:?}"
        );
        assert!(
            command
                .args
                .contains(&output_arg(&target, &cwd.join(&output))),
            "{name}: {command:?}"
        );
    }
}

#[test]
fn a_relative_toolchain_becomes_absolute() {
    let target = builtin("x86_64-linux");
    let dir = fake::scratch("relative-toolchain");
    let (_, objects, output) = project(&dir, &target);
    let relative = Path::new("no-such-toolchain");
    let err = line(
        relative,
        &target,
        &objects,
        &output,
        RuntimeBuild::Release,
        &Host::default(),
    )
    .unwrap_err();
    let toolchain = std::env::current_dir().unwrap().join(relative);
    let expected = toolchain
        .join("rt")
        .join("x86_64-linux")
        .join(mora_target::LIBS_FILE);
    assert!(
        matches!(&err, LinkError::ToolchainFileMissing { lib, path } if *lib == toolchain && *path == expected),
        "{err:?}"
    );
}

/// The arguments of `target`'s line that name a file under
/// `lib/sysroot/<target>/`, by file name.
fn sysroot_files(command: &LinkCommand, lib: &Path, target: &Target) -> Vec<String> {
    let sysroot = lib.join("sysroot").join(&target.name);
    command
        .args
        .iter()
        .filter_map(|arg| Path::new(arg).strip_prefix(&sysroot).ok())
        .map(|file| file.to_str().unwrap().to_owned())
        .collect()
}

#[test]
fn the_static_guest_links_with_the_non_pie_start_files() {
    let dir = fake::scratch("static-guest");
    let target = builtin("riscv64gc-linux");
    let lib = fake::toolchain(&dir, &[&target]);
    let (_, objects, output) = project(&dir, &target);
    let host = Host::default();
    let command = line(
        &lib,
        &target,
        &objects,
        &output,
        RuntimeBuild::Release,
        &host,
    )
    .unwrap();
    assert!(command.args.contains(&OsString::from("-static")));
    for flag in ["-pie", "--no-dynamic-linker"] {
        assert!(!command.args.contains(&OsString::from(flag)), "{command:?}");
    }
    let sysroot = Path::new("sysroot").join(&target.name);
    let root = lib.join(&sysroot);
    let inputs = [
        root.join("crt1.o"),
        root.join("crti.o"),
        root.join("crtbegin.o"),
        objects[0].clone(),
        objects[1].clone(),
        lib.join("rt").join(&target.name).join("libmora_rt.a"),
        root.join("libunwind.a"),
        root.join("libc.a"),
        root.join("crtend.o"),
        root.join("crtn.o"),
    ];
    assert!(
        command.args.ends_with(&inputs.map(PathBuf::into_os_string)),
        "{command:?}"
    );
    let files = files_of(&lib, &target, &host);
    for file in ["crt1.o", "crtbegin.o", "crtend.o"] {
        assert!(files.contains(&sysroot.join(file)), "{files:?}");
    }
    for file in ["rcrt1.o", "crtbeginS.o", "crtendS.o"] {
        assert!(!files.contains(&sysroot.join(file)), "{files:?}");
    }
}

#[test]
fn the_recorded_libraries_follow_the_runtime() {
    let dir = fake::scratch("recorded-libs");
    let linux = builtin("x86_64-linux");
    let lib = fake::toolchain(&dir, &[&linux]);
    let (_, objects, output) = project(&dir, &linux);
    let host = Host::default();
    let musl = line(
        &lib,
        &linux,
        &objects,
        &output,
        RuntimeBuild::Release,
        &host,
    )
    .unwrap();
    assert_eq!(
        sysroot_files(&musl, &lib, &linux),
        [
            "rcrt1.o",
            "crti.o",
            "crtbeginS.o",
            "libunwind.a",
            "libc.a",
            "crtendS.o",
            "crtn.o"
        ]
    );
    // Libraries on one line, and a CRLF line end, read the same.
    fake::write_libs(&lib, &linux, "-lunwind  -lc\r\n");
    let one_line = line(
        &lib,
        &linux,
        &objects,
        &output,
        RuntimeBuild::Release,
        &host,
    )
    .unwrap();
    assert_eq!(one_line, musl);
    // An empty file records no library.
    fake::write_libs(&lib, &linux, "");
    let none = line(
        &lib,
        &linux,
        &objects,
        &output,
        RuntimeBuild::Release,
        &host,
    )
    .unwrap();
    assert_eq!(
        sysroot_files(&none, &lib, &linux),
        ["rcrt1.o", "crti.o", "crtbeginS.o", "crtendS.o", "crtn.o"]
    );
}

#[test]
fn a_libs_file_with_anything_but_libraries_is_refused() {
    let dir = fake::scratch("bad-libs");
    for name in ["x86_64-linux", "aarch64-macos"] {
        let target = builtin(name);
        let lib = fake::toolchain(&dir, &[&target]);
        let (_, objects, output) = project(&dir, &target);
        let host = native_host(&target);
        for bad in [
            "-static",
            "-L/usr/lib",
            "/usr/lib/libc.a",
            "c",
            "-l",
            "-l../x",
            "-lsub/x",
            "-lsub\\x",
            "-lc -static",
        ] {
            let path = fake::write_libs(&lib, &target, &format!("-lunwind\n{bad}\n-lc\n"));
            let err = line(
                &lib,
                &target,
                &objects,
                &output,
                RuntimeBuild::Release,
                &host,
            )
            .unwrap_err();
            let LinkError::LibsLine { path: at, line } = &err else {
                panic!("{name} `{bad}`: {err:?}");
            };
            assert_eq!((at, line.as_str()), (&path, bad), "{name}");
            let message = err.to_string();
            assert!(
                message.contains(bad) && message.contains("-l<name>"),
                "{message}"
            );
        }
    }
}

#[test]
fn a_missing_libs_file_is_a_missing_toolchain_file() {
    let dir = fake::scratch("no-libs");
    let target = builtin("x86_64-linux");
    let lib = dir.join("lib");
    let (_, objects, output) = project(&dir, &target);
    let err = line(
        &lib,
        &target,
        &objects,
        &output,
        RuntimeBuild::Release,
        &Host::default(),
    )
    .unwrap_err();
    let expected = lib
        .join("rt")
        .join("x86_64-linux")
        .join(mora_target::LIBS_FILE);
    assert!(
        matches!(&err, LinkError::ToolchainFileMissing { lib: at, path } if *at == lib && *path == expected),
        "{err:?}"
    );
}

#[test]
fn the_core_runtime_is_refused() {
    let dir = fake::scratch("core");
    let mut target = builtin("x86_64-linux");
    target.runtime = Runtime::Core;
    let lib = fake::toolchain(&dir, &[&target]);
    let (_, objects, output) = project(&dir, &target);
    let err = line(
        &lib,
        &target,
        &objects,
        &output,
        RuntimeBuild::Release,
        &Host::default(),
    )
    .unwrap_err();
    assert!(matches!(err, LinkError::Unsupported(_)), "{err:?}");
    assert!(err.to_string().contains("core runtime"), "{err}");
}

/// The toolchain files of `target` on `host` in the toolchain at `lib`.
fn files_of(lib: &Path, target: &Target, host: &Host) -> Vec<PathBuf> {
    toolchain_files(lib, target, host).unwrap()
}

/// The paths under `lib`, relative to it, that `command` names: its
/// program and its arguments.
fn toolchain_paths(command: &LinkCommand, lib: &Path) -> Vec<PathBuf> {
    std::iter::once(command.program.as_os_str())
        .chain(command.args.iter().map(|arg| arg.as_os_str()))
        .filter_map(|arg| Path::new(arg).strip_prefix(lib).ok())
        .map(Path::to_path_buf)
        .collect()
}

/// A target's toolchain files are exactly the toolchain's paths the line
/// of each build names, the linker included, and the runtime's
/// [`LIBS_FILE`], each once.
#[test]
fn the_toolchain_files_are_what_the_lines_of_both_builds_read() {
    let dir = fake::scratch("toolchain-files");
    let targets = HOSTED.map(builtin);
    let lib = fake::toolchain(&dir, &targets.each_ref());
    let windows_host = Host {
        sdk: None,
        windows: true,
    };
    for target in &targets {
        let hosts = match target.object_format {
            ObjectFormat::Macho => vec![native_host(target)],
            _ => vec![Host::default(), windows_host.clone()],
        };
        for host in hosts {
            let (_, objects, output) = project(&dir, target);
            let mut expected = Vec::new();
            for build in [RuntimeBuild::Release, RuntimeBuild::Debug] {
                let command = line(&lib, target, &objects, &output, build, &host).unwrap();
                for path in toolchain_paths(&command, &lib) {
                    if !expected.contains(&path) {
                        expected.push(path);
                    }
                }
            }
            expected.push(Path::new("rt").join(&target.name).join(LIBS_FILE));
            let files = files_of(&lib, target, &host);
            let mut unique = files.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), files.len(), "{}: {files:?}", target.name);
            expected.sort();
            assert_eq!(unique, expected, "{} on {host:?}", target.name);
        }
    }
}

/// A toolchain without the runtime's [`LIBS_FILE`] still lists it, and the
/// start files and libraries every link reads, so a check names it missing.
#[test]
fn a_toolchain_without_its_libs_file_lists_it() {
    let dir = fake::scratch("toolchain-files-no-libs");
    let target = builtin("x86_64-linux");
    let lib = dir.join("lib");
    let files = files_of(&lib, &target, &Host::default());
    let sysroot = Path::new("sysroot").join("x86_64-linux");
    for file in [
        Path::new("rt").join("x86_64-linux").join(LIBS_FILE),
        sysroot.join("rcrt1.o"),
        Path::new("rt")
            .join("x86_64-linux")
            .join("libmora_rt_debug.a"),
    ] {
        assert!(files.contains(&file), "{}: {files:?}", file.display());
    }
    assert!(!files.contains(&sysroot.join("libc.a")), "{files:?}");
}

/// A macOS target on a host whose SDK was not looked up reads only the
/// runtime from the toolchain: `xcrun` and the SDK lie outside it.
#[test]
fn a_macos_target_without_an_sdk_needs_only_the_runtime() {
    let dir = fake::scratch("toolchain-files-macos");
    let targets = ["aarch64-macos", "x86_64-macos"].map(builtin);
    let lib = fake::toolchain(&dir, &targets.each_ref());
    for target in &targets {
        let name = &target.name;
        let rt = Path::new("rt").join(name);
        assert_eq!(
            files_of(&lib, target, &Host::default()),
            [
                rt.join("libmora_rt.a"),
                rt.join("libmora_rt_debug.a"),
                rt.join(LIBS_FILE),
            ],
            "{name}"
        );
    }
}

/// A [`LIBS_FILE`] that holds something other than libraries is reported,
/// not read as no libraries.
#[test]
fn the_toolchain_files_report_a_malformed_libs_file() {
    let dir = fake::scratch("toolchain-files-bad-libs");
    let target = builtin("x86_64-linux");
    let lib = dir.join("lib");
    let path = fake::write_libs(&lib, &target, "-lc\n--whole-archive\n");
    let err = toolchain_files(&lib, &target, &Host::default()).unwrap_err();
    assert!(
        matches!(&err, LinkError::LibsLine { path: at, line } if *at == path && line == "--whole-archive"),
        "{err:?}"
    );
}

/// A toolchain folder `lld-link` would read as an option is refused on a
/// host other than Windows.
#[cfg(unix)]
#[test]
fn the_toolchain_files_refuse_a_folder_lld_link_reads_as_an_option() {
    let target = builtin("x86_64-windows");
    let lib = Path::new("/a:b/lib");
    let err = toolchain_files(lib, &target, &Host::default()).unwrap_err();
    assert!(
        matches!(&err, LinkError::AmbiguousPath(path) if path.starts_with("/a:b")),
        "{err:?}"
    );
}

/// A folder where the [`LIBS_FILE`] belongs is no list: the file is still
/// listed, so a check names it, and no recorded library is.
#[test]
fn a_folder_in_place_of_the_libs_file_is_listed_without_libraries() {
    let dir = fake::scratch("toolchain-files-libs-folder");
    let target = builtin("x86_64-linux");
    let lib = dir.join("lib");
    let libs = Path::new("rt").join("x86_64-linux").join(LIBS_FILE);
    fs::create_dir_all(lib.join(&libs)).unwrap();
    let files = files_of(&lib, &target, &Host::default());
    assert!(files.contains(&libs), "{files:?}");
    let sysroot = Path::new("sysroot").join("x86_64-linux");
    for name in ["libc.a", "libunwind.a"] {
        assert!(!files.contains(&sysroot.join(name)), "{files:?}");
    }
}

/// A [`LIBS_FILE`] that cannot be read is an I/O error.
#[cfg(unix)]
#[test]
fn the_toolchain_files_report_an_unreadable_libs_file() {
    let dir = fake::scratch("toolchain-files-unreadable");
    let target = builtin("x86_64-linux");
    let lib = dir.join("lib");
    let path = fake::write_libs(&lib, &target, fake::MUSL_LIBS);
    let _mode = mora_test_support::ModeGuard::set(&path, 0o000);
    // A user who reads every file anyway, as root does, cannot test this.
    if fs::read(&path).is_ok() {
        return;
    }
    let err = toolchain_files(&lib, &target, &Host::default()).unwrap_err();
    assert_io_error_of(&err, &path);
}

/// A toolchain that lacks a start file of the target's links is named
/// incomplete by that file.
#[test]
fn a_toolchain_missing_a_start_file_is_named_by_it() {
    let dir = fake::scratch("toolchain-files-start");
    let target = builtin("x86_64-linux");
    let lib = fake::toolchain(&dir, &[&target]);
    let host = Host::default();
    for file in files_of(&lib, &target, &host) {
        if !lib.join(&file).is_file() {
            fake::touch(&lib.join(file));
        }
    }
    let start = Path::new("sysroot").join("x86_64-linux").join("rcrt1.o");
    fs::remove_file(lib.join(&start)).unwrap();
    let problem = mora_test_support::toolchain_at(&lib, &target.name, &target.triple, |lib| {
        toolchain_files(lib, &target, &host).map_err(|error| error.to_string())
    })
    .unwrap_err();
    assert!(
        problem.contains(&format!("which lacks {};", start.display())),
        "{problem}"
    );
}

#[test]
fn the_files_of_a_core_runtime_target_are_refused() {
    let mut target = builtin("x86_64-linux");
    target.runtime = Runtime::Core;
    let err = toolchain_files(Path::new("lib"), &target, &Host::default()).unwrap_err();
    assert!(matches!(err, LinkError::Unsupported(_)), "{err:?}");
}

#[test]
fn wasm_ld_is_refused() {
    let dir = fake::scratch("wasm");
    let mut target = builtin("x86_64-linux");
    target.object_format = ObjectFormat::Wasm;
    target.linker.flavor = LinkerFlavor::WasmLd;
    // A toolchain with no file at all: the refusal comes before any read.
    let lib = dir.join("lib");
    let (_, objects, output) = project(&dir, &target);
    let err = line(
        &lib,
        &target,
        &objects,
        &output,
        RuntimeBuild::Release,
        &Host::default(),
    )
    .unwrap_err();
    assert!(matches!(err, LinkError::Unsupported(_)), "{err:?}");
    assert!(err.to_string().contains("wasm-ld"), "{err}");
}

#[test]
fn an_arch_without_a_machine_name_is_refused() {
    let dir = fake::scratch("arch");
    for name in ["x86_64-windows", "aarch64-macos"] {
        let mut target = builtin(name);
        target.arch = "riscv64".to_owned();
        // A toolchain with no file at all: the refusal comes before any read.
        let lib = dir.join("lib");
        let (_, objects, output) = project(&dir, &target);
        let host = native_host(&target);
        let err = line(
            &lib,
            &target,
            &objects,
            &output,
            RuntimeBuild::Release,
            &host,
        )
        .unwrap_err();
        assert!(matches!(err, LinkError::Unsupported(_)), "{name}: {err:?}");
        assert!(err.to_string().contains("riscv64"), "{err}");
    }
}

/// The command that writes the debug bundle of linking `objects` into
/// `output` for `target`, when `dsym` is given.
fn dsymutil_line(
    lib: &Path,
    target: &Target,
    dsym: Option<&Path>,
    output: &Path,
) -> Result<Option<LinkCommand>, LinkError> {
    let objects = [output.with_extension("o")];
    let job = LinkJob {
        target,
        objects: &objects,
        output,
        build: RuntimeBuild::Release,
        dsym,
    };
    dsymutil(&Toolchain::at(lib), &job)
}

#[test]
fn a_macos_job_with_a_debug_bundle_gets_a_dsymutil_line() {
    let dir = fake::scratch("dsymutil-line");
    for name in ["aarch64-macos", "x86_64-macos"] {
        let target = builtin(name);
        let lib = fake::toolchain(&dir, &[&target]);
        let (project, _, output) = project(&dir, &target);
        let dsym = project.join("hello.dSYM");
        let line = dsymutil_line(&lib, &target, Some(&dsym), &output)
            .unwrap()
            .unwrap_or_else(|| panic!("{name}: no line"));
        // `xcrun` finds `dsymutil`; every path is absolute and one argument.
        assert_eq!(line.program, Path::new("/usr/bin/xcrun"), "{name}");
        let args: Vec<OsString> = vec![
            "dsymutil".into(),
            output.clone().into_os_string(),
            "-o".into(),
            dsym.clone().into_os_string(),
            // The debug map names the objects relative to the work folder.
            "--oso-prepend-path".into(),
            project.clone().into_os_string(),
        ];
        assert_eq!(line.args, args, "{name}");
        assert!(output.is_absolute() && dsym.is_absolute(), "{name}");
    }
}

#[test]
fn a_job_without_a_debug_bundle_or_for_another_format_has_no_dsymutil_line() {
    let dir = fake::scratch("no-dsymutil-line");
    for name in HOSTED {
        let target = builtin(name);
        let lib = fake::toolchain(&dir, &[&target]);
        let (project, _, output) = project(&dir, &target);
        let none = dsymutil_line(&lib, &target, None, &output).unwrap();
        assert!(none.is_none(), "{name}: {none:?}");
        if target.object_format != ObjectFormat::Macho {
            let dsym = project.join("hello.dSYM");
            let line = dsymutil_line(&lib, &target, Some(&dsym), &output).unwrap();
            assert!(line.is_none(), "{name}: {line:?}");
        }
    }
}

#[test]
fn a_relative_debug_bundle_becomes_absolute() {
    let dir = fake::scratch("relative-dsym");
    let target = builtin("aarch64-macos");
    let lib = fake::toolchain(&dir, &[&target]);
    let (_, _, output) = project(&dir, &target);
    let line = dsymutil_line(&lib, &target, Some(Path::new("hello.dSYM")), &output)
        .unwrap()
        .unwrap();
    let bundle = Path::new(&line.args[3]);
    assert!(bundle.is_absolute(), "{bundle:?}");
    assert!(bundle.ends_with("hello.dSYM"), "{bundle:?}");
}

#[test]
fn a_macos_target_needs_the_sdk() {
    let dir = fake::scratch("no-sdk");
    let target = builtin("aarch64-macos");
    let lib = fake::toolchain(&dir, &[&target]);
    let (_, objects, output) = project(&dir, &target);
    let err = line(
        &lib,
        &target,
        &objects,
        &output,
        RuntimeBuild::Release,
        &Host::default(),
    )
    .unwrap_err();
    assert!(matches!(err, LinkError::ToolMissing { .. }), "{err:?}");
    assert!(err.to_string().contains("xcode-select --install"), "{err}");
}

/// On a host other than Windows, lld-link reads an argument such as
/// `/out:x/main.o` as the option `/out:`.
#[cfg(unix)]
#[test]
fn lld_link_refuses_a_path_that_reads_as_an_option() {
    let dir = fake::scratch("ambiguous");
    let windows = builtin("x86_64-windows");
    let linux = builtin("x86_64-linux");
    let lib = fake::toolchain(&dir, &[&windows, &linux]);
    let ambiguous = PathBuf::from("/out:x/main.o");
    let objects = [dir.join("main.o"), ambiguous.clone()];
    let output = dir.join("main.exe");
    let build = RuntimeBuild::Release;
    let err = line(&lib, &windows, &objects, &output, build, &Host::default()).unwrap_err();
    assert!(
        matches!(&err, LinkError::AmbiguousPath(path) if *path == ambiguous),
        "{err:?}"
    );
    assert!(err.to_string().contains("/out:x/main.o"), "{err}");
    // The output, written `-out:<path>`, is checked too.
    let err = line(
        &lib,
        &windows,
        &objects[..1],
        &ambiguous,
        build,
        &Host::default(),
    )
    .unwrap_err();
    assert!(
        matches!(&err, LinkError::AmbiguousPath(path) if *path == ambiguous),
        "{err:?}"
    );
    // Only the first component counts: `:` deeper down is a plain name.
    let deep = [dir.join("a:b/main.o")];
    line(&lib, &windows, &deep, &output, build, &Host::default()).unwrap();
    // On Windows, and for ld.lld, the path is a file.
    let windows_host = Host {
        sdk: None,
        windows: true,
    };
    line(&lib, &windows, &objects, &output, build, &windows_host).unwrap();
    line(&lib, &linux, &objects, &output, build, &Host::default()).unwrap();
}

/// Asserts that `err` is the I/O error of `path`, printed after the path
/// and given as the error's source.
fn assert_io_error_of(err: &LinkError, path: &Path) {
    use std::error::Error as _;

    let LinkError::Io { path: at, source } = err else {
        panic!("{err:?}");
    };
    assert_eq!(at, path);
    assert_eq!(err.to_string(), format!("{}: {source}", path.display()));
    assert!(
        err.source()
            .is_some_and(|cause| cause.to_string() == source.to_string())
    );
}

#[test]
fn a_path_that_cannot_be_made_absolute_is_an_io_error() {
    let dir = fake::scratch("not-absolute");
    let target = builtin("x86_64-linux");
    let lib = fake::toolchain(&dir, &[&target]);
    let (_, _, output) = project(&dir, &target);
    // No path can be made of an empty one.
    let objects = [PathBuf::new()];
    let err = line(
        &lib,
        &target,
        &objects,
        &output,
        RuntimeBuild::Release,
        &Host::default(),
    )
    .unwrap_err();
    assert_io_error_of(&err, Path::new(""));
}

#[test]
fn a_libs_file_that_cannot_be_read_is_an_io_error() {
    use std::error::Error as _;

    let dir = fake::scratch("libs-unreadable");
    let target = builtin("x86_64-linux");
    let lib = dir.join("lib");
    // A folder where the file should be: it exists, but is no file.
    let libs = lib
        .join("rt")
        .join("x86_64-linux")
        .join(mora_target::LIBS_FILE);
    fs::create_dir_all(&libs).unwrap();
    let (_, objects, output) = project(&dir, &target);
    let err = line(
        &lib,
        &target,
        &objects,
        &output,
        RuntimeBuild::Release,
        &Host::default(),
    )
    .unwrap_err();
    assert_io_error_of(&err, &libs);
    // Only an I/O error has a source.
    assert!(LinkError::FileMissing(libs).source().is_none());
}

/// `ld.lld` and `lld-link` cannot write to an output path that holds `%`,
/// which they replace when they name the file they write first, so the
/// line is refused with the path; the macOS linker is another program, and
/// a `%` in an input path is read as it is.
#[test]
fn an_output_path_with_a_percent_is_refused_for_lld() {
    let dir = fake::scratch("percent");
    let targets = HOSTED.map(builtin);
    let lib = fake::toolchain(&dir, &targets.each_ref());
    let folder = dir.join("a%41b");
    for target in &targets {
        let host = native_host(target);
        let build = RuntimeBuild::Release;
        let objects = [dir.join("main.o")];
        let output = folder.join(fake::executable(target));
        let result = line(&lib, target, &objects, &output, build, &host);
        if target.object_format == ObjectFormat::Macho {
            result.unwrap();
        } else {
            let err = result.unwrap_err();
            assert!(
                matches!(&err, LinkError::PercentInOutput(path) if *path == output),
                "{}: {err:?}",
                target.name
            );
            let message = err.to_string();
            assert!(
                message.contains(&output.display().to_string())
                    && message.contains("`%`")
                    && message.contains("use a folder whose path holds no `%`"),
                "{message}"
            );
        }
        // An object in such a folder is no output.
        let objects = [folder.join("main.o")];
        let output = dir.join(fake::executable(target));
        line(&lib, target, &objects, &output, build, &host).unwrap();
    }
}

/// Set in the child process of
/// `a_relative_output_is_checked_for_a_percent_where_it_lands`, which runs
/// in a folder whose path holds `%`.
const PERCENT_CHILD: &str = "MORA_LINK_PERCENT_CHILD";

/// The output is checked for `%` once made absolute: a relative one
/// written in a folder whose path holds `%` is refused with the path it
/// names.
#[test]
fn a_relative_output_is_checked_for_a_percent_where_it_lands() {
    let dir = fake::scratch("percent-relative");
    let folder = dir.join("a%41b");
    fs::create_dir_all(&folder).unwrap();
    mora_test_support::assert_child_passes(
        mora_test_support::child_test("command::relative_percent_output_in_child", PERCENT_CHILD)
            .current_dir(&folder),
    );
}

#[test]
#[ignore = "runs in a child process"]
fn relative_percent_output_in_child() {
    mora_test_support::only_in_child(PERCENT_CHILD, || {
        let here = std::env::current_dir().unwrap();
        let dir = fake::scratch("percent-relative-child");
        let target = builtin("x86_64-linux");
        let lib = fake::toolchain(&dir, &[&target]);
        let objects = [dir.join("main.o")];
        let output = Path::new("main");
        let build = RuntimeBuild::Release;
        let err = line(&lib, &target, &objects, output, build, &Host::default()).unwrap_err();
        assert!(
            matches!(&err, LinkError::PercentInOutput(path) if *path == here.join("main")),
            "{err:?}"
        );
    });
}

/// A toolchain whose folder holds `%` lists its files as any other: only
/// an output is refused for `%`, and the toolchain is no output.
#[test]
fn a_toolchain_in_a_folder_with_a_percent_lists_its_files() {
    let dir = fake::scratch("percent-toolchain");
    let target = builtin("x86_64-linux");
    let plain = fake::toolchain(&dir, &[&target]);
    let percent = fake::toolchain(&dir.join("a%41b"), &[&target]);
    let host = Host::default();
    assert_eq!(
        files_of(&percent, &target, &host),
        files_of(&plain, &target, &host)
    );
}

#[test]
fn the_toolchain_beside_an_executable_is_the_lib_folder_next_to_its_bin_folder() {
    let toolchain = Toolchain::beside(Path::new("/prefix/bin/mora")).unwrap();
    assert_eq!(toolchain.lib, PathBuf::from("/prefix/lib"));
    // An executable with no folder above its own has no toolchain beside it.
    assert!(Toolchain::beside(Path::new("/mora")).is_none());
}
