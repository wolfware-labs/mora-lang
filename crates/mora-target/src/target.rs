//! A target description and the rules it must follow (§19.4).

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::{builtin, linker_args};

/// One target description, as written in its TOML file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Target {
    /// The name used by `--target` and in `lib/rt/<name>/`, such as `x86_64-linux`.
    pub name: String,
    /// The LLVM-style triple the backend and the linker receive.
    pub triple: String,
    /// The `Os` value of `[Cfg]` (§17.2).
    pub os: String,
    /// The `Arch` value of `[Cfg]` (§17.2).
    pub arch: String,
    /// Pointer width in bits: 32 or 64.
    pub pointer_width: u32,
    /// Byte order.
    pub endian: Endian,
    /// The object file format the backend writes.
    pub object_format: ObjectFormat,
    /// The C calling convention Mora functions use (§13.7).
    pub call_conv: CallConv,
    /// The code generator.
    pub backend: Backend,
    /// The runtime library linked into executables.
    pub runtime: Runtime,
    /// The platform capabilities the target offers (§19.4 rule 4).
    pub capabilities: Vec<Capability>,
    /// Alignments of the primitive types.
    pub align: Align,
    /// How executables are linked.
    pub linker: Linker,
}

/// Byte order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Endian {
    /// Least significant byte first.
    Little,
    /// Most significant byte first.
    Big,
}

impl Endian {
    /// The value's spelling in a description file.
    pub fn name(self) -> &'static str {
        match self {
            Endian::Little => "little",
            Endian::Big => "big",
        }
    }
}

/// An object file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObjectFormat {
    /// ELF, for Linux and bare metal.
    Elf,
    /// Mach-O, for macOS.
    Macho,
    /// COFF, for Windows.
    Coff,
    /// WebAssembly.
    Wasm,
}

impl ObjectFormat {
    /// The value's spelling in a description file.
    pub fn name(self) -> &'static str {
        match self {
            ObjectFormat::Elf => "elf",
            ObjectFormat::Macho => "macho",
            ObjectFormat::Coff => "coff",
            ObjectFormat::Wasm => "wasm",
        }
    }
}

/// A C calling convention (§13.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallConv {
    /// System V AMD64.
    Sysv64,
    /// AAPCS64.
    Aapcs64,
    /// Apple's arm64 variant of AAPCS64.
    AppleAapcs64,
    /// Microsoft x64.
    Win64,
    /// Microsoft's arm64 convention.
    WinArm64,
    /// The RISC-V LP64D convention.
    Lp64d,
    /// The 32-bit Arm AAPCS.
    Aapcs,
}

impl CallConv {
    /// The value's spelling in a description file.
    fn name(self) -> &'static str {
        match self {
            CallConv::Sysv64 => "sysv64",
            CallConv::Aapcs64 => "aapcs64",
            CallConv::AppleAapcs64 => "apple-aapcs64",
            CallConv::Win64 => "win64",
            CallConv::WinArm64 => "win-arm64",
            CallConv::Lp64d => "lp64d",
            CallConv::Aapcs => "aapcs",
        }
    }

    /// The width, in bits, of the pointers this convention passes.
    fn pointer_width(self) -> u32 {
        match self {
            CallConv::Aapcs => 32,
            CallConv::Sysv64
            | CallConv::Aapcs64
            | CallConv::AppleAapcs64
            | CallConv::Win64
            | CallConv::WinArm64
            | CallConv::Lp64d => 64,
        }
    }

    /// Whether this is a convention of the instruction set `arch`: `x86_64`,
    /// `aarch64` and `riscv64` by name, and 32-bit Arm by an `arch` that
    /// starts with `arm`, but not `arm64`, or with `thumb`.
    fn fits_arch(self, arch: &str) -> bool {
        match self {
            CallConv::Sysv64 | CallConv::Win64 => arch == "x86_64",
            CallConv::Aapcs64 | CallConv::AppleAapcs64 | CallConv::WinArm64 => arch == "aarch64",
            CallConv::Lp64d => arch == "riscv64",
            CallConv::Aapcs => {
                (arch.starts_with("arm") && !arch.starts_with("arm64")) || arch.starts_with("thumb")
            }
        }
    }
}

/// A code generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backend {
    /// Cranelift (§14.13).
    Cranelift,
}

/// The runtime library linked into executables (§19.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Runtime {
    /// `libmora_rt.a`: the hosted platform layer with `mora-rt-core` bundled.
    Hosted,
    /// `libmora_rt_core.a` alone, for a platform layer supplied with the program.
    Core,
}

impl Runtime {
    /// The file name of this runtime's library in `lib/rt/<target>/` for
    /// `build` (§19.2). The core runtime has one build.
    pub const fn library(self, build: RuntimeBuild) -> &'static str {
        match (self, build) {
            (Runtime::Hosted, RuntimeBuild::Release) => "libmora_rt.a",
            (Runtime::Hosted, RuntimeBuild::Debug) => "libmora_rt_debug.a",
            (Runtime::Core, _) => "libmora_rt_core.a",
        }
    }
}

/// The file beside the runtime libraries in `lib/rt/<target>/` that lists
/// the system libraries they need, as `-l<name>` arguments separated by white
/// space, one per line as `cargo xtask runtime` writes it (§19.2).
pub const LIBS_FILE: &str = "libmora_rt.libs";

/// Whether `name`, a word of a [`LIBS_FILE`] after its `-l`, can name a
/// system library: non-empty, of ASCII letters, digits, `_`, `-` and `.`, so
/// that `lib<name>.a` stays one file in `lib/sysroot/<target>/` and
/// `-l<name>` one argument (§14.14). `cargo xtask runtime` writes only such
/// names, and `mora-link` reads only such names.
pub fn is_library_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Which build of the runtime library a program links (§13.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeBuild {
    /// The release runtime.
    Release,
    /// The debug runtime, with its extra checks.
    Debug,
}

/// The oldest macOS version a macOS executable runs on, passed to the linker
/// and used when the runtime is built (§14.14).
pub const MACOS_DEPLOYMENT_TARGET: &str = "11.0";

/// A platform capability (§19.4 rule 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    /// A heap allocator.
    Heap,
    /// Operating system threads.
    Threads,
    /// A file system.
    Fs,
    /// Sockets.
    Net,
    /// Standard input, output and error.
    Stdio,
    /// A monotonic clock.
    Clock,
    /// A source of random bytes.
    Random,
    /// Processes and exit codes.
    Process,
    /// Environment variables and arguments.
    Env,
}

impl Capability {
    /// The value's spelling in a description file.
    fn name(self) -> &'static str {
        match self {
            Capability::Heap => "heap",
            Capability::Threads => "threads",
            Capability::Fs => "fs",
            Capability::Net => "net",
            Capability::Stdio => "stdio",
            Capability::Clock => "clock",
            Capability::Random => "random",
            Capability::Process => "process",
            Capability::Env => "env",
        }
    }
}

/// Alignments of the primitive types, in bytes. One-byte types are always
/// aligned to one byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Align {
    /// `short` and `ushort`.
    pub i16: u32,
    /// `int`, `uint` and `char`.
    pub i32: u32,
    /// `long` and `ulong`.
    pub i64: u32,
    /// `float`.
    pub f32: u32,
    /// `double`.
    pub f64: u32,
    /// Pointers, `nint` and `nuint`.
    pub pointer: u32,
}

/// How executables are linked (§14.14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Linker {
    /// Which linker, by the name of the program.
    pub flavor: LinkerFlavor,
    /// The ELF executable type. Defaults to a static PIE for `ld.lld`.
    #[serde(default)]
    pub executable: Option<Executable>,
    /// Arguments passed before the objects and libraries: only those the
    /// flavor may take from a description (§19.4 rule 1).
    pub args: Vec<String>,
}

/// How `ld.lld` links an executable against musl (§14.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Executable {
    /// A static position-independent executable.
    StaticPie,
    /// A static executable loaded at a fixed address.
    Static,
}

/// A linker, by the name it is run under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkerFlavor {
    /// `ld.lld`, for ELF.
    #[serde(rename = "ld.lld")]
    LdLld,
    /// The macOS system linker, run as `xcrun ld`.
    #[serde(rename = "ld64")]
    Ld64,
    /// `lld-link`, for COFF.
    #[serde(rename = "lld-link")]
    LldLink,
    /// `wasm-ld`, for WebAssembly.
    #[serde(rename = "wasm-ld")]
    WasmLd,
}

impl LinkerFlavor {
    /// The value's spelling in a description file.
    pub(crate) fn name(self) -> &'static str {
        match self {
            LinkerFlavor::LdLld => "ld.lld",
            LinkerFlavor::Ld64 => "ld64",
            LinkerFlavor::LldLink => "lld-link",
            LinkerFlavor::WasmLd => "wasm-ld",
        }
    }

    /// The object format this linker reads.
    pub fn object_format(self) -> ObjectFormat {
        match self {
            LinkerFlavor::LdLld => ObjectFormat::Elf,
            LinkerFlavor::Ld64 => ObjectFormat::Macho,
            LinkerFlavor::LldLink => ObjectFormat::Coff,
            LinkerFlavor::WasmLd => ObjectFormat::Wasm,
        }
    }
}

impl Target {
    /// The built-in target called `name`.
    pub fn builtin(name: &str) -> Result<Target, Error> {
        let Some(text) = builtin::text(name) else {
            return Err(Error::Unknown(name.to_owned()));
        };
        Target::parse_from(text, || format!("built-in target `{name}`"))
    }

    /// The built-in target whose `arch` and `os` are the arguments.
    pub fn for_platform(arch: &str, os: &str) -> Result<Target, Error> {
        for name in builtin::builtin_names() {
            let target = Target::builtin(name)?;
            if target.arch == arch && target.os == os {
                return Ok(target);
            }
        }
        Err(Error::Unknown(format!("{arch}-{os}")))
    }

    /// The built-in target of the machine this process runs on.
    pub fn host() -> Result<Target, Error> {
        Target::for_platform(std::env::consts::ARCH, std::env::consts::OS)
    }

    /// Reads a description from a file.
    pub fn load(path: &Path) -> Result<Target, Error> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::Read {
            path: path.to_owned(),
            source,
        })?;
        Target::parse_from(&text, || path.display().to_string())
    }

    /// Parses `text`, naming `origin` in the error.
    fn parse_from(text: &str, origin: impl FnOnce() -> String) -> Result<Target, Error> {
        Target::parse(text).map_err(|message| Error::Invalid {
            origin: origin(),
            message,
        })
    }

    /// Resolves a `--target` argument: a path when it ends in `.toml`,
    /// otherwise the name of a built-in target.
    pub fn resolve(arg: &str) -> Result<Target, Error> {
        if arg.ends_with(".toml") {
            Target::load(Path::new(arg))
        } else {
            Target::builtin(arg)
        }
    }

    /// Checks a target name used as a path component and linker argument.
    pub fn validate_name(name: &str) -> Result<(), String> {
        check_component("name", name, &['-', '_'], "`-` and `_`")
    }

    /// Parses and checks a description.
    pub fn parse(text: &str) -> Result<Target, String> {
        let target: Target = toml::from_str(text).map_err(|err| err.to_string())?;
        target.validate()?;
        Ok(target)
    }

    /// The `[Cfg]` conditions this target sets (§17.2).
    pub fn cfg(&self) -> [(&'static str, &str); 2] {
        [("Os", &self.os), ("Arch", &self.arch)]
    }

    /// The size of a pointer in bytes.
    pub fn pointer_bytes(&self) -> u32 {
        self.pointer_width / 8
    }

    /// Whether the target offers `capability`.
    pub fn has(&self, capability: Capability) -> bool {
        self.capabilities.contains(&capability)
    }

    fn validate(&self) -> Result<(), String> {
        // `name` and `triple` become path components (`lib/rt/<name>/`) and
        // linker arguments on every host, so `check_component` holds them to
        // what a path component may be on each of them.
        Self::validate_name(&self.name)?;
        for (key, value) in [("os", &self.os), ("arch", &self.arch)] {
            if !is_name(value, &['_']) {
                return Err(format!(
                    "`{key}` must be lowercase letters, digits and `_`, not `{value}`"
                ));
            }
        }
        check_component("triple", &self.triple, &['_', '.', '-'], "`_`, `.` and `-`")?;
        if !matches!(self.pointer_width, 32 | 64) {
            return Err(format!(
                "`pointer-width` must be 32 or 64, not {}",
                self.pointer_width
            ));
        }
        let conv = self.call_conv;
        if conv.pointer_width() != self.pointer_width {
            return Err(format!(
                "`call-conv` {} needs a `pointer-width` of {}, not {}",
                conv.name(),
                conv.pointer_width(),
                self.pointer_width
            ));
        }
        if !conv.fits_arch(&self.arch) {
            return Err(format!(
                "`call-conv` {} is not a convention of `arch` `{}`",
                conv.name(),
                self.arch
            ));
        }
        let align = &self.align;
        for (key, value, size) in [
            ("i16", align.i16, 2),
            ("i32", align.i32, 4),
            ("i64", align.i64, 8),
            ("f32", align.f32, 4),
            ("f64", align.f64, 8),
            ("pointer", align.pointer, self.pointer_bytes()),
        ] {
            if !value.is_power_of_two() || value > size {
                return Err(format!(
                    "`align.{key}` must be a power of two no larger than {size}, not {value}"
                ));
            }
        }
        for (i, capability) in self.capabilities.iter().enumerate() {
            if self.capabilities[..i].contains(capability) {
                return Err(format!("capability {} is listed twice", capability.name()));
            }
        }
        let reads = self.linker.flavor.object_format();
        if reads != self.object_format {
            return Err(format!(
                "linker {} reads {} objects, but `object-format` is {}",
                self.linker.flavor.name(),
                reads.name(),
                self.object_format.name()
            ));
        }
        if self.linker.executable.is_some() && self.linker.flavor != LinkerFlavor::LdLld {
            return Err(format!(
                "`linker.executable` requires ld.lld, but `linker.flavor` is {}",
                self.linker.flavor.name()
            ));
        }
        linker_args::check(self.linker.flavor, &self.linker.args)
    }
}

/// The longest `name` or `triple`, and the longest project name, in bytes
/// (§17.2, §19.4 rule 1).
const MAX_COMPONENT_BYTES: usize = 64;

/// Whether `name` can be one file name on every host, as far as device names
/// and length go: it is no device name Windows reserves in every folder
/// (`con`, `prn`, `aux`, `nul`, or `com` or `lpt` and a digit `1` to `9` or
/// a superscript `¹`, `²` or `³`, in any case, alone or before a `.`) and is
/// at most 64 bytes long (§19.4 rule 1).
/// The characters are left to the caller's own rule, as for a target's
/// `name` and `triple` or a project's name (§17.2).
pub fn is_portable_file_name(name: &str) -> bool {
    !is_reserved_device_name(name) && name.len() <= MAX_COMPONENT_BYTES
}

/// Checks `value`, the description's `key`, as a path component and a linker
/// argument: it is a portable file name ([`is_portable_file_name`]), starts
/// with a lowercase letter or a digit and holds only those and `extra`
/// (spelled `allowed` in the message), and does not end in `.`, which Windows
/// drops from a file name. Portability is checked first, through the one
/// predicate a project's name shares, so that `COM1` is reported as a device
/// name rather than as upper case, and a value over the length limit is
/// reported by its length, even when it is also a device name, before the
/// rules whose messages quote the value.
fn check_component(key: &str, value: &str, extra: &[char], allowed: &str) -> Result<(), String> {
    if !is_portable_file_name(value) {
        return Err(if value.len() > MAX_COMPONENT_BYTES {
            format!(
                "`{key}` must be at most {MAX_COMPONENT_BYTES} bytes, not {}",
                value.len()
            )
        } else {
            format!(
                "`{key}` must not be a device name Windows reserves (`con`, `prn`, `aux`, \
                 `nul`, or `com` or `lpt` and a digit `1` to `9`, `¹`, `²` or `³`, in any \
                 case, with or without an extension), not {value:?}"
            )
        });
    }
    if !is_component(value, extra) {
        return Err(format!(
            "`{key}` must start with a lowercase letter or a digit and hold only lowercase \
             letters, digits, {allowed}, not {value:?}"
        ));
    }
    if value.ends_with('.') {
        return Err(format!("`{key}` must not end in `.`, not {value:?}"));
    }
    Ok(())
}

/// Whether `s`, up to its first `.`, is a device name Windows reserves in
/// every folder, in any case: `con`, `prn`, `aux`, `nul`, or `com` or `lpt`
/// and a port number, `1` to `9` or the superscript `¹`, `²` or `³`. `com0`
/// and `lpt0` are no device.
pub fn is_reserved_device_name(s: &str) -> bool {
    let stem = s.split_once('.').map_or(s, |(stem, _)| stem);
    let is_port = |c: char| matches!(c, '1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}');
    match stem.char_indices().nth(3) {
        None => ["con", "prn", "aux", "nul"]
            .iter()
            .any(|name| stem.eq_ignore_ascii_case(name)),
        Some((at, port)) if stem.len() == at + port.len_utf8() && is_port(port) => ["com", "lpt"]
            .iter()
            .any(|name| stem[..at].eq_ignore_ascii_case(name)),
        Some(_) => false,
    }
}

/// Whether `s` starts with a lowercase ASCII letter or a digit and is made of
/// those and `extra`: as a path component or an argument, it never reads as
/// an option.
fn is_component(s: &str, extra: &[char]) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) && is_name(s, extra)
}

/// Whether `s` is non-empty and made of lowercase ASCII letters, digits and `extra`.
fn is_name(s: &str, extra: &[char]) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || extra.contains(&c))
}
