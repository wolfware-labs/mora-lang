//! The `tests/run` suite: `cargo test -p mora-testkit --test run -- [filter...]`.
//!
//! Every case runs through the JIT and through an executable built ahead of
//! time with the development toolchain, which `cargo xtask sysroot` and
//! `cargo xtask runtime` install; without it the suite fails at once. The
//! JIT runs each profile's programs in a runner with that profile's
//! runtime, and the suite builds the debug one first ([`Runners::build`]).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use mora_testkit::harness::{Options, run_suite};
use mora_testkit::{Aot, FrontEnd, Runners};

fn main() -> ExitCode {
    let options = Options::parse(std::env::args().skip(1));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let aot = match Aot::dev(Path::new(env!("CARGO_TARGET_TMPDIR")).join("run")) {
        Ok(aot) => aot,
        Err(problem) => {
            eprintln!("run: {problem}");
            return ExitCode::FAILURE;
        }
    };
    let runners = match Runners::build(
        PathBuf::from(env!("CARGO_BIN_EXE_jit-runner")),
        &Path::new(env!("CARGO_TARGET_TMPDIR")).join(".."),
    ) {
        Ok(runners) => runners,
        Err(problem) => {
            eprintln!("run: {problem}");
            return ExitCode::FAILURE;
        }
    };
    let compiler = FrontEnd::with_runners(runners).with_aot(aot);
    match run_suite(&compiler, &root, "tests/run", &options) {
        Ok(report) => report.finish("run"),
        Err(error) => {
            eprintln!("cannot read tests/run: {error}");
            ExitCode::FAILURE
        }
    }
}
