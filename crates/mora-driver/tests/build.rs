// Test code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Builds of executables with the development toolchain, linked and run
//! (§14.14). They need `cargo xtask sysroot` and `cargo xtask runtime` to
//! have installed the toolchain for the host's target.

use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use mora_codegen::Profile;
use mora_driver::BuildError;
use mora_hir::test_support::{TestDb, app};
use mora_link::Toolchain;
use mora_target::Target;

/// A project folder's name that starts with `-` and holds a space and
/// quotes; Windows allows no `"` in a file name.
const ODD_NAME: &str = if cfg!(windows) { "-a b'c" } else { "-a b'c\"" };

/// The development toolchain: `<CARGO_TARGET_DIR, else <workspace>/target>/sysroot`.
/// A copy of the rule of xtask's `paths::target_dir`, which installs it
/// there; the run suite of mora-testkit and mora-link's tests hold the
/// others, since none of them may depend on xtask.
fn dev_toolchain(target: &Target) -> Toolchain {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target_dir = std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into());
    let lib = root.join(target_dir).join("sysroot");
    assert!(
        lib.join("ld").is_dir() && lib.join("rt").join(&target.name).is_dir(),
        "no development toolchain in {}; run `rustup target add {} && cargo xtask sysroot && cargo xtask runtime`",
        lib.display(),
        target.triple
    );
    Toolchain::at(lib)
}

/// A new, empty folder of the test's own under `CARGO_TARGET_TMPDIR`,
/// removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let parent = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mora-driver");
        fs::create_dir_all(&parent).unwrap();
        let dir = parent.join(format!("{name}-{}", std::process::id()));
        // A new folder of our own: fails if the name is already taken.
        fs::create_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
        Scratch(dir)
    }
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The folder `<CARGO_TARGET_TMPDIR>/mora-driver/<name>`, emptied, which
/// stays after the test so that CI can read what it holds.
#[cfg(target_os = "linux")]
fn kept_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("mora-driver")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

const HELLO: &str = "Console.WriteLine(\"Hello, world!\");\n";

/// Builds `text` as the entry file of an app into `out_dir` for the host in
/// `profile`.
fn build(text: &str, profile: Profile, out_dir: &Path) -> Result<PathBuf, BuildError> {
    let target = Target::host().unwrap();
    let toolchain = dev_toolchain(&target);
    mora_driver::on_compiler_stack(|| {
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", text)]);
        mora_driver::build(&db, project, &target, profile, &toolchain, out_dir)
    })
    .unwrap()
}

fn run(executable: &Path) -> Output {
    Command::new(executable).output().unwrap()
}

#[test]
fn hello_builds_and_runs_in_both_profiles() {
    for profile in [Profile::Debug, Profile::Release] {
        let dir = Scratch::new(&format!("hello-{profile:?}"));
        let executable = build(HELLO, profile, &dir).unwrap();
        assert_eq!(executable.parent(), Some(&*dir));
        let output = run(&executable);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
            "Hello, world!\n"
        );
        assert_eq!(String::from_utf8_lossy(&output.stderr), "");
        assert_eq!(output.status.code(), Some(0), "{profile:?}");
    }
}

#[test]
fn a_project_in_an_odd_folder_builds_and_runs() {
    let dir = Scratch::new("odd");
    let out_dir = dir.join(ODD_NAME);
    fs::create_dir(&out_dir).unwrap();
    let executable = build(HELLO, Profile::Debug, &out_dir).unwrap();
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
    let dir = Scratch::new("error");
    let error = build("let x: int = \"one\";\n", Profile::Debug, &dir).err();
    assert!(matches!(error, Some(BuildError::Program(_))), "{error:?}");
    assert_eq!(fs::read_dir(&*dir).unwrap().count(), 0);
}

#[test]
fn a_missing_toolchain_is_a_link_error() {
    let dir = Scratch::new("no-toolchain");
    let target = Target::host().unwrap();
    let toolchain = Toolchain::at(dir.join("missing"));
    let error = mora_driver::on_compiler_stack(|| {
        let db = TestDb::new();
        let project = app(&db, &[("src/Program.mr", HELLO)]);
        mora_driver::build(&db, project, &target, Profile::Debug, &toolchain, &dir)
    })
    .unwrap()
    .err();
    assert!(matches!(error, Some(BuildError::Link(_))), "{error:?}");
}

/// The executable is a static position-independent ELF file with no
/// interpreter and no shared library, a stack that is not executable,
/// relocations made read-only and bound at start, and an index of its
/// unwind tables for backtraces (§14.14). The executable stays in
/// `<CARGO_TARGET_TMPDIR>/mora-driver/static-pie/`, where CI also shows
/// what `file` makes of it.
#[cfg(target_os = "linux")]
#[test]
fn a_linux_executable_is_static_pie_and_hardened() {
    use object::elf;
    use object::read::elf::{Dyn, ElfFile64, FileHeader, ProgramHeader};

    let dir = kept_dir("static-pie");
    let executable = build(HELLO, Profile::Release, &dir).unwrap();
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
