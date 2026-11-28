//! Process startup (§13.1).

use std::ffi::{c_char, c_int};

unsafe extern "C" {
    /// Emitted by the compiler: runs the program and returns its exit code
    /// (§4.6).
    fn __mora_main() -> i32;
}

/// The process entry symbol. The C runtime of each platform calls `main`.
/// The process arguments come from `argc` and `argv` on Linux and macOS,
/// and from the UTF-16 command line on Windows (§13.8).
#[unsafe(no_mangle)]
pub extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    #[cfg(not(windows))]
    // SAFETY: the C runtime passes `argc` pointers to strings that end with
    // a 0 byte.
    let args = unsafe { crate::args::collect_c(argc, argv) };
    // The standard library splits the command line by the rules of the
    // platform's C runtime.
    #[cfg(windows)]
    let args = {
        use std::os::windows::ffi::OsStrExt;
        let _ = (argc, argv);
        std::env::args_os()
            .map(|arg| crate::args::text_of_utf16(&arg.encode_wide().collect::<Vec<u16>>()))
            .collect()
    };
    // SAFETY: the program defines `__mora_main` with this signature.
    crate::run_entry(args, || unsafe { __mora_main() })
}
