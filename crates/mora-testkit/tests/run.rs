//! The `tests/run` suite: `cargo test -p mora-testkit --test run -- [filter...]`.
//!
//! On the host each case runs through the JIT and through an executable built ahead of
//! time with the development toolchain, which `cargo xtask sysroot` and
//! `cargo xtask runtime` install; without it the suite fails at once. The
//! JIT selects the runner using each program's runtime. The suite builds
//! the debug runner first ([`Runners::build`]).
//!
//! With `MORA_RUN_TARGET` and `MORA_RUN_EMULATOR` set, the suite runs only
//! the ahead-of-time builds, in both profiles, under the named emulator.
//! `MORA_RUN_TARGET` names a pinned guest. `cargo xtask sysroot --guest <name>`
//! rejects unpinned names and lists the guests it pins.
//! A guest run must run at least one case.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use mora_testkit::harness::{Options, run_suite};
use mora_testkit::{Aot, FrontEnd, Guest, Runners};

fn run() -> Result<ExitCode, String> {
    let options = Options::parse(std::env::args().skip(1));
    let root = mora_test_support::repo_root();
    let guest = Guest::from_values(
        std::env::var_os(Guest::TARGET),
        std::env::var_os(Guest::EMULATOR),
    )?;
    let require_cases = guest.is_some();
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let dir = tmp.join("run");
    let compiler = if let Some(guest) = guest {
        FrontEnd::new().with_aot(Aot::guest(guest, dir)?)
    } else {
        let aot = Aot::dev(dir)?;
        let runners = Runners::build(
            PathBuf::from(env!("CARGO_BIN_EXE_jit-runner")),
            &tmp.join(".."),
        )?;
        FrontEnd::with_runners(runners).with_aot(aot)
    };
    let mut report = run_suite(&compiler, root, "tests/run", &options)
        .map_err(|error| format!("cannot read tests/run: {error}"))?;
    if require_cases {
        report.require_cases("tests/run");
    }
    Ok(report.finish("run"))
}

fn main() -> ExitCode {
    run().unwrap_or_else(|problem| {
        eprintln!("run: {problem}");
        ExitCode::FAILURE
    })
}
