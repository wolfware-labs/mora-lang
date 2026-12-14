//! The backtrace printer shows the name a mangled Mora symbol stands for
//! (§11.4, §13.7), for a frame of this test binary whose symbol is
//! exported under a mangled name, as a function of compiled Mora code is.
//!
//! This is an integration test because the unit tests of `mora-rt` may not
//! export a symbol under a name of their own: the export scan of
//! `src/symbols.rs` reads every `export_name` there as one it cannot see.

#![cfg(any(target_os = "linux", target_os = "macos"))]
// Test code may unwrap (CONTRIBUTING.md, Code rules).
#![allow(clippy::unwrap_used, clippy::expect_used)]
// A function exported under a mangled name, as `export_name` writes it.
#![allow(unsafe_code)]

use std::hint::black_box;

use mora_rt::{BACKTRACE_SETTING, backtrace_text, run_entry};
use mora_rt_core::panic::panic_without_location;
use mora_test_support::{child_test, only_in_child};

/// Set in the child process of the panic test.
const CHILD_ENV: &str = "MORA_RT_BACKTRACE_NAMES_CHILD";

/// The symbol of `UsersApi.Program.Main` (§13.7).
const SYMBOL: &str = "_M8UsersApi7Program4MainE";

/// The name the printer shows for it.
const NAME: &str = "UsersApi.Program.Main";

/// A function whose symbol is [`SYMBOL`], which calls `then`.
#[inline(never)]
#[unsafe(export_name = "_M8UsersApi7Program4MainE")]
fn mora_main(then: fn() -> String) -> String {
    black_box(then())
}

/// Windows CodeView names this Rust test frame by its Rust function name.
#[test]
fn a_frame_of_mora_code_prints_its_demangled_name() {
    let text = black_box(mora_main(backtrace_text));
    assert!(text.starts_with("backtrace:\n"), "{text}");
    assert!(text.contains(&format!(": {NAME}\n")), "{text}");
    assert!(!text.contains(SYMBOL), "{text}");
}

/// Windows CodeView resolves the Rust test symbol even across the panic.
#[test]
fn a_panic_names_the_mora_functions_it_came_through() {
    let output = child_test("child_panics_below_main", CHILD_ENV)
        .env(BACKTRACE_SETTING, "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(&format!(": {NAME}\n")), "{stderr}");
    assert!(!stderr.contains(SYMBOL), "{stderr}");
}

#[test]
#[ignore = "runs in a child process"]
fn child_panics_below_main() {
    only_in_child(CHILD_ENV, || {
        run_entry(Box::new([]), || {
            black_box(mora_main(|| panic_without_location(format_args!("boom"))));
            0
        });
    });
}
