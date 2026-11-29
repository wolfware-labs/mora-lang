//! Scratch folders, fake toolchains, test objects and the golden lines.

use std::fmt::Write as _;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use mora_link::LinkCommand;
use mora_target::{LIBS_FILE, ObjectFormat, Target};

/// What the runtime build recorded for musl (CI run 46281332541). The
/// `libs/` files are shared with the benchmarks.
pub const MUSL_LIBS: &str = include_str!("libs/musl.libs");
/// What the runtime build recorded for the `gnullvm` targets.
pub const GNULLVM_LIBS: &str = include_str!("libs/gnullvm.libs");
/// What the runtime build recorded for macOS.
pub const DARWIN_LIBS: &str = include_str!("libs/darwin.libs");

/// A project folder's name that starts with `-` and holds a space and
/// quotes; Windows allows no `"` in a file name.
pub const PROJECT: &str = if cfg!(windows) { "-a b'c" } else { "-a b'c\"" };

/// The Tier 1 and Tier 2 hosted targets (§19.1).
pub const HOSTED: [&str; 6] = [
    "x86_64-linux",
    "aarch64-linux",
    "aarch64-macos",
    "x86_64-macos",
    "x86_64-windows",
    "aarch64-windows",
];

/// An empty folder of the test's own under `CARGO_TARGET_TMPDIR`, removed on
/// drop.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("mora-link")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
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

/// The libraries the runtime build of `target` records.
pub fn runtime_libs(target: &Target) -> &'static str {
    match target.object_format {
        ObjectFormat::Elf => MUSL_LIBS,
        ObjectFormat::Coff => GNULLVM_LIBS,
        ObjectFormat::Macho => DARWIN_LIBS,
        ObjectFormat::Wasm => "",
    }
}

/// A toolchain folder `<dir>/lib` that holds the [`LIBS_FILE`] of each of
/// `targets`, and no other file.
pub fn toolchain(dir: &Path, targets: &[&Target]) -> PathBuf {
    let lib = dir.join("lib");
    for target in targets {
        write_libs(&lib, target, runtime_libs(target));
    }
    lib
}

/// Writes `text` as the [`LIBS_FILE`] of `target` in `lib`, and returns its
/// path.
pub fn write_libs(lib: &Path, target: &Target, text: &str) -> PathBuf {
    let dir = lib.join("rt").join(&target.name);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(LIBS_FILE);
    fs::write(&path, text).unwrap();
    path
}

/// Creates an empty file at each argument of `command` that is a path
/// under `lib`: the start files, the runtime and the system libraries.
pub fn touch_inputs(command: &LinkCommand, lib: &Path) {
    for arg in &command.args {
        let path = Path::new(arg);
        if path.starts_with(lib) && !path.exists() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
    }
}

/// Creates a file at `path` and the folders above it.
pub fn touch(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "").unwrap();
}

/// Writes an executable shell script at `path`.
#[cfg(unix)]
pub fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// The executable name a test gives the output for `target`.
pub fn executable(target: &Target) -> &'static str {
    match target.object_format {
        ObjectFormat::Coff => "main.exe",
        _ => "main",
    }
}

/// An object file for `target` that defines `__mora_main`, returning 0.
pub fn object(target: &Target) -> Vec<u8> {
    use object::write::{Object, StandardSection, Symbol, SymbolSection};
    use object::{Architecture, BinaryFormat, Endianness, SymbolFlags, SymbolKind, SymbolScope};

    let format = match target.object_format {
        ObjectFormat::Elf => BinaryFormat::Elf,
        ObjectFormat::Coff => BinaryFormat::Coff,
        ObjectFormat::Macho => BinaryFormat::MachO,
        ObjectFormat::Wasm => panic!("no test object for wasm"),
    };
    let (arch, code): (_, &[u8]) = match target.arch.as_str() {
        // xor eax, eax; ret
        "x86_64" => (Architecture::X86_64, &[0x31, 0xc0, 0xc3]),
        // mov w0, #0; ret
        "aarch64" => (
            Architecture::Aarch64,
            &[0x00, 0x00, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6],
        ),
        arch => panic!("no test object for {arch}"),
    };
    let mut file = Object::new(format, arch, Endianness::Little);
    let text = file.section_id(StandardSection::Text);
    let value = file.append_section_data(text, code, 16);
    file.add_symbol(Symbol {
        name: b"__mora_main".to_vec(),
        value,
        size: code.len() as u64,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(text),
        flags: SymbolFlags::None,
    });
    file.write().unwrap()
}

/// The program and each argument of `command` on a line of its own, with
/// `lib` written `<lib>`, `project` written `<project>` and `/` separators.
pub fn render(command: &LinkCommand, lib: &Path, project: &Path) -> String {
    let lib = lib.to_str().unwrap();
    let project = project.to_str().unwrap();
    let mut out = String::new();
    let program = command.program.as_os_str();
    for arg in std::iter::once(program).chain(command.args.iter().map(|arg| arg.as_os_str())) {
        let text = arg
            .to_str()
            .unwrap()
            .replace(lib, "<lib>")
            .replace(project, "<project>")
            .replace('\\', "/");
        // Writing to a `String` cannot fail.
        let _ = writeln!(out, "{text}");
    }
    out
}

/// Compares `rendered` with `lines/<name>.txt`, or writes it there under
/// `MORA_BLESS`; the failure message, if any.
pub fn check_golden(name: &str, rendered: &str) -> Option<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/link/lines")
        .join(format!("{name}.txt"));
    if std::env::var_os("MORA_BLESS").is_some() {
        assert!(
            std::env::var_os("CI").is_none(),
            "MORA_BLESS is refused under CI"
        );
        fs::write(&path, rendered).unwrap();
        return None;
    }
    let golden = fs::read_to_string(&path).unwrap_or_default();
    if golden == rendered {
        return None;
    }
    Some(format!(
        "{}: the line differs; run MORA_BLESS=1 cargo test -p mora-link --test link\n{rendered}",
        path.display()
    ))
}
