//! Explicit backend optimization and overflow settings (§17.4).

/// How much the generated code is optimized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Optimize {
    None,
    Speed,
}

/// Settings used when generating an object or JIT code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub optimize: Optimize,
    pub overflow_checks: bool,
}
