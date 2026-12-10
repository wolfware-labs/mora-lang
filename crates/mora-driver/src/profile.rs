//! The project command build profiles (§17.4).

use mora_codegen::{Optimize, Settings};
use mora_pkg::{Manifest, ProfileKeys};
use mora_target::RuntimeBuild;

/// The profile selected by a project command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileName {
    Dev,
    Release,
}

impl ProfileName {
    /// The default settings for this named profile.
    pub const fn defaults(self) -> Profile {
        match self {
            Self::Dev => Profile::dev(),
            Self::Release => Profile::release(),
        }
    }

    /// The name used in the manifest and output path.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
        }
    }
}

/// The settings a project is built with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: ProfileName,
    pub settings: Settings,
    pub runtime: RuntimeBuild,
}

impl Profile {
    pub const fn dev() -> Self {
        Self {
            name: ProfileName::Dev,
            settings: Settings {
                optimize: Optimize::None,
                overflow_checks: true,
            },
            runtime: RuntimeBuild::Debug,
        }
    }

    pub const fn release() -> Self {
        Self {
            name: ProfileName::Release,
            settings: Settings {
                optimize: Optimize::Speed,
                overflow_checks: false,
            },
            runtime: RuntimeBuild::Release,
        }
    }

    /// Applies the manifest settings for this named profile.
    pub fn with_manifest(self, manifest: &Manifest) -> Self {
        self.with(match self.name {
            ProfileName::Dev => &manifest.dev,
            ProfileName::Release => &manifest.release,
        })
    }

    /// Applies the settings the manifest writes for this profile.
    pub fn with(mut self, written: &ProfileKeys) -> Self {
        if let Some(overflow_checks) = written.overflow_checks {
            self.settings.overflow_checks = overflow_checks;
        }
        if let Some(runtime) = written.runtime {
            self.runtime = runtime;
        }
        self
    }
}

#[cfg(test)]
mod tests;
