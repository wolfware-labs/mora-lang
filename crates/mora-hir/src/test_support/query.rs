//! Interned identities for observing which body queries execute in a test database.

use mora_span::{Project, SourceFile};
use salsa::plumbing::AsId;

use crate::BodyOwner;

/// Execution sites a disk build can bypass when it uses checked MIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QueryPhase {
    Infer,
    Waiting,
    LoweredLater,
    Mir,
}

/// One execution site and its actual body inputs, within this database.
#[salsa::interned]
pub struct QueryExecution<'db> {
    pub phase: QueryPhase,
    pub project: Project,
    pub file: SourceFile,
    pub owner: BodyOwner,
}

impl QueryExecution<'_> {
    /// The identity reported by `DidInternValue` for this marker.
    pub fn identity(self) -> salsa::Id {
        self.as_id()
    }
}
