use std::io;
use std::path::PathBuf;

use mora_link::Host;
use mora_target::Target;

pub(super) fn development_lib() -> io::Result<PathBuf> {
    let target = Target::host().map_err(io::Error::other)?;
    let host = Host {
        windows: cfg!(windows),
        ..Host::default()
    };
    mora_test_support::dev_toolchain(&target.name, &target.triple, |lib| {
        mora_link::toolchain_files(lib, &target, &host).map_err(|error| error.to_string())
    })
    .map_err(io::Error::other)
}
