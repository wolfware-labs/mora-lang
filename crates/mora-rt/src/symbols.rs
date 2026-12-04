//! The runtime's exports: the one declaration of each entry point compiled
//! code calls, with the C signature it is called with (§13.9), and its
//! address for the JIT.

use mora_rt_core::alloc::mora_rt_alloc;
use mora_rt_core::float::{mora_rt_fmod, mora_rt_fmodf};
use mora_rt_core::string::MoraString;

use crate::format::{
    mora_rt_format_begin, mora_rt_format_char, mora_rt_format_end, mora_rt_format_f32,
    mora_rt_format_f64, mora_rt_format_i64, mora_rt_format_print, mora_rt_format_string,
    mora_rt_format_u64,
};
use crate::output::{mora_rt_flush, mora_rt_write_stderr, mora_rt_write_stdout};
use crate::panic::{
    mora_rt_panic, mora_rt_panic_message, mora_rt_panic_overflow, mora_rt_panic_todo,
    mora_rt_panic_unreachable,
};
use crate::string::{mora_rt_string_concat, mora_rt_string_eq, mora_rt_string_length};

/// How a value crosses a call of an export, in the C convention of the
/// target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiKind {
    /// An integer of `bytes` bytes.
    Int {
        /// Its width in bytes.
        bytes: u8,
        /// Whether it is signed.
        signed: bool,
    },
    /// A `bool`, one byte that is 0 or 1.
    Bool,
    /// A 32-bit float.
    Float,
    /// A 64-bit float.
    Double,
    /// An address, or an integer as wide as one (`isize`, `usize`).
    Pointer,
}

/// What a call of an export gives back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiReturn {
    /// Nothing: the call returns no value.
    Nothing,
    /// The call never returns.
    Never,
    /// A value of this kind.
    Value(AbiKind),
}

/// An entry point of the runtime that compiled code calls.
#[derive(Clone, Copy, Debug)]
pub struct Export {
    /// The symbol, which is the name of the Rust function.
    pub name: &'static str,
    /// The address of the function in this process.
    pub address: *const u8,
    /// How each parameter crosses, in order.
    pub params: &'static [AbiKind],
    /// What a call gives back.
    pub returns: AbiReturn,
    /// For an export that nothing calls yet, the milestone, as its phase and
    /// number, whose code will call it; `None` for one that `Std` or the
    /// compiler calls.
    pub kept_for: Option<(u8, u8)>,
}

/// A Rust type that crosses a call as one [`AbiKind`].
trait AbiValue {
    const KIND: AbiKind;
}

/// [`AbiValue`] for integer types, signed or not, by their width.
macro_rules! abi_int {
    ($($ty:ty => $signed:literal),* $(,)?) => {
        $(impl AbiValue for $ty {
            // An integer type is at most 16 bytes wide.
            const KIND: AbiKind = AbiKind::Int {
                bytes: size_of::<$ty>() as u8,
                signed: $signed,
            };
        })*
    };
}

abi_int!(i32 => true, u32 => false, i64 => true, u64 => false);

impl AbiValue for bool {
    const KIND: AbiKind = AbiKind::Bool;
}

impl AbiValue for f32 {
    const KIND: AbiKind = AbiKind::Float;
}

impl AbiValue for f64 {
    const KIND: AbiKind = AbiKind::Double;
}

impl AbiValue for isize {
    const KIND: AbiKind = AbiKind::Pointer;
}

impl AbiValue for usize {
    const KIND: AbiKind = AbiKind::Pointer;
}

impl<T> AbiValue for *const T {
    const KIND: AbiKind = AbiKind::Pointer;
}

impl<T> AbiValue for *mut T {
    const KIND: AbiKind = AbiKind::Pointer;
}

/// A Rust return type of an export that returns.
trait AbiResult {
    const RETURNS: AbiReturn;
}

impl AbiResult for () {
    const RETURNS: AbiReturn = AbiReturn::Nothing;
}

impl<T: AbiValue> AbiResult for T {
    const RETURNS: AbiReturn = AbiReturn::Value(T::KIND);
}

/// A function pointer type an export is declared with: what its parameters
/// and result say of how a call crosses.
trait ExportFn: Copy {
    const PARAMS: &'static [AbiKind];
    const RETURNS: AbiReturn;

    /// The address of the function.
    fn address(self) -> *const u8;
}

/// [`ExportFn`] for the `extern "C"` function pointer types, safe and
/// unsafe, with the parameters `$param`, that return a value, nothing or
/// never.
macro_rules! export_fn {
    ($($param:ident)*) => {
        export_fn!(@returns [$($param)*] [extern "C" fn($($param),*) -> R]);
        export_fn!(@returns [$($param)*] [unsafe extern "C" fn($($param),*) -> R]);
        export_fn!(@never [$($param)*] [extern "C" fn($($param),*) -> !]);
        export_fn!(@never [$($param)*] [unsafe extern "C" fn($($param),*) -> !]);
    };
    (@returns [$($param:ident)*] [$($pointer:tt)*]) => {
        impl<$($param: AbiValue,)* R: AbiResult> ExportFn for $($pointer)* {
            const PARAMS: &'static [AbiKind] = &[$($param::KIND),*];
            const RETURNS: AbiReturn = R::RETURNS;

            fn address(self) -> *const u8 {
                self as *const u8
            }
        }
    };
    (@never [$($param:ident)*] [$($pointer:tt)*]) => {
        impl<$($param: AbiValue),*> ExportFn for $($pointer)* {
            const PARAMS: &'static [AbiKind] = &[$($param::KIND),*];
            const RETURNS: AbiReturn = AbiReturn::Never;

            fn address(self) -> *const u8 {
                self as *const u8
            }
        }
    };
}

// Up to the longest export's arity, `mora_rt_panic_overflow`'s.
export_fn!();
export_fn!(A);
export_fn!(A B);
export_fn!(A B C);
export_fn!(A B C D);
export_fn!(A B C D E);
export_fn!(A B C D E F);
export_fn!(A B C D E F G);
export_fn!(A B C D E F G H);

impl Export {
    /// The export `name` of `function`, declared as the pointer type `F`.
    fn of<F: ExportFn>(name: &'static str, function: F, kept_for: Option<(u8, u8)>) -> Export {
        Export {
            name,
            address: function.address(),
            params: F::PARAMS,
            returns: F::RETURNS,
            kept_for,
        }
    }
}

/// The [`Export`] of the function `$function`, declared with the function
/// pointer type `$ty`: a function whose signature differs does not compile.
macro_rules! export {
    ($function:ident: $ty:ty) => {
        Export::of::<$ty>(stringify!($function), $function, None)
    };
    ($function:ident: $ty:ty, kept_for: ($phase:literal, $number:literal)) => {
        Export::of::<$ty>(stringify!($function), $function, Some(($phase, $number)))
    };
}

/// Every entry point compiled code calls: those `Std` imports (§13.9), those
/// the compiler calls itself, and those kept for the milestone whose code
/// will call them.
pub fn exports() -> Vec<Export> {
    vec![
        export!(mora_rt_panic: unsafe extern "C" fn(
            file: *const u8,
            file_len: usize,
            line: u32,
            column: u32,
            message: *const u8,
            message_len: usize,
        ) -> !),
        export!(mora_rt_panic_overflow: unsafe extern "C" fn(
            file: *const u8,
            file_len: usize,
            line: u32,
            column: u32,
            op: u32,
            signed: u32,
            left: u64,
            right: u64,
        ) -> !),
        export!(mora_rt_panic_message: unsafe extern "C" fn(
            file: *const u8,
            file_len: usize,
            line: u32,
            column: u32,
            message: *const MoraString,
        ) -> !),
        export!(mora_rt_panic_unreachable: unsafe extern "C" fn(
            file: *const u8,
            file_len: usize,
            line: u32,
            column: u32,
        ) -> !),
        export!(mora_rt_panic_todo: unsafe extern "C" fn(
            file: *const u8,
            file_len: usize,
            line: u32,
            column: u32,
        ) -> !),
        export!(mora_rt_fmod: extern "C" fn(a: f64, b: f64) -> f64),
        export!(mora_rt_fmodf: extern "C" fn(a: f32, b: f32) -> f32),
        export!(mora_rt_string_concat: unsafe extern "C" fn(
            parts: *const MoraString,
            count: usize,
            out: *mut MoraString,
        )),
        export!(mora_rt_string_eq: unsafe extern "C" fn(
            a: *const MoraString,
            b: *const MoraString,
        ) -> bool),
        export!(mora_rt_string_length: unsafe extern "C" fn(s: *const MoraString) -> i32),
        export!(mora_rt_format_begin: extern "C" fn(capacity: isize) -> isize),
        export!(mora_rt_format_i64: extern "C" fn(handle: isize, value: i64)),
        export!(mora_rt_format_u64: extern "C" fn(handle: isize, value: u64)),
        export!(mora_rt_format_f32: extern "C" fn(handle: isize, value: f32)),
        export!(mora_rt_format_f64: extern "C" fn(handle: isize, value: f64)),
        export!(mora_rt_format_char: extern "C" fn(handle: isize, value: i32)),
        export!(mora_rt_format_string: unsafe extern "C" fn(
            handle: isize,
            s: *const MoraString,
        )),
        export!(mora_rt_format_end: unsafe extern "C" fn(handle: isize, out: *mut MoraString)),
        export!(mora_rt_format_print: extern "C" fn(handle: isize, line: i32)),
        // Console error output and flushing (§13.1).
        export!(
            mora_rt_write_stdout: unsafe extern "C" fn(ptr: *const u8, len: usize),
            kept_for: (5, 8)
        ),
        export!(
            mora_rt_write_stderr: unsafe extern "C" fn(ptr: *const u8, len: usize),
            kept_for: (5, 8)
        ),
        export!(mora_rt_flush: extern "C" fn(), kept_for: (5, 8)),
        // The objects compiled code allocates (§13.1, §13.3); until then
        // only the runtime's strings call it.
        export!(
            mora_rt_alloc: unsafe extern "C" fn(size: usize, align: usize) -> *mut u8,
            kept_for: (2, 3)
        ),
    ]
}

/// Every entry point generated code calls with its address. A JIT resolves
/// calls through this list; an object file leaves them to the linker.
pub fn jit_symbols() -> Vec<(&'static str, *const u8)> {
    exports()
        .iter()
        .map(|export| (export.name, export.address))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;

    #[test]
    fn jit_symbols_are_the_exports_unique_and_non_null() {
        let symbols = jit_symbols();
        let exported: Vec<(&str, *const u8)> = exports()
            .iter()
            .map(|export| (export.name, export.address))
            .collect();
        assert_eq!(symbols, exported);
        let mut names: Vec<&str> = symbols.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), symbols.len());
        assert!(symbols.iter().all(|(_, address)| !address.is_null()));
        assert!(
            !names.iter().any(|name| name.starts_with("__mora_standin_")),
            "{names:?}"
        );
    }

    #[test]
    fn an_export_takes_its_kinds_from_its_rust_signature() {
        let exports = exports();
        let export = |name: &str| *exports.iter().find(|export| export.name == name).unwrap();
        let int = |bytes, signed| AbiKind::Int { bytes, signed };
        let pointer = AbiKind::Pointer;
        let panic = export("mora_rt_panic");
        let u32 = int(4, false);
        assert_eq!(panic.params, [pointer, pointer, u32, u32, pointer, pointer]);
        assert_eq!(panic.returns, AbiReturn::Never);
        let overflow = export("mora_rt_panic_overflow");
        assert_eq!(overflow.params[6..], [int(8, false); 2]);
        let long = export("mora_rt_format_i64");
        assert_eq!(long.params, [pointer, int(8, true)]);
        let equal = export("mora_rt_string_eq");
        assert_eq!(equal.returns, AbiReturn::Value(AbiKind::Bool));
        let char = export("mora_rt_format_char");
        assert_eq!(char.params, [pointer, int(4, true)]);
        assert_eq!(char.returns, AbiReturn::Nothing);
        let fmodf = export("mora_rt_fmodf");
        assert_eq!(fmodf.params, [AbiKind::Float; 2]);
        assert_eq!(fmodf.returns, AbiReturn::Value(AbiKind::Float));
        let fmod = export("mora_rt_fmod");
        assert_eq!(fmod.returns, AbiReturn::Value(AbiKind::Double));
        assert_eq!(export("mora_rt_flush").kept_for, Some((5, 8)));
        assert_eq!(fmod.kept_for, None);
        let alloc = export("mora_rt_alloc");
        assert_eq!(alloc.returns, AbiReturn::Value(pointer));
        assert_eq!(alloc.kept_for, Some((2, 3)));
    }

    /// What a scan of sources finds: the name of each function named
    /// `mora_rt_*` that a line of its own marks `#[unsafe(no_mangle)]`, as
    /// `cargo fmt` writes the attribute, and what keeps the scan from
    /// seeing an export.
    #[derive(Debug, Default)]
    struct Scan {
        names: Vec<String>,
        problems: Vec<String>,
    }

    /// Adds what the sources under `dir` hold to `scan`. An `export_name`
    /// attribute is a problem, since it exports a symbol under a name this
    /// scan does not read, and so is a `no_mangle` that no function follows.
    fn scan_exports(dir: &Path, scan: &mut Scan) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan_exports(&path, scan);
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let text = fs::read_to_string(&path).unwrap();
            let mut lines = text.lines();
            while let Some(line) = lines.next() {
                let attribute = line.trim();
                if attribute.starts_with("#[unsafe(export_name") {
                    let at = path.display();
                    let problem =
                        format!("{at}: `{attribute}` exports a name the scan does not see");
                    scan.problems.push(problem);
                    continue;
                }
                if attribute != "#[unsafe(no_mangle)]" {
                    continue;
                }
                // The first line after the attribute that declares a function.
                let Some(declaration) = lines.find(|line| line.contains("fn ")) else {
                    let problem = format!("{}: no function after `no_mangle`", path.display());
                    scan.problems.push(problem);
                    break;
                };
                let after = &declaration[declaration.find("fn ").unwrap() + 3..];
                let name: String = after
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if name.starts_with("mora_rt_") {
                    scan.names.push(name);
                }
            }
        }
    }

    #[test]
    fn a_scan_reads_rust_sources_and_names_what_it_cannot_see() {
        // Unit tests have no cargo folder of their own for scratch files.
        let dir = mora_test_support::Scratch::new(std::env::temp_dir(), "mora-rt-scan-exports");
        let marked = "#[unsafe(no_mangle)]\npub extern \"C\" fn";
        fs::create_dir(dir.join("nested")).unwrap();
        let found = format!("{marked} mora_rt_found() {{}}\n{marked} other() {{}}\n");
        fs::write(dir.join("nested/found.rs"), found).unwrap();
        fs::write(
            dir.join("notes.txt"),
            format!("{marked} mora_rt_unread() {{}}\n"),
        )
        .unwrap();
        let renamed = "#[unsafe(export_name = \"mora_rt_renamed\")]\nfn renamed() {}\n";
        fs::write(dir.join("renamed.rs"), renamed).unwrap();
        fs::write(dir.join("last.rs"), "#[unsafe(no_mangle)]\n").unwrap();
        let mut scan = Scan::default();
        scan_exports(&dir, &mut scan);
        scan.problems.sort_unstable();
        assert_eq!(scan.names, ["mora_rt_found"]);
        let at = |file: &str| dir.join(file).display().to_string();
        assert_eq!(
            scan.problems,
            [
                format!("{}: no function after `no_mangle`", at("last.rs")),
                format!(
                    "{}: `#[unsafe(export_name = \"mora_rt_renamed\")]` exports a name the scan \
                     does not see",
                    at("renamed.rs")
                ),
            ]
        );
    }

    #[test]
    fn the_export_table_holds_every_no_mangle_runtime_function() {
        // This crate's sources, and those of the core it builds on.
        let crates = mora_test_support::repo_root().join("crates");
        let mut scan = Scan::default();
        for sources in [crates.join("mora-rt/src"), crates.join("mora-rt-core/src")] {
            scan_exports(&sources, &mut scan);
        }
        assert_eq!(scan.problems, Vec::<String>::new());
        let mut defined = scan.names;
        defined.sort_unstable();
        let mut listed: Vec<String> = exports()
            .iter()
            .map(|export| export.name.to_owned())
            .collect();
        listed.sort_unstable();
        assert!(defined.contains(&"mora_rt_alloc".to_owned()), "{defined:?}");
        assert_eq!(defined, listed);
    }
}
