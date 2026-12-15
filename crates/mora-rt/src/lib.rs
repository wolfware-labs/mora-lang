//! The hosted runtime layer for Linux, macOS and Windows: process startup, I/O, the reactor and backtraces (§13.1).
// One of the crates allowed to contain `unsafe` code (CONTRIBUTING.md).
#![allow(unsafe_code)]

pub mod args;
mod backtraces;
mod coverage;
mod entry;
pub mod format;
pub mod output;
mod pal;
pub mod panic;
mod stack_overflow;
pub mod string;
// Left out of this crate's unit tests, whose harness has its own `main`.
#[cfg(all(feature = "start", not(test)))]
mod start;

mod symbols;
#[cfg(test)]
mod test_util;

pub use backtraces::BACKTRACE_SETTING;
// The text of the backtrace printer, for the benchmarks.
#[doc(hidden)]
pub use backtraces::backtrace_text;
pub use entry::run_entry;
pub use mora_rt_core::DEBUG;
pub use pal::block_prefix;
// The debug runtime's allocation path, for the benchmarks, which build the
// release runtime.
#[doc(hidden)]
pub use pal::{alloc_recorded, free_recorded, realloc_recorded};
// What the first `run_entry` on a thread reads, for the benchmarks.
#[cfg(unix)]
#[doc(hidden)]
pub use stack_overflow::guard_of_this_thread;
// What the handler reads when the main thread faults on Linux, for the
// benchmarks.
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub use stack_overflow::read_stack_end;
// What the handler does before it calls a handler installed before the
// runtime's, for the benchmarks.
#[cfg(unix)]
#[doc(hidden)]
pub use stack_overflow::enter_handler_of;
pub use symbols::{AbiKind, AbiReturn, Export, exports, jit_symbols};
