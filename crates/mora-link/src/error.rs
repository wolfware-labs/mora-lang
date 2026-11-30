//! Why a link failed (§14.14). Each reason prints as one plain `error:`
//! line, with no diagnostic code (§17.1).

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

/// Why an executable could not be linked.
#[derive(Debug)]
pub enum LinkError {
    /// A program the link needs is missing or does not work.
    ToolMissing {
        /// The program's name.
        tool: String,
        /// Where it was looked for.
        path: PathBuf,
        /// What to do about it.
        fix: String,
    },
    /// A file of the project, an object, that the linker would read is not a
    /// file: it does not exist, or a folder stands in its place.
    FileMissing(PathBuf),
    /// A file the toolchain holds, which the linker would read, is not a
    /// file (it does not exist, or a folder stands in its place): the
    /// toolchain is incomplete.
    ToolchainFileMissing {
        /// The toolchain's `lib/` folder.
        lib: PathBuf,
        /// The missing file, under `lib`.
        path: PathBuf,
    },
    /// A line of a [`LIBS_FILE`](mora_target::LIBS_FILE) holds something other
    /// than `-l<name>` libraries.
    LibsLine {
        /// The file.
        path: PathBuf,
        /// The line.
        line: String,
    },
    /// `lld-link` on a host other than Windows would read this path as an
    /// option, since its first component holds a `:`.
    AmbiguousPath(PathBuf),
    /// `ld.lld` and `lld-link` cannot write the executable to this path,
    /// since it holds `%`: they replace each `%` of the output path when
    /// they name the file they write first.
    PercentInOutput(PathBuf),
    /// The target needs something the linker driver does not do yet.
    Unsupported(String),
    /// The linker ran and failed.
    LinkerFailed {
        /// The program run.
        program: PathBuf,
        /// How it ended.
        status: ExitStatus,
        /// What it wrote to its standard error.
        stderr: String,
    },
    /// A file or a program could not be read, resolved or started.
    Io {
        /// The file or the program.
        path: PathBuf,
        /// The I/O error.
        source: io::Error,
    },
}

impl LinkError {
    /// The macOS developer tools, which `xcrun` at `xcrun` belongs to, are
    /// missing.
    pub(crate) fn no_developer_tools(xcrun: &Path) -> LinkError {
        LinkError::ToolMissing {
            tool: "xcrun".to_owned(),
            path: xcrun.to_owned(),
            fix: "the macOS developer tools are missing; install them with \
                  `xcode-select --install`"
                .to_owned(),
        }
    }

    /// The toolchain at `lib` lacks its linker `tool`, expected at `path`.
    pub(crate) fn no_linker(lib: &Path, tool: &str, path: PathBuf) -> LinkError {
        LinkError::ToolMissing {
            tool: tool.to_owned(),
            path,
            fix: reinstall(lib),
        }
    }

    /// The toolchain at `lib` holds its linker `tool` at `path`, but the
    /// linker cannot run, for `cause`: a library it loads is missing, or the
    /// file is no program.
    pub(crate) fn broken_linker(lib: &Path, tool: &str, path: PathBuf, cause: &str) -> LinkError {
        LinkError::ToolMissing {
            tool: tool.to_owned(),
            path,
            fix: format!(
                "the toolchain at {} is incomplete ({cause}); reinstall the toolchain",
                lib.display()
            ),
        }
    }
}

/// What to do about a toolchain at `lib` that lacks one of its files.
fn reinstall(lib: &Path) -> String {
    format!(
        "the toolchain at {} lacks this file; reinstall the toolchain",
        lib.display()
    )
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkError::ToolMissing { tool, path, fix } => {
                write!(f, "cannot run {tool} at {}: {fix}", path.display())
            }
            LinkError::FileMissing(path) => {
                write!(f, "the linker input {} is not a file", path.display())
            }
            LinkError::ToolchainFileMissing { lib, path } => write!(
                f,
                "the linker input {} is not a file: {}",
                path.display(),
                reinstall(lib)
            ),
            LinkError::LibsLine { path, line } => write!(
                f,
                "{}: `{line}` is not a line of `-l<name>` libraries",
                path.display()
            ),
            LinkError::AmbiguousPath(path) => write!(
                f,
                "lld-link would read {} as an option, since its first component holds `:`; \
                 use a folder whose path does not start with such a name",
                path.display()
            ),
            LinkError::PercentInOutput(path) => write!(
                f,
                "the linker cannot write to {}, since its path holds `%`; \
                 use a folder whose path holds no `%`",
                path.display()
            ),
            LinkError::Unsupported(what) => write!(f, "{what} is not supported yet"),
            LinkError::LinkerFailed {
                program,
                status,
                stderr,
            } => {
                write!(f, "{} failed ({status})", program.display())?;
                let stderr = stderr.trim_end();
                if !stderr.is_empty() {
                    write!(f, ":\n{stderr}")?;
                }
                Ok(())
            }
            LinkError::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for LinkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LinkError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
