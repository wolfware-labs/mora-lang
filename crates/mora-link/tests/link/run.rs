//! `link`: missing tools and inputs, the macOS SDK lookup, how the linker
//! is started, and a real link with decoy linkers about.

use std::fs;
use std::path::{Path, PathBuf};

use mora_link::{Host, LinkError, LinkJob, Toolchain, command, link};
use mora_target::{LIBS_FILE, RuntimeBuild, Target};

use crate::fake::{self, PROJECT};

/// The suffix of programs on the machine running the tests.
const EXE: &str = std::env::consts::EXE_SUFFIX;

/// The host facts `link` reads on this machine, for a target that is not
/// macOS.
fn this_host() -> Host {
    Host {
        sdk: None,
        windows: cfg!(windows),
    }
}

/// A project in `<dir>/<PROJECT>` whose objects exist.
fn project(dir: &Path, target: &Target) -> (Vec<PathBuf>, PathBuf) {
    let project = dir.join(PROJECT);
    let objects = vec![project.join("main.o")];
    for object in &objects {
        fake::touch(object);
    }
    (objects, project.join(fake::executable(target)))
}

fn job<'a>(target: &'a Target, objects: &'a [PathBuf], output: &'a Path) -> LinkJob<'a> {
    LinkJob {
        target,
        objects,
        output,
        build: RuntimeBuild::Release,
        dsym: None,
    }
}

#[test]
fn a_toolchain_without_its_linker_is_reported() {
    let dir = fake::scratch("no-linker");
    for name in ["x86_64-linux", "x86_64-windows"] {
        let target = Target::builtin(name).unwrap();
        // Absolute, as the error names it.
        let lib = std::path::absolute(fake::toolchain(&dir, &[&target])).unwrap();
        let (objects, output) = project(&dir, &target);
        let job = job(&target, &objects, &output);
        let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
        fake::touch_inputs(&line, &lib);
        let err = link(&Toolchain::at(&lib), &job).unwrap_err();
        let program = if name == "x86_64-linux" {
            "ld.lld"
        } else {
            "lld-link"
        };
        let LinkError::ToolMissing { tool, path, .. } = &err else {
            panic!("{name}: {err:?}");
        };
        assert_eq!(tool, program);
        assert_eq!(
            *path,
            lib.join("ld").join("bin").join(format!("{program}{EXE}"))
        );
        let message = err.to_string();
        assert!(
            message.contains(&lib.display().to_string()) && message.contains("reinstall"),
            "{message}"
        );
        // The linker's path prints with the host's separator throughout, as
        // Windows keeps a `/` inside a joined name.
        let sep = std::path::MAIN_SEPARATOR;
        let linker = format!("{}{sep}ld{sep}bin{sep}{program}{EXE}", lib.display());
        assert!(
            message.contains(&format!("cannot run {program} at {linker}:")),
            "{message}"
        );
    }
}

/// Asserts that `err` reports `missing`, a file of the toolchain at `lib`,
/// and asks for the toolchain to be reinstalled.
fn assert_toolchain_lacks(err: &LinkError, lib: &Path, missing: &Path) {
    assert!(
        matches!(err, LinkError::ToolchainFileMissing { lib: at, path } if at == lib && path == missing),
        "{err:?}"
    );
    let message = err.to_string();
    assert!(
        message.contains(&missing.display().to_string())
            && message.contains(&format!("the toolchain at {}", lib.display()))
            && message.contains("reinstall"),
        "{message}"
    );
}

#[test]
fn a_missing_input_is_reported_before_the_linker_runs() {
    let dir = fake::scratch("missing-input");
    let target = Target::builtin("x86_64-linux").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let job = job(&target, &objects, &output);
    let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    // A linker that is not a program: running it would fail otherwise.
    fake::touch(&line.program);
    // The project's own object is no file of the toolchain.
    fs::remove_file(&objects[0]).unwrap();
    let err = link(&Toolchain::at(&lib), &job).unwrap_err();
    assert!(
        matches!(&err, LinkError::FileMissing(path) if *path == objects[0]),
        "{err:?}"
    );
    let message = err.to_string();
    assert!(
        message.contains(&objects[0].display().to_string()) && !message.contains("reinstall"),
        "{message}"
    );
    fake::touch(&objects[0]);
    // A start file, a recorded system library, the runtime library and the
    // file that records those libraries come from the toolchain. Each path
    // is joined a component at a time, as Windows prints `\` between them.
    let sysroot = lib.join("sysroot").join("x86_64-linux");
    let rt = lib.join("rt").join("x86_64-linux");
    for missing in [
        sysroot.join("rcrt1.o"),
        sysroot.join("libc.a"),
        rt.join("libmora_rt.a"),
        rt.join(LIBS_FILE),
    ] {
        let saved = fs::read(&missing).unwrap();
        fs::remove_file(&missing).unwrap();
        let err = link(&Toolchain::at(&lib), &job).unwrap_err();
        assert_toolchain_lacks(&err, &lib, &missing);
        fs::write(&missing, saved).unwrap();
    }
}

/// A folder where an input belongs is no input: one under the toolchain
/// asks for a reinstall, one for the project's object is a missing file.
#[test]
fn a_folder_in_place_of_an_input_is_reported_as_missing() {
    let dir = fake::scratch("folder-input");
    let target = Target::builtin("x86_64-linux").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let job = job(&target, &objects, &output);
    let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    // A linker that is not a program: running it would fail otherwise.
    fake::touch(&line.program);
    let start = lib.join("sysroot").join("x86_64-linux").join("rcrt1.o");
    fs::remove_file(&start).unwrap();
    fs::create_dir(&start).unwrap();
    let err = link(&Toolchain::at(&lib), &job).unwrap_err();
    assert_toolchain_lacks(&err, &lib, &start);
    fs::remove_dir(&start).unwrap();
    fake::touch(&start);
    fs::remove_file(&objects[0]).unwrap();
    fs::create_dir(&objects[0]).unwrap();
    let err = link(&Toolchain::at(&lib), &job).unwrap_err();
    assert!(
        matches!(&err, LinkError::FileMissing(path) if *path == objects[0]),
        "{err:?}"
    );
}

#[test]
fn no_toolchain_at_all_asks_for_a_reinstall() {
    let dir = fake::scratch("no-toolchain");
    let target = Target::builtin("x86_64-linux").unwrap();
    let lib = dir.join("missing");
    let (objects, output) = project(&dir, &target);
    let err = link(&Toolchain::at(&lib), &job(&target, &objects, &output)).unwrap_err();
    let libs = lib.join("rt").join("x86_64-linux").join(LIBS_FILE);
    assert_toolchain_lacks(&err, &lib, &libs);
}

/// A macOS link whose `xcrun` is `xcrun`.
fn macos_link(dir: &Path, xcrun: &Path) -> LinkError {
    let target = Target::builtin("aarch64-macos").unwrap();
    let lib = fake::toolchain(dir, &[&target]);
    let (objects, output) = project(dir, &target);
    let toolchain = Toolchain::at(&lib).with_xcrun(xcrun);
    link(&toolchain, &job(&target, &objects, &output)).unwrap_err()
}

#[test]
fn a_missing_xcrun_asks_for_the_developer_tools() {
    let dir = fake::scratch("no-xcrun");
    let xcrun = dir.join("missing/xcrun");
    let err = macos_link(&dir, &xcrun);
    assert!(
        matches!(&err, LinkError::ToolMissing { path, .. } if *path == xcrun),
        "{err:?}"
    );
    assert!(err.to_string().contains("xcode-select --install"), "{err}");
}

#[test]
fn the_default_xcrun_is_the_system_one() {
    assert_eq!(Toolchain::at("lib").xcrun, Path::new("/usr/bin/xcrun"));
}

/// `xcrun` when no developer tools are installed.
#[cfg(unix)]
#[test]
fn an_xcrun_without_developer_tools_asks_for_them() {
    let dir = fake::scratch("xcrun-fails");
    let xcrun = dir.join("bin/xcrun");
    fake::script(
        &xcrun,
        "echo 'xcrun: error: invalid active developer path' >&2\nexit 1\n",
    );
    let err = macos_link(&dir, &xcrun);
    assert!(
        matches!(&err, LinkError::ToolMissing { path, .. } if *path == xcrun),
        "{err:?}"
    );
    assert!(err.to_string().contains("xcode-select --install"), "{err}");
    // An `xcrun` that prints no SDK counts as one without the tools.
    fake::script(&xcrun, "exit 0\n");
    let err = macos_link(&dir, &xcrun);
    assert!(err.to_string().contains("xcode-select --install"), "{err}");
}

/// The lines a script that records its arguments wrote.
#[cfg(unix)]
fn recorded(file: &Path) -> Vec<String> {
    fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The arguments of `line` as text.
#[cfg(unix)]
fn texts(args: &[std::ffi::OsString]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.to_str().unwrap().to_owned())
        .collect()
}

/// On macOS the linker is `xcrun ld`, run with the SDK `xcrun` reports.
#[cfg(unix)]
#[test]
fn a_macos_link_runs_xcrun_with_the_sdk_it_reports() {
    let dir = fake::scratch("xcrun-ld");
    let target = Target::builtin("aarch64-macos").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let args = dir.join("args");
    let xcrun = dir.join("bin/xcrun");
    fake::script(
        &xcrun,
        &format!(
            "case \"$1\" in\n\
             --show-sdk-path) echo /sdk/MacOSX.sdk ;;\n\
             --show-sdk-version) echo 15.2 ;;\n\
             *) printf '%s\\n' \"$@\" > '{}' ;;\n\
             esac\n",
            args.display()
        ),
    );
    let toolchain = Toolchain::at(&lib).with_xcrun(&xcrun);
    let job = job(&target, &objects, &output);
    let line = command(
        &toolchain,
        &job,
        &Host {
            sdk: Some(mora_link::MacosSdk {
                path: PathBuf::from("/sdk/MacOSX.sdk"),
                version: "15.2".to_owned(),
            }),
            windows: false,
        },
    )
    .unwrap();
    fake::touch_inputs(&line, &lib);
    link(&toolchain, &job).unwrap();
    assert_eq!(line.program, xcrun);
    assert_eq!(recorded(&args), texts(&line.args));
}

/// A fake `xcrun` that answers the SDK queries, and for any other command
/// records its arguments in `log` (one line per call, the arguments
/// separated by spaces) and exits with `code` for `dsymutil`, which writes
/// `said` to its standard error.
#[cfg(unix)]
fn recording_xcrun(xcrun: &Path, log: &Path, code: i32, said: &str) {
    fake::script(
        xcrun,
        &format!(
            "case \"$1\" in\n\
             --show-sdk-path) echo /sdk/MacOSX.sdk ;;\n\
             --show-sdk-version) echo 15.2 ;;\n\
             dsymutil) echo \"$*\" >> '{log}'; echo '{said}' >&2; exit {code} ;;\n\
             *) echo \"$1\" >> '{log}' ;;\n\
             esac\n",
            log = log.display()
        ),
    );
}

/// A macOS link with a debug bundle runs `dsymutil` after the linker, on
/// the executable it wrote.
#[cfg(unix)]
#[test]
fn a_macos_link_with_a_debug_bundle_runs_dsymutil_after_the_linker() {
    let dir = fake::scratch("run-dsymutil");
    let target = Target::builtin("aarch64-macos").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let (xcrun, log) = (dir.join("bin/xcrun"), dir.join("log"));
    recording_xcrun(&xcrun, &log, 0, "");
    let toolchain = Toolchain::at(&lib).with_xcrun(&xcrun);
    let dsym = dir.join("hello.dSYM");
    let job = LinkJob {
        dsym: Some(&dsym),
        ..job(&target, &objects, &output)
    };
    let line = command(&toolchain, &job, &macos_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    link(&toolchain, &job).unwrap();
    assert_eq!(
        recorded(&log),
        [
            "ld".to_owned(),
            format!(
                "dsymutil {} -o {} --oso-prepend-path {}",
                output.display(),
                dsym.display(),
                output.parent().unwrap().display()
            ),
        ]
    );
}

/// Without a debug bundle the linker is the only command.
#[cfg(unix)]
#[test]
fn a_macos_link_without_a_debug_bundle_runs_no_dsymutil() {
    let dir = fake::scratch("no-run-dsymutil");
    let target = Target::builtin("aarch64-macos").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let (xcrun, log) = (dir.join("bin/xcrun"), dir.join("log"));
    recording_xcrun(&xcrun, &log, 0, "");
    let toolchain = Toolchain::at(&lib).with_xcrun(&xcrun);
    let job = job(&target, &objects, &output);
    let line = command(&toolchain, &job, &macos_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    link(&toolchain, &job).unwrap();
    assert_eq!(recorded(&log), ["ld".to_owned()]);
}

/// A `dsymutil` that fails is a link error that carries what it wrote.
#[cfg(unix)]
#[test]
fn a_failing_dsymutil_is_a_link_error_with_its_stderr() {
    let dir = fake::scratch("failing-dsymutil");
    let target = Target::builtin("aarch64-macos").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let (xcrun, log) = (dir.join("bin/xcrun"), dir.join("log"));
    recording_xcrun(&xcrun, &log, 1, "error: no such object file");
    let toolchain = Toolchain::at(&lib).with_xcrun(&xcrun);
    let dsym = dir.join("hello.dSYM");
    let job = LinkJob {
        dsym: Some(&dsym),
        ..job(&target, &objects, &output)
    };
    let line = command(&toolchain, &job, &macos_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    let err = link(&toolchain, &job).unwrap_err();
    assert!(
        matches!(&err, LinkError::LinkerFailed { stderr, .. } if stderr.contains("no such object file")),
        "{err:?}"
    );
}

/// A `dsymutil` that cannot be started is an I/O error that names `xcrun`,
/// the program that was to run it. The fake `xcrun` removes itself when the
/// linker has run, so that the next start finds no program.
#[cfg(unix)]
#[test]
fn a_dsymutil_that_cannot_start_is_an_io_error_naming_xcrun() {
    let dir = fake::scratch("dsymutil-not-started");
    let target = Target::builtin("aarch64-macos").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let xcrun = dir.join("bin/xcrun");
    fake::script(
        &xcrun,
        "case \"$1\" in\n\
         --show-sdk-path) echo /sdk/MacOSX.sdk ;;\n\
         --show-sdk-version) echo 15.2 ;;\n\
         *) rm -- \"$0\" ;;\n\
         esac\n",
    );
    let toolchain = Toolchain::at(&lib).with_xcrun(&xcrun);
    let dsym = dir.join("hello.dSYM");
    let job = LinkJob {
        dsym: Some(&dsym),
        ..job(&target, &objects, &output)
    };
    let line = command(&toolchain, &job, &macos_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    let err = link(&toolchain, &job).unwrap_err();
    let LinkError::Io { path, source } = &err else {
        panic!("{err:?}");
    };
    assert_eq!(path, &xcrun);
    assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(err.to_string(), format!("{}: {source}", xcrun.display()));
}

/// The host facts of a macOS machine whose SDK is `/sdk/MacOSX.sdk`.
#[cfg(unix)]
fn macos_host() -> Host {
    Host {
        sdk: Some(mora_link::MacosSdk {
            path: PathBuf::from("/sdk/MacOSX.sdk"),
            version: "15.2".to_owned(),
        }),
        windows: false,
    }
}

/// Each argument reaches the linker whole, through no shell.
#[cfg(unix)]
#[test]
fn the_linker_gets_each_argument_whole() {
    let dir = fake::scratch("whole-args");
    let target = Target::builtin("x86_64-linux").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let job = job(&target, &objects, &output);
    let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    let args = dir.join("args");
    fake::script(
        &line.program,
        &format!("printf '%s\\n' \"$@\" > '{}'\n", args.display()),
    );
    link(&Toolchain::at(&lib), &job).unwrap();
    let got = recorded(&args);
    assert_eq!(got, texts(&line.args));
    assert!(got.iter().any(|arg| arg.contains(PROJECT)), "{got:?}");
}

#[cfg(unix)]
#[test]
fn a_failing_linker_is_reported_with_its_errors() {
    let dir = fake::scratch("linker-fails");
    let target = Target::builtin("x86_64-linux").unwrap();
    let lib = fake::toolchain(&dir, &[&target]);
    let (objects, output) = project(&dir, &target);
    let job = job(&target, &objects, &output);
    let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    fake::script(&line.program, "echo 'undefined symbol: x' >&2\nexit 3\n");
    let err = link(&Toolchain::at(&lib), &job).unwrap_err();
    let LinkError::LinkerFailed {
        program,
        status,
        stderr,
    } = &err
    else {
        panic!("{err:?}");
    };
    assert_eq!(*program, line.program);
    assert_eq!(status.code(), Some(3));
    assert_eq!(stderr, "undefined symbol: x\n");
    assert!(err.to_string().ends_with(":\nundefined symbol: x"), "{err}");
    // A linker that writes nothing gives the line alone.
    fake::script(&line.program, "exit 3\n");
    let err = link(&Toolchain::at(&lib), &job).unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("{} failed (exit status: 3)", line.program.display())
    );
}

/// Set in the child process of `the_linker_reads_no_options_from_the_environment`.
#[cfg(unix)]
const ENV_CHILD: &str = "MORA_LINK_ENV_CHILD";

/// The variables `lld-link` reads options (`LINK`, `_LINK_`) or library
/// folders (`LIB`) from, and the one both linkers write a reproduction
/// archive to (`LLD_REPRODUCE`), each set to what would change the link.
#[cfg(unix)]
const LINKER_VARIABLES: [(&str, &str); 4] = [
    ("LINK", "-verbose"),
    ("_LINK_", "-verbose"),
    ("LIB", "/elsewhere"),
    ("LLD_REPRODUCE", "/tmp/repro.tar"),
];

/// The linker runs without the variables it would read options, folders or
/// an archive to write from, even when the build has them.
#[cfg(unix)]
#[test]
fn the_linker_reads_no_options_from_the_environment() {
    let mut command = mora_test_support::child_test("run::linker_env_in_child", ENV_CHILD);
    command.envs(LINKER_VARIABLES);
    mora_test_support::assert_child_passes(&mut command);
}

#[cfg(unix)]
#[test]
#[ignore = "runs in a child process"]
fn linker_env_in_child() {
    mora_test_support::only_in_child(ENV_CHILD, || {
        for (name, value) in LINKER_VARIABLES {
            assert_eq!(std::env::var(name).as_deref(), Ok(value), "{name}");
        }
        let dir = fake::scratch("linker-env");
        let target = Target::builtin("x86_64-linux").unwrap();
        let lib = fake::toolchain(&dir, &[&target]);
        let (objects, output) = project(&dir, &target);
        let job = job(&target, &objects, &output);
        let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
        fake::touch_inputs(&line, &lib);
        let seen = dir.join("env");
        let names: Vec<String> = LINKER_VARIABLES
            .iter()
            .map(|(name, _)| format!("{name}=${{{name}-unset}}"))
            .collect();
        fake::script(
            &line.program,
            &format!(
                "printf '%s\\n' {} > '{}'\n",
                names.join(" "),
                seen.display()
            ),
        );
        link(&Toolchain::at(&lib), &job).unwrap();
        let expected: Vec<String> = LINKER_VARIABLES
            .iter()
            .map(|(name, _)| format!("{name}=unset"))
            .collect();
        assert_eq!(recorded(&seen), expected);
    });
}

/// Set in the child process of `the_linker_runs_in_its_own_folder`, which
/// runs in the project folder.
#[cfg(unix)]
const CWD_CHILD: &str = "MORA_LINK_CWD_CHILD";

/// The linker runs in its own folder, not the caller's, so that Windows
/// never loads a library of the linker from the project folder.
#[cfg(unix)]
#[test]
fn the_linker_runs_in_its_own_folder() {
    let dir = fake::scratch("linker-cwd");
    let project = dir.join(PROJECT);
    fs::create_dir_all(&project).unwrap();
    mora_test_support::assert_child_passes(
        mora_test_support::child_test("run::linker_cwd_in_child", CWD_CHILD).current_dir(&project),
    );
}

#[cfg(unix)]
#[test]
#[ignore = "runs in a child process"]
fn linker_cwd_in_child() {
    mora_test_support::only_in_child(CWD_CHILD, || {
        let project = std::env::current_dir().unwrap();
        let dir = project.parent().unwrap();
        let target = Target::builtin("x86_64-linux").unwrap();
        let lib = fake::toolchain(dir, &[&target]);
        let objects = vec![project.join("main.o")];
        fake::touch(&objects[0]);
        let output = project.join(fake::executable(&target));
        let job = job(&target, &objects, &output);
        let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
        fake::touch_inputs(&line, &lib);
        let seen = dir.join("cwd");
        fake::script(&line.program, &format!("pwd -P > '{}'\n", seen.display()));
        link(&Toolchain::at(&lib), &job).unwrap();
        let folder = fs::canonicalize(line.program.parent().unwrap()).unwrap();
        assert_eq!(recorded(&seen), [folder.to_str().unwrap()]);
    });
}

/// Set in the child process of `the_linker_comes_from_the_toolchain`, which
/// runs in the project folder.
#[cfg(any(target_os = "linux", windows))]
const CHILD_ENV: &str = "MORA_LINK_CHILD";

/// A decoy of the linker the host's target uses, in `dir`, that leaves
/// `marker` behind if it runs. On Windows it is no program at all, so the
/// link fails if it is started.
#[cfg(any(target_os = "linux", windows))]
fn decoy(dir: &Path, marker: &Path) {
    #[cfg(unix)]
    for name in ["ld.lld", "lld-link", "ld"] {
        fake::script(&dir.join(name), &format!("touch '{}'\n", marker.display()));
    }
    #[cfg(windows)]
    for name in ["ld.lld.exe", "lld-link.exe"] {
        fs::write(dir.join(name), format!("decoy {}", marker.display())).unwrap();
    }
}

/// The host's target links with the development toolchain's linker by its
/// path, not a decoy first on `PATH` or in the project folder, which is the
/// linker's working folder; and the executable runs.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn the_linker_comes_from_the_toolchain() {
    use std::process::Command;

    let target = Target::host().unwrap();
    let dir = fake::scratch("decoy");
    let project = dir.join(PROJECT);
    let decoys = dir.join("decoys");
    let marker = dir.join("decoy-ran");
    for folder in [&project, &decoys] {
        fs::create_dir_all(folder).unwrap();
        decoy(folder, &marker);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(decoys.clone()).chain(std::env::split_paths(&path)))
            .unwrap();
    mora_test_support::assert_child_passes(
        mora_test_support::child_test("run::link_in_child", CHILD_ENV)
            .env("PATH", path)
            .current_dir(&project),
    );
    assert!(!marker.exists(), "a decoy linker ran");
    let run = Command::new(project.join(fake::executable(&target)))
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0), "{run:?}");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
#[ignore = "runs in a child process"]
fn link_in_child() {
    mora_test_support::only_in_child(CHILD_ENV, || {
        let project = std::env::current_dir().unwrap();
        let target = Target::host().unwrap();
        let object = project.join("main.o");
        fs::write(&object, fake::object(&target)).unwrap();
        let output = project.join(fake::executable(&target));
        let objects = [object];
        let lib = mora_test_support::dev_toolchain(&target.name, &target.triple, |lib| {
            mora_link::toolchain_files(lib, &target, &this_host())
                .map_err(|error| error.to_string())
        })
        .unwrap_or_else(|problem| panic!("{problem}"));
        link(&Toolchain::at(lib), &job(&target, &objects, &output)).unwrap();
    });
}

/// Asserts that `err` reports the toolchain's linker `tool` at `program`
/// as unable to run, names `cause`, and asks for the toolchain at `lib` to
/// be reinstalled.
fn assert_linker_broken(err: &LinkError, lib: &Path, tool: &str, program: &Path, cause: &str) {
    assert!(
        matches!(err, LinkError::ToolMissing { tool: name, path, .. } if name == tool && path == program),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        format!(
            "cannot run {tool} at {}: the toolchain at {} is incomplete ({cause}); reinstall \
             the toolchain",
            program.display(),
            lib.display()
        )
    );
}

/// A toolchain whose linker exists but cannot be started is incomplete: the
/// error names the linker and the reason, and asks for a reinstall.
#[test]
fn a_linker_that_cannot_start_asks_for_a_reinstall() {
    let dir = fake::scratch("cannot-start");
    let target = Target::builtin("x86_64-linux").unwrap();
    let lib = std::path::absolute(fake::toolchain(&dir, &[&target])).unwrap();
    let (objects, output) = project(&dir, &target);
    let job = job(&target, &objects, &output);
    let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    // An empty file, with no permission to run on Unix and no program on
    // Windows.
    fake::touch(&line.program);
    let err = link(&Toolchain::at(&lib), &job).unwrap_err();
    let cause = std::process::Command::new(&line.program)
        .output()
        .unwrap_err()
        .to_string();
    assert_linker_broken(&err, &lib, "ld.lld", &line.program, &cause);
}

/// A linker the loader stops at once, since a library it loads is missing,
/// leaves the toolchain incomplete; a linker that exits 127 for another
/// reason failed on its inputs.
#[cfg(unix)]
#[test]
fn a_linker_missing_a_library_asks_for_a_reinstall() {
    let dir = fake::scratch("missing-library");
    let target = Target::builtin("x86_64-linux").unwrap();
    let lib = std::path::absolute(fake::toolchain(&dir, &[&target])).unwrap();
    let (objects, output) = project(&dir, &target);
    let job = job(&target, &objects, &output);
    let line = command(&Toolchain::at(&lib), &job, &this_host()).unwrap();
    fake::touch_inputs(&line, &lib);
    let loader = "ld.lld: error while loading shared libraries: libLLVM.so.23: \
                  cannot open shared object file: No such file or directory";
    fake::script(&line.program, &format!("echo '{loader}' >&2\nexit 127\n"));
    let err = link(&Toolchain::at(&lib), &job).unwrap_err();
    assert_linker_broken(&err, &lib, "ld.lld", &line.program, loader);
    fake::script(&line.program, "echo 'undefined symbol: x' >&2\nexit 127\n");
    let err = link(&Toolchain::at(&lib), &job).unwrap_err();
    assert!(
        matches!(&err, LinkError::LinkerFailed { status, .. } if status.code() == Some(127)),
        "{err:?}"
    );
}
