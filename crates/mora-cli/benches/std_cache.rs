//! Matched fresh-process builds with explicit standard library cache fixtures.

#![allow(clippy::unwrap_used)]

#[cfg(unix)]
#[path = "../tests/support/mod.rs"]
mod support;

#[cfg(unix)]
mod fixture;

#[cfg(unix)]
fn main() {
    fixture::main();
}

#[cfg(not(unix))]
fn main() {
    use std::io::{self, Write};

    let _ = writeln!(
        io::stderr(),
        "standard library cache publication is unavailable on this platform"
    );
}
