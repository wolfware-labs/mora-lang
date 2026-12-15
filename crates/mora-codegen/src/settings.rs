//! Explicit backend optimization and overflow settings (§17.4).

/// How much the generated code is optimized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Optimize {
    /// No optimization: the debug profile.
    None,
    /// Cranelift's speed optimization: the release profile.
    Speed,
}

/// Settings used when generating an object or JIT code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// How far Cranelift optimizes the code.
    pub optimize: Optimize,
    /// Whether integer arithmetic that overflows panics instead of wrapping.
    pub overflow_checks: bool,
    /// Whether to write the DWARF line tables and compile unit of §13.7:
    /// `debug-info` `lines` or `full` (§17.4). Unwind tables do not depend
    /// on it.
    pub line_tables: bool,
}
