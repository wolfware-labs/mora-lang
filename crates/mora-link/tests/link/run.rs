//! `link`: missing tools and inputs, the macOS SDK lookup, how the linker
//! is started, and a real link with decoy linkers about.

use std::fs;
use std::path::{Path, PathBuf};

use mora_link::{Host, LinkError, LinkJob, Toolchain, command, link};
use mora_target::{LIBS_FILE, RuntimeBuild, Target};

use crate::fake::{self, PROJECT, Scratch};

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
    }
}

#[test]
fn a_toolchain_without_its_linker_is_reported() {
    let dir = Scratch::new("no-linker");
    for name in ["x86_64-linux", "x86_64-windows"] {
        let target = Target::builtin(name).unwrap();
        let lib = fake::toolchain(&dir, &[&target]);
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
        assert_eq!(*path, lib.join("ld/bin").join(format!("{program}{EXE}")));
        let message = err.to_string();
        assert!(
            message.contains(&lib.display().to_string()) && message.contains("reinstall"),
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
    let dir = Scratch::new("missing-input");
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
    // file that records those libraries come from the toolchain.
    for missing in [
        lib.join("sysroot/x86_64-linux/rcrt1.o"),
        lib.join("sysroot/x86_64-linux/libc.a"),
        lib.join("rt/x86_64-linux/libmora_rt.a"),
        lib.join("rt/x86_64-linux").join(LIBS_FILE),
    ] {
        let saved = fs::read(&missing).unwrap();
        fs::remove_file(&missing).unwrap();
        let err = link(&Toolchain::at(&lib), &job).unwrap_err();
        assert_toolchain_lacks(&err, &lib, &missing);
        fs::write(&missing, saved).unwrap();
    }
}

#[test]
fn no_toolchain_at_all_asks_for_a_reinstall() {
    let dir = Scratch::new("no-toolchain");
    let target = Target::builtin("x86_64-linux").unwrap();
    let lib = dir.join("missing");
    let (objects, output) = project(&dir, &target);
    let err = link(&Toolchain::at(&lib), &job(&target, &objects, &output)).unwrap_err();
    assert_toolchain_lacks(&err, &lib, &lib.join("rt/x86_64-linux").join(LIBS_FILE));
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
    let dir = Scratch::new("no-xcrun");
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
    let dir = Scratch::new("xcrun-fails");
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
    let dir = Scratch::new("xcrun-ld");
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

/// Each argument reaches the linker whole, through no shell.
#[cfg(unix)]
#[test]
fn the_linker_gets_each_argument_whole() {
    let dir = Scratch::new("whole-args");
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
    let dir = Scratch::new("linker-fails");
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
}

/// Set, to the project folder, in the child process of
/// `the_linker_comes_from_the_toolchain`.
#[cfg(any(target_os = "linux", windows))]
const CHILD_ENV: &str = "MORA_LINK_CHILD";

/// The development toolchain: `<CARGO_TARGET_DIR, else <workspace>/target>/sysroot`,
/// where `cargo xtask sysroot` and `cargo xtask runtime` install it. xtask's
/// `paths::target_dir` writes there by the same rule.
#[cfg(any(target_os = "linux", windows))]
fn dev_toolchain(target: &Target) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target_dir = std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into());
    let lib = root.join(target_dir).join("sysroot");
    let runtime = lib.join("rt").join(&target.name);
    assert!(
        lib.join("ld").is_dir() && runtime.is_dir(),
        "no development toolchain in {}; run `rustup target add {} && cargo xtask sysroot && cargo xtask runtime`",
        lib.display(),
        target.triple
    );
    lib
}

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
    let dir = Scratch::new("decoy");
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
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["run::link_in_child", "--exact", "--ignored", "--nocapture"])
        .env(CHILD_ENV, &project)
        .env("PATH", path)
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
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
    let Some(project) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    let project = PathBuf::from(project);
    let target = Target::host().unwrap();
    let object = project.join("main.o");
    fs::write(&object, fake::object(&target)).unwrap();
    let output = project.join(fake::executable(&target));
    let objects = [object];
    link(
        &Toolchain::at(dev_toolchain(&target)),
        &job(&target, &objects, &output),
    )
    .unwrap();
}
