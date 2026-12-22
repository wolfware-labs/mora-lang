//! The linker's command line for each flavor (§14.14).
//!
//! Every path on a line is absolute, so none reads as an option (`-x`) or
//! a response file (`@x`), and each is one argument. The start files, the
//! runtime and the system libraries come from the toolchain by path, never
//! from a search (`-l` searches only the macOS SDK).

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use mora_target::{
    Executable, LIBS_FILE, LinkerFlavor, MACOS_DEPLOYMENT_TARGET, Runtime, RuntimeBuild, Target,
};

use crate::error::LinkError;
use crate::libs;
use crate::toolchain::{Host, MacosSdk, Toolchain};

/// One executable to link.
#[derive(Debug, Clone, Copy)]
pub struct LinkJob<'a> {
    /// The target the objects were built for.
    pub target: &'a Target,
    /// The object files.
    pub objects: &'a [PathBuf],
    /// The executable to write.
    pub output: &'a Path,
    /// Which build of the runtime library to link.
    pub build: RuntimeBuild,
    /// The debug bundle (`<name>.dSYM`) to write once the executable is
    /// linked, on a macOS target: its debug information stays in the
    /// object files, which the bundle collects. `None` writes none, and
    /// so does any other target.
    pub dsym: Option<&'a Path>,
}

/// A program and its arguments, each passed as one argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkCommand {
    /// The program.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
}

/// The command that links `job` with `toolchain` on `host`: the linker of
/// the target's flavor and its line, with the description's own `args`
/// first (§14.14). It reads the runtime's [`LIBS_FILE`] and nothing else
/// from the disk.
///
/// # Errors
///
/// [`LinkError::Unsupported`] for the core runtime, `wasm-ld` or an `arch`
/// the flavor has no name for; [`LinkError::ToolchainFileMissing`],
/// [`LinkError::LibsLine`] or [`LinkError::Io`] for the [`LIBS_FILE`];
/// [`LinkError::ToolMissing`] for a macOS target on a host with no SDK;
/// [`LinkError::AmbiguousPath`] for a path `lld-link` would read as an
/// option; [`LinkError::PercentInOutput`] for an output path holding `%`,
/// which `ld.lld` and `lld-link` cannot write to.
pub fn command(
    toolchain: &Toolchain,
    job: &LinkJob<'_>,
    host: &Host,
) -> Result<LinkCommand, LinkError> {
    plan(toolchain, job, host).map(|plan| plan.command)
}

/// The command that writes the debug bundle of `job` (§14.14): `xcrun`
/// finds `dsymutil`, which reads the executable and the object files it names
/// by the paths the linker was given, so it runs while they exist. `None`
/// when the job asks for no bundle or its target is not a macOS one.
///
/// # Errors
///
/// [`LinkError::Unsupported`] for a target [`command()`] refuses;
/// [`LinkError::Io`] for a path that cannot be made absolute.
pub fn dsymutil(
    toolchain: &Toolchain,
    job: &LinkJob<'_>,
) -> Result<Option<LinkCommand>, LinkError> {
    let Some(dsym) = job.dsym else {
        return Ok(None);
    };
    if !matches!(linker(job.target)?, SupportedLinker::Macho { .. }) {
        return Ok(None);
    }
    let output = absolute(job.output)?;
    // The link line's `-oso_prefix` made the debug map's object paths
    // relative to the output's folder: `--oso-prepend-path` (dsymutil's own
    // option, LLVM's command guide) puts that folder back in front of them.
    let folder = output.parent().map(Path::to_owned).unwrap_or_default();
    Ok(Some(LinkCommand {
        program: toolchain.xcrun.clone(),
        args: vec![
            "dsymutil".into(),
            output.into_os_string(),
            "-o".into(),
            absolute(dsym)?.into_os_string(),
            "--oso-prepend-path".into(),
            folder.into_os_string(),
        ],
    }))
}

/// A command, the files it reads, and the error to report when its program
/// is missing.
pub(crate) struct Plan {
    /// The command.
    pub command: LinkCommand,
    /// The toolchain's `lib/` folder, made absolute.
    pub lib: PathBuf,
    /// The files its arguments name that the linker reads.
    pub inputs: Vec<PathBuf>,
    /// What to report when the program is not a file.
    pub missing_tool: LinkError,
    /// The name of the program when it is the toolchain's bundled linker,
    /// which is executable unless the toolchain is incomplete.
    pub bundled: Option<&'static str>,
}

/// The [`Plan`] that links `job`; [`command`] gives its errors.
pub(crate) fn plan(
    toolchain: &Toolchain,
    job: &LinkJob<'_>,
    host: &Host,
) -> Result<Plan, LinkError> {
    let target = job.target;
    let linker = linker(target)?;
    let lib = absolute(&toolchain.lib)?;
    let libs_path = libs_path(&lib, target);
    let libs_text = read_libs(&lib, &libs_path)?;
    let parts = Parts {
        sysroot: sysroot(&lib, target),
        objects: job
            .objects
            .iter()
            .map(|object| absolute(object))
            .collect::<Result<_, _>>()?,
        runtime: runtime(&lib, target, job.build),
        libs: libs::recorded_libs(&libs_path, &libs_text)?,
        output: absolute(job.output)?,
    };
    if writes_through_lld(linker) && holds_percent(&parts.output) {
        return Err(LinkError::PercentInOutput(parts.output));
    }
    let line = line(toolchain, &lib, target, linker, host, &parts)?;
    Ok(line.plan(lib))
}

/// The line of `linker` that links `parts` for `target` on `host`, with the
/// toolchain at `lib`.
fn line(
    toolchain: &Toolchain,
    lib: &Path,
    target: &Target,
    linker: SupportedLinker,
    host: &Host,
    parts: &Parts<'_>,
) -> Result<Line, LinkError> {
    Ok(match linker {
        SupportedLinker::Elf => elf(lib, target, host, parts),
        SupportedLinker::Coff { machine } => coff(lib, target, machine, host, parts)?,
        SupportedLinker::Macho { arch } => macho(toolchain, target, arch, host, parts)?,
    })
}

/// Whether `linker` is one of lld's, which write the output first to a
/// file named after it with each `%` of the path replaced, so they cannot
/// write to a path that holds `%`; the macOS linker is another program.
fn writes_through_lld(linker: SupportedLinker) -> bool {
    match linker {
        SupportedLinker::Elf | SupportedLinker::Coff { .. } => true,
        SupportedLinker::Macho { .. } => false,
    }
}

/// Whether `path` holds `%`.
fn holds_percent(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().contains(&b'%')
}

/// `lib/rt/<target>/`, the runtime libraries and their [`LIBS_FILE`].
fn rt(lib: &Path, target: &Target) -> PathBuf {
    lib.join("rt").join(&target.name)
}

/// The runtime's [`LIBS_FILE`] for `target` in the toolchain at `lib`.
fn libs_path(lib: &Path, target: &Target) -> PathBuf {
    rt(lib, target).join(LIBS_FILE)
}

/// The `build` of the runtime library for `target` in the toolchain at
/// `lib`.
fn runtime(lib: &Path, target: &Target, build: RuntimeBuild) -> PathBuf {
    rt(lib, target).join(target.runtime.library(build))
}

/// `lib/sysroot/<target>/`, the start files and system libraries.
fn sysroot(lib: &Path, target: &Target) -> PathBuf {
    lib.join("sysroot").join(&target.name)
}

/// The files under the toolchain folder `lib`, relative to it, that a link
/// for `target` on `host` reads in either runtime build, each once: the
/// bundled linker, unless `xcrun` finds the macOS one, every file the line
/// of [`command()`] passes from `lib` (the start files, the runtime
/// library, the recorded system libraries and, for MinGW-w64, its own),
/// and the runtime's [`LIBS_FILE`] (§19.2). They come from the same lines
/// [`command()`] builds, so the two cannot differ. The system libraries
/// are those the [`LIBS_FILE`] records, read when it is a file; without
/// it they are left out and the file itself is still listed, so a check
/// names it missing. The libraries the bundled linker loads are left out:
/// [`link`](crate::link) reports a linker that cannot be executed, or that
/// its loader stops, as an incomplete toolchain. A test can check with it
/// that an installed toolchain is whole before it links.
///
/// # Errors
///
/// [`LinkError::Unsupported`] for a target [`command`] refuses before it
/// reads the disk (the core runtime, `wasm-ld` or an `arch` the flavor has
/// no name for); [`LinkError::LibsLine`] or [`LinkError::Io`] for a
/// [`LIBS_FILE`] that cannot be read or holds something other than
/// libraries; [`LinkError::AmbiguousPath`] for a `lib` `lld-link` would read
/// as an option.
pub fn toolchain_files(
    lib: &Path,
    target: &Target,
    host: &Host,
) -> Result<Vec<PathBuf>, LinkError> {
    let linker = linker(target)?;
    let lib = absolute(lib)?;
    let libs_path = libs_path(&lib, target);
    let libs_text = if libs_path.is_file() {
        read_libs(&lib, &libs_path)?
    } else {
        String::new()
    };
    let libs = libs::recorded_libs(&libs_path, &libs_text)?;
    let toolchain = Toolchain::at(&lib);
    // The macOS line needs an SDK, which lies outside the toolchain.
    let host = Host {
        sdk: Some(host.sdk.clone().unwrap_or(MacosSdk {
            path: PathBuf::new(),
            version: String::new(),
        })),
        windows: host.windows,
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for build in [RuntimeBuild::Release, RuntimeBuild::Debug] {
        // No object and an output inside `lib`: neither is an input.
        let parts = Parts {
            sysroot: sysroot(&lib, target),
            objects: Vec::new(),
            runtime: runtime(&lib, target, build),
            libs: libs.clone(),
            output: lib.clone(),
        };
        let line = line(&toolchain, &lib, target, linker, &host, &parts)?;
        let program = line.bundled.map(|_| &line.program);
        for path in program.into_iter().chain(&line.inputs) {
            if let Ok(file) = path.strip_prefix(&lib)
                && !files.iter().any(|listed| listed == file)
            {
                files.push(file.to_owned());
            }
        }
    }
    files.push(
        libs_path
            .strip_prefix(&lib)
            .unwrap_or(&libs_path)
            .to_owned(),
    );
    Ok(files)
}

/// The ELF linker the toolchain bundles.
const LD_LLD: &str = "ld.lld";

/// The COFF linker the toolchain bundles.
const LLD_LINK: &str = "lld-link";

/// A linker flavor the driver links with, and the name it gives the
/// target's `arch`.
#[derive(Clone, Copy)]
enum SupportedLinker {
    /// `ld.lld`.
    Elf,
    /// `lld-link`, with the `-machine:` name.
    Coff { machine: &'static str },
    /// `ld64`, with the `-arch` name.
    Macho { arch: &'static str },
}

/// The linker of `target`, checked before anything is read from the disk:
/// the core runtime, `wasm-ld` and an `arch` the flavor has no name for are
/// refused.
fn linker(target: &Target) -> Result<SupportedLinker, LinkError> {
    if target.runtime == Runtime::Core {
        return Err(LinkError::Unsupported(format!(
            "linking target `{}` with the core runtime",
            target.name
        )));
    }
    let arch = target.arch.as_str();
    match target.linker.flavor {
        LinkerFlavor::LdLld => Ok(SupportedLinker::Elf),
        LinkerFlavor::LldLink => match arch {
            "x86_64" => Ok(SupportedLinker::Coff { machine: "x64" }),
            "aarch64" => Ok(SupportedLinker::Coff { machine: "arm64" }),
            _ => Err(unsupported_arch(arch, LLD_LINK)),
        },
        LinkerFlavor::Ld64 => match arch {
            "aarch64" => Ok(SupportedLinker::Macho { arch: "arm64" }),
            "x86_64" => Ok(SupportedLinker::Macho { arch: "x86_64" }),
            _ => Err(unsupported_arch(arch, "ld64")),
        },
        LinkerFlavor::WasmLd => Err(LinkError::Unsupported("linking with wasm-ld".to_owned())),
    }
}

/// The absolute paths of a job's files.
struct Parts<'a> {
    /// `lib/sysroot/<target>/`, the start files and system libraries.
    sysroot: PathBuf,
    /// The object files.
    objects: Vec<PathBuf>,
    /// The runtime library.
    runtime: PathBuf,
    /// The names of the recorded system libraries.
    libs: Vec<&'a str>,
    /// The executable.
    output: PathBuf,
}

impl Parts<'_> {
    /// The file of the recorded system library `name` in the sysroot folder.
    fn system_lib(&self, name: &str) -> PathBuf {
        self.sysroot.join(format!("lib{name}.a"))
    }
}

/// A line being built, with the input files it names, the error to
/// report when its program is missing, and the program's name when the
/// toolchain bundles it.
struct Line {
    program: PathBuf,
    args: Vec<OsString>,
    inputs: Vec<PathBuf>,
    missing_tool: LinkError,
    bundled: Option<&'static str>,
}

impl Line {
    fn new(program: PathBuf, missing_tool: LinkError) -> Line {
        Line {
            program,
            args: Vec::new(),
            inputs: Vec::new(),
            missing_tool,
            bundled: None,
        }
    }

    fn arg(&mut self, arg: impl Into<OsString>) {
        self.args.push(arg.into());
    }

    fn args<A: Into<OsString>>(&mut self, args: impl IntoIterator<Item = A>) {
        self.args.extend(args.into_iter().map(Into::into));
    }

    /// Passes `path`, a file the linker reads.
    fn input(&mut self, path: PathBuf) {
        self.args.push(path.clone().into_os_string());
        self.inputs.push(path);
    }

    fn inputs(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for path in paths {
            self.input(path);
        }
    }

    /// The plan of this line, with the toolchain folder `lib` its
    /// inputs may lie under.
    fn plan(self, lib: PathBuf) -> Plan {
        Plan {
            command: LinkCommand {
                program: self.program,
                args: self.args,
            },
            lib,
            inputs: self.inputs,
            missing_tool: self.missing_tool,
            bundled: self.bundled,
        }
    }
}

/// The line that runs the toolchain's linker `tool` on `host` with the
/// target's own arguments.
fn bundled(lib: &Path, tool: &'static str, host: &Host, target: &Target) -> Line {
    let program = lib.join(bundled_program(tool, host));
    let missing = LinkError::no_linker(lib, tool, program.clone());
    let mut line = Line::new(program, missing);
    line.bundled = Some(tool);
    line.args(&target.linker.args);
    line
}

/// The path of the toolchain's linker `tool` on `host`, relative to `lib/`.
fn bundled_program(tool: &str, host: &Host) -> PathBuf {
    let suffix = if host.windows { ".exe" } else { "" };
    Path::new("ld").join("bin").join(format!("{tool}{suffix}"))
}

/// The common `ld.lld` options for static executables with a
/// non-executable stack, read-only relocations bound at start, identical
/// code folded, and the `PT_GNU_EH_FRAME` index the unwinder looks up
/// frames by, without which a backtrace finds none.
const ELF_OPTIONS: [&str; 10] = [
    "-z",
    "text",
    "-z",
    "noexecstack",
    "-z",
    "relro",
    "-z",
    "now",
    "--icf=all",
    "--eh-frame-hdr",
];

/// A static executable against musl (§14.14).
fn elf(lib: &Path, target: &Target, host: &Host, parts: &Parts<'_>) -> Line {
    let sysroot = &parts.sysroot;
    let mut line = bundled(lib, LD_LLD, host, target);
    let (start, begin, end) = match target.linker.executable.unwrap_or(Executable::StaticPie) {
        Executable::StaticPie => {
            line.args(["-pie", "--no-dynamic-linker"]);
            ("rcrt1.o", "crtbeginS.o", "crtendS.o")
        }
        Executable::Static => ("crt1.o", "crtbegin.o", "crtend.o"),
    };
    line.args(ELF_OPTIONS);
    line.arg("-o");
    line.arg(&parts.output);
    line.inputs([start, "crti.o", begin].map(|file| sysroot.join(file)));
    line.inputs(parts.objects.iter().cloned());
    line.input(parts.runtime.clone());
    line.inputs(parts.libs.iter().map(|name| parts.system_lib(name)));
    line.inputs([end, "crtn.o"].map(|file| sysroot.join(file)));
    line
}

/// The `lld-link` options after `-machine:`: unreferenced code removed and
/// identical code folded, the image's security features, the symbols the
/// MinGW-w64 runtime expects, and no library but those passed.
const COFF_OPTIONS: [&str; 9] = [
    "-opt:ref",
    "-opt:icf",
    "-dynamicbase",
    "-nxcompat",
    "-highentropyva",
    "-auto-import",
    "-runtime-pseudo-reloc",
    "-alternatename:__image_base__=__ImageBase",
    "-nodefaultlib",
];

/// The MinGW-w64 libraries after the recorded ones, by file so that
/// `libunwind.a` is the static library and not the import library of a
/// DLL; `{arch}` stands for the target's `arch`. In the UCRT build of
/// llvm-mingw the toolchain pins, `libmsvcrt.a` is the import library of
/// the Universal CRT (`api-ms-win-crt-*.dll`), the same file as
/// `libucrt.a`, not of the legacy `msvcrt.dll`.
const MINGW_LIBS: [&str; 10] = [
    "libmingw32.a",
    "libclang_rt.builtins-{arch}.a",
    "libunwind.a",
    "libmoldname.a",
    "libmingwex.a",
    "libmsvcrt.a",
    "libadvapi32.a",
    "libshell32.a",
    "libuser32.a",
    "libkernel32.a",
];

/// An executable that depends only on system DLLs, with MinGW-w64 start
/// files and libraries (§14.14).
/// `machine` is the `-machine:` name of the target's `arch`.
fn coff(
    lib: &Path,
    target: &Target,
    machine: &str,
    host: &Host,
    parts: &Parts<'_>,
) -> Result<Line, LinkError> {
    let sysroot = &parts.sysroot;
    let mut line = bundled(lib, LLD_LINK, host, target);
    line.arg("-lldmingw");
    let mut out = OsString::from("-out:");
    out.push(&parts.output);
    line.arg(out);
    line.arg(format!("-machine:{machine}"));
    line.args(COFF_OPTIONS);
    line.inputs(["crt2.o", "crtbegin.o"].map(|file| sysroot.join(file)));
    line.inputs(parts.objects.iter().cloned());
    line.input(parts.runtime.clone());
    line.inputs(parts.libs.iter().map(|name| parts.system_lib(name)));
    // Twice, since the libraries refer to each other and are read in order.
    for _ in 0..2 {
        line.inputs(MINGW_LIBS.map(|file| sysroot.join(file.replace("{arch}", &target.arch))));
    }
    line.input(sysroot.join("crtend.o"));
    if !host.windows {
        let mut paths = std::iter::once(&parts.output).chain(&line.inputs);
        if let Some(path) = paths.find(|path| reads_as_option(path)) {
            return Err(LinkError::AmbiguousPath(path.clone()));
        }
    }
    Ok(line)
}

/// Whether `lld-link` on a host other than Windows reads `path` as an
/// option: its first component after the root holds a `:`, as in
/// `/out:x/main.o`.
fn reads_as_option(path: &Path) -> bool {
    path.components()
        .find_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .is_some_and(|name| name.to_string_lossy().contains(':'))
}

/// An executable that depends only on `libSystem`, linked by the system
/// linker through `xcrun` against the SDK the host reports (§14.14);
/// `arch` is the `-arch` name of the target's `arch`.
fn macho(
    toolchain: &Toolchain,
    target: &Target,
    arch: &str,
    host: &Host,
    parts: &Parts<'_>,
) -> Result<Line, LinkError> {
    let Some(sdk) = &host.sdk else {
        return Err(LinkError::no_developer_tools(&toolchain.xcrun));
    };
    let mut line = Line::new(
        toolchain.xcrun.clone(),
        LinkError::no_developer_tools(&toolchain.xcrun),
    );
    line.arg("ld");
    line.args(&target.linker.args);
    line.args([
        "-arch",
        arch,
        "-platform_version",
        "macos",
        MACOS_DEPLOYMENT_TARGET,
    ]);
    line.arg(&sdk.version);
    line.arg("-syslibroot");
    line.arg(&sdk.path);
    // The debug map names each object relative to the output's folder, so
    // the executable holds no path of the machine that built it; `dsymutil`
    // is given the folder to find them in (see `dsymutil`).
    if let Some(folder) = parts.output.parent() {
        let mut prefix = folder.as_os_str().to_owned();
        prefix.push("/");
        line.arg("-oso_prefix");
        line.arg(prefix);
    }
    line.arg("-o");
    line.arg(&parts.output);
    line.inputs(parts.objects.iter().cloned());
    line.input(parts.runtime.clone());
    line.args(parts.libs.iter().map(|name| format!("-l{name}")));
    line.arg("-lSystem");
    Ok(line)
}

fn unsupported_arch(arch: &str, linker: &str) -> LinkError {
    LinkError::Unsupported(format!("linking for `arch` `{arch}` with {linker}"))
}

/// `path` made absolute against the working folder.
pub(crate) fn absolute(path: &Path) -> Result<PathBuf, LinkError> {
    std::path::absolute(path).map_err(|source| LinkError::Io {
        path: path.to_owned(),
        source,
    })
}

/// The text of the [`LIBS_FILE`] at `path`, in the toolchain at `lib`.
fn read_libs(lib: &Path, path: &Path) -> Result<String, LinkError> {
    std::fs::read_to_string(path).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => LinkError::ToolchainFileMissing {
            lib: lib.to_owned(),
            path: path.to_owned(),
        },
        _ => LinkError::Io {
            path: path.to_owned(),
            source,
        },
    })
}
