//! Running the linker (§14.14).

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
/// file its line names exist, and runs it with each argument passed whole,
/// through no shell and no response file, and without the environment
/// variables it would read options, library folders or an archive path
/// from (`LINK`, `_LINK_`, `LIB`, `LLD_REPRODUCE`).
///
/// # Errors
///
/// Every [`LinkError`]: a missing tool or input, a line
/// [`command()`](crate::command()) refuses, or the linker's own failure with
/// what it wrote to its standard error.
pub fn link(toolchain: &Toolchain, job: &LinkJob<'_>) -> Result<(), LinkError> {
    let host = host(toolchain, job.target)?;
    let plan = command::plan(toolchain, job, &host)?;
    let program = &plan.command.program;
    if !program.is_file() {
        return Err(plan.missing_tool);
    }
    if let Some(missing) = plan.inputs.iter().find(|input| !input.exists()) {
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
    let mut command = Command::new(program);
    for name in LINKER_VARIABLES {
        command.env_remove(name);
    }
    let output = command
        .args(&plan.command.args)
        .stdin(Stdio::null())
        .output()
        .map_err(|source| LinkError::Io {
            path: program.clone(),
            source,
        })?;
    if output.status.success() {
        return Ok(());
    }
    Err(LinkError::LinkerFailed {
        program: program.clone(),
        status: output.status,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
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
