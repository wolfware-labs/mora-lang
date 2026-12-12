use std::io;
use std::path::{Path, PathBuf};

use mora_link::Host;
use mora_target::Target;

pub(super) fn development_lib(at: Option<&Path>) -> io::Result<PathBuf> {
    let target = Target::host().map_err(io::Error::other)?;
    let host = Host {
        windows: cfg!(windows),
        ..Host::default()
    };
    let files = |lib: &Path| {
        mora_link::toolchain_files(lib, &target, &host).map_err(|error| error.to_string())
    };
    match at {
        Some(lib) => mora_test_support::toolchain_at(lib, &target.name, &target.triple, files),
        None => mora_test_support::dev_toolchain(&target.name, &target.triple, files),
    }
    .map_err(io::Error::other)
}
