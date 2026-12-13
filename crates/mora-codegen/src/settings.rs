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
    /// Whether to write the DWARF line tables and compile unit of §13.7:
    /// `debug-info` `lines` or `full` (§17.4). Unwind tables do not depend
    /// on it.
    pub line_tables: bool,
}
