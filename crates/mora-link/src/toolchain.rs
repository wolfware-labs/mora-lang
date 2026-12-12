//! Where the linker and its inputs come from, and the facts of the machine
//! that runs it (§14.14).

use std::path::{Path, PathBuf};

/// An installed toolchain's `lib/` folder (§19.2), and the `xcrun` that
/// finds the macOS linker and SDK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchain {
    /// The folder that holds `ld/`, `sysroot/` and `rt/`.
    pub lib: PathBuf,
    /// The `xcrun` program, started by this path for macOS targets.
    pub xcrun: PathBuf,
}

/// Where macOS installs `xcrun` (§14.14).
const XCRUN: &str = "/usr/bin/xcrun";

impl Toolchain {
    /// The toolchain whose `lib/` folder is `lib`, with the system `xcrun`.
    pub fn at(lib: impl Into<PathBuf>) -> Toolchain {
        Toolchain {
            lib: lib.into(),
            xcrun: PathBuf::from(XCRUN),
        }
    }

    /// The toolchain installed beside an executable in `bin/` (§19.2).
    pub fn beside(executable: &Path) -> Option<Self> {
        Some(Self::at(executable.parent()?.parent()?.join("lib")))
    }

    /// Starts `xcrun` from `path` instead of `/usr/bin/xcrun`.
    pub fn with_xcrun(self, path: impl Into<PathBuf>) -> Toolchain {
        Toolchain {
            xcrun: path.into(),
            ..self
        }
    }
}

/// The facts of the machine the linker runs on that shape its command line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Host {
    /// The macOS SDK, which a macOS target links against; `None` when it was
    /// not looked up.
    pub sdk: Option<MacosSdk>,
    /// Whether the host runs Windows, where programs end in `.exe` and
    /// `lld-link` reads a path that starts with `/` as a file.
    pub windows: bool,
}

/// The macOS SDK `xcrun` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacosSdk {
    /// The SDK's folder (`xcrun --show-sdk-path`).
    pub path: PathBuf,
    /// The SDK's version (`xcrun --show-sdk-version`), such as `15.2`.
    pub version: String,
}
