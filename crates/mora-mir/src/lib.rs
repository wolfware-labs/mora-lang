//! MIR, lowering from HIR, move and borrow checks, async lowering, monomorphization, ARC passes and constant evaluation (§14.7 to §14.12).

mod codec;
mod dump;
mod eval;
mod lower;
mod types;
mod validate;

#[cfg(test)]
mod tests;

pub use codec::{StdBodies, StdBody};
pub use dump::{write_body, write_body_in, write_const, write_mir};
pub(crate) use eval::ConstKey;
pub use eval::{ConstAggregate, ConstValue, ValueSize, constant_value, diagnostics};
pub use lower::later::{RESULTS, SHARED_OBJECTS, Waiting, waiting};
pub use lower::{mir, mir_dump};
pub use types::{
    AggregateKind, BinOp, Block, BlockId, Body, BorrowMode, Callee, CastKind, Const, ConstRead,
    ConstReadId, LocalDecl, LocalId, LocalSource, LocalTy, Mir, Operand, Place, Projection, Rvalue,
    Statement, StatementKind, Terminator, TerminatorKind, UnOp,
};
pub use validate::{debug_validate, validate};
