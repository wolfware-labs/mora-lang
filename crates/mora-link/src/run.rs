//! Running the linker (§14.14).

use std::fmt;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

use mora_target::{LinkerFlavor, Target};

use crate::command::{self, LinkJob};
use crate::error::LinkError;
use crate::toolchain::{Host, MacosSdk, Toolchain};

/// The environment variables a linker would take part of its work from:
/// `lld-link` reads options from `LINK` and `_LINK_`, and library folders
/// from `LIB` (which `-lldmingw` already ignores), and `ld.lld` and
/// `lld-link` write an archive of the link's inputs to the path in
/// `LLD_REPRODUCE` (§14.14). The linker runs without them.
const LINKER_VARIABLES: [&str; 4] = ["LINK", "_LINK_", "LIB", "LLD_REPRODUCE"];

/// Links `job` with `toolchain`: reads the facts of this machine (the macOS
/// SDK, from `xcrun`, for a macOS target), checks that the linker and every
/// file its line names is a file, and runs it in the linker's own folder with
/// each argument passed whole, through no shell and no response file, and
/// without the environment variables it would read options, library
/// folders or an archive path from (`LINK`, `_LINK_`, `LIB`,
/// `LLD_REPRODUCE`).
///
/// # Errors
///
/// Every [`LinkError`]: a missing tool or input, a line
/// [`command()`](crate::command()) refuses, the toolchain's own linker
/// not executable or stopped by its loader for a library (a
/// [`LinkError::ToolMissing`] that asks for a reinstall), or the linker's
/// own failure with what it wrote to its standard error.
pub fn link(toolchain: &Toolchain, job: &LinkJob<'_>) -> Result<(), LinkError> {
    let host = host(toolchain, job.target)?;
    let plan = command::plan(toolchain, job, &host)?;
    let program = &plan.command.program;
    if !program.is_file() {
        return Err(plan.missing_tool);
    }
    // A folder where a file belongs is as good as none.
    if let Some(missing) = plan.inputs.iter().find(|input| !input.is_file()) {
        // The toolchain's own files are its to hold; the objects are the
        // project's.
        return Err(if missing.starts_with(&plan.lib) {
            LinkError::ToolchainFileMissing {
                lib: plan.lib.clone(),
                path: missing.clone(),
            }
        } else {
            LinkError::FileMissing(missing.clone())
        });
    }
    // The linker runs in its own folder, so that Windows, which looks for
    // a program's DLLs in the working folder too, never loads one from the
    // project folder; every path on the line is absolute.
    let path = command::absolute(program)?;
    let mut command = Command::new(&path);
    if let Some(folder) = path.parent() {
        command.current_dir(folder);
    }
    for name in LINKER_VARIABLES {
        command.env_remove(name);
    }
    // The toolchain's own linker cannot be executed, or its loader stops
    // it, only when the toolchain lacks a file: the program's, or a
    // library's.
    let broken = |cause: &str| {
        plan.bundled
            .map(|tool| LinkError::broken_linker(&plan.lib, tool, program.clone(), cause))
    };
    let output = match command
        .args(&plan.command.args)
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) => output,
        Err(source) => {
            let incomplete = cannot_execute(&source)
                .then(|| broken(&source.to_string()))
                .flatten();
            return Err(incomplete.unwrap_or(LinkError::Io {
                path: program.clone(),
                source,
            }));
        }
    };
    if output.status.success() {
        return write_debug_bundle(toolchain, job);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if loader_failed(output.status.code(), &stderr)
        && let Some(err) = broken(&loader_cause(&stderr, output.status))
    {
        return Err(err);
    }
    Err(LinkError::LinkerFailed {
        program: program.clone(),
        status: output.status,
        stderr: stderr.into_owned(),
    })
}

/// Runs `dsymutil` on the linked executable when the job asks for a debug
/// bundle, with the environment of the linker.
fn write_debug_bundle(toolchain: &Toolchain, job: &LinkJob<'_>) -> Result<(), LinkError> {
    let Some(line) = command::dsymutil(toolchain, job)? else {
        return Ok(());
    };
    let mut command = Command::new(&line.program);
    for name in LINKER_VARIABLES {
        command.env_remove(name);
    }
    let output = command
        .args(&line.args)
        .stdin(Stdio::null())
        .output()
        .map_err(|source| LinkError::Io {
            path: line.program.clone(),
            source,
        })?;
    if output.status.success() {
        return Ok(());
    }
    Err(LinkError::LinkerFailed {
        program: line.program,
        status: output.status,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// The error a program that exists cannot be executed with, besides
/// `NotFound` (Linux, for a missing interpreter) and `PermissionDenied`:
/// `ENOEXEC` on Unix, `ERROR_BAD_EXE_FORMAT` on Windows.
#[cfg(not(windows))]
const NOT_A_PROGRAM: i32 = 8;
#[cfg(windows)]
const NOT_A_PROGRAM: i32 = 193;

/// Whether starting a program failed with `err` because the file cannot be
/// executed, rather than for a passing reason such as a line too long or
/// too little memory.
fn cannot_execute(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
    ) || err.raw_os_error() == Some(NOT_A_PROGRAM)
}

/// The exit codes of a process Windows' loader stopped before it ran, for
/// a DLL it imports: `STATUS_DLL_NOT_FOUND` (none found),
/// `STATUS_ENTRYPOINT_NOT_FOUND` (an older DLL of the same name, found
/// first, lacks a function) and `STATUS_INVALID_IMAGE_FORMAT` (a DLL built
/// for another architecture).
const LOADER_STATUSES: [u32; 3] = [0xC000_0135, 0xC000_0139, 0xC000_007B];

/// Whether a program that exited with `code` and wrote `stderr` was
/// stopped by the loader before it ran, for a library it loads: on Linux,
/// exit 127 with the loader's message; on Windows, one of
/// [`LOADER_STATUSES`].
fn loader_failed(code: Option<i32>, stderr: &str) -> bool {
    match code {
        Some(127) => stderr.contains("error while loading shared libraries"),
        Some(code) => LOADER_STATUSES.contains(&code.cast_unsigned()),
        None => false,
    }
}

/// Why the loader stopped a program, for its error: what the loader wrote
/// to its standard error, `stderr`, or, when it wrote nothing, as Windows'
/// loader does, how the program ended, `status`.
fn loader_cause(stderr: &str, status: impl fmt::Display) -> String {
    match stderr.trim() {
        "" => status.to_string(),
        stderr => stderr.to_owned(),
    }
}

/// The facts of this machine that a link of `target` needs.
fn host(toolchain: &Toolchain, target: &Target) -> Result<Host, LinkError> {
    let sdk = match target.linker.flavor {
        LinkerFlavor::Ld64 => Some(MacosSdk {
            path: xcrun(&toolchain.xcrun, "--show-sdk-path")?.into(),
            version: xcrun(&toolchain.xcrun, "--show-sdk-version")?,
        }),
        LinkerFlavor::LdLld | LinkerFlavor::LldLink | LinkerFlavor::WasmLd => None,
    };
    Ok(Host {
        sdk,
        windows: cfg!(windows),
    })
}

/// The line `xcrun` prints for `query`; a missing `xcrun`, a failing one or
/// an empty answer means the developer tools are not installed.
fn xcrun(path: &Path, query: &str) -> Result<String, LinkError> {
    let output = Command::new(path)
        .arg(query)
        .stdin(Stdio::null())
        .output()
        .map_err(|_| LinkError::no_developer_tools(path))?;
    let answer = String::from_utf8(output.stdout).unwrap_or_default();
    let answer = answer.trim();
    if !output.status.success() || answer.is_empty() {
        return Err(LinkError::no_developer_tools(path));
    }
    Ok(answer.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loader_signatures_are_told_from_a_linker_failure() {
        let linux = "ld.lld: error while loading shared libraries: libLLVM.so.23: \
                     cannot open shared object file: No such file or directory\n";
        assert!(loader_failed(Some(127), linux));
        assert!(!loader_failed(Some(127), "undefined symbol: x\n"));
        assert!(!loader_failed(Some(1), linux));
        // `ExitStatus::code` gives the NTSTATUS as an `i32`.
        assert!(loader_failed(Some(0xC000_0135_u32.cast_signed()), ""));
        // An older DLL of the same name, found first, lacks an entry point.
        assert!(loader_failed(Some(0xC000_0139_u32.cast_signed()), ""));
        // A DLL built for another architecture.
        assert!(loader_failed(Some(0xC000_007B_u32.cast_signed()), ""));
        assert!(!loader_failed(Some(0xC000_0005_u32.cast_signed()), ""));
        assert!(!loader_failed(None, linux));
    }

    /// `E2BIG`, `EAGAIN` and `ENOMEM` on Linux and macOS; on Windows,
    /// `ERROR_FILENAME_EXCED_RANGE` and `ERROR_NOT_ENOUGH_MEMORY`.
    #[cfg(target_os = "linux")]
    const PASSING: [i32; 3] = [7, 11, 12];
    #[cfg(target_os = "macos")]
    const PASSING: [i32; 3] = [7, 35, 12];
    #[cfg(windows)]
    const PASSING: [i32; 2] = [206, 8];

    #[test]
    fn only_a_file_that_cannot_be_executed_breaks_the_toolchain() {
        for kind in [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied] {
            assert!(cannot_execute(&io::Error::from(kind)), "{kind:?}");
        }
        // `ENOEXEC` on Unix, `ERROR_BAD_EXE_FORMAT` on Windows.
        let not_a_program = if cfg!(windows) { 193 } else { 8 };
        assert!(cannot_execute(&io::Error::from_raw_os_error(not_a_program)));
        for code in PASSING {
            assert!(
                !cannot_execute(&io::Error::from_raw_os_error(code)),
                "{code}"
            );
        }
        assert!(!cannot_execute(&io::Error::from(
            io::ErrorKind::OutOfMemory
        )));
    }

    #[test]
    fn the_loader_s_message_is_the_cause_and_its_silence_the_status() {
        let status = "exit code: 0xc0000135";
        assert_eq!(
            loader_cause("ld.lld: error while loading shared libraries\n", status),
            "ld.lld: error while loading shared libraries"
        );
        // Windows' loader writes nothing.
        assert_eq!(loader_cause(" \r\n", status), status);
    }
}
