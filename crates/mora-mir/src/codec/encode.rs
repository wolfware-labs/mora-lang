//! Encoding the checked MIR and milestone records.

use mora_hir::{CodecError, Encoder, ItemKind, StdIds, Ty, write_primitive};
use mora_span::FileId;

use super::MAX_WAITING_WHAT;
use super::validate::{Owner, Shape};
use crate::eval::Evaluated;
use crate::lower::later::Later;
use crate::{
    AggregateKind, BinOp, Block, BlockId, Body, BorrowMode, Callee, CastKind, Const, ConstValue,
    LocalDecl, LocalId, LocalTy, Mir, Operand, Place, Projection, Rvalue, Statement, StatementKind,
    Terminator, TerminatorKind, UnOp, Waiting,
};

pub(super) fn waiting(
    ids: &StdIds<'_>,
    out: &mut Encoder,
    file: FileId,
    wait: &Waiting,
) -> Result<(), CodecError> {
    if wait.span.file != file {
        return Err(CodecError::Invalid);
    }
    later(
        out,
        &Later {
            what: wait.what.clone(),
            milestone: wait.milestone,
        },
    )?;
    ids.write_span(out, wait.span)
}

fn later(out: &mut Encoder, wait: &Later) -> Result<(), CodecError> {
    if wait.what.is_empty() || wait.what.len() > MAX_WAITING_WHAT {
        return Err(CodecError::Invalid);
    }
    out.text(&wait.what)?;
    out.byte(wait.milestone.phase)?;
    out.byte(wait.milestone.number)
}

pub(super) fn constant(
    ids: &StdIds<'_>,
    out: &mut Encoder,
    ty_of_key: impl FnOnce() -> Option<Ty>,
    evaluated: Option<&Evaluated>,
) -> Result<(), CodecError> {
    match evaluated {
        Some(Evaluated::Later(wait)) => {
            out.byte(0)?;
            later(out, wait)
        }
        Some(Evaluated::Value(part)) => {
            let ty = ty_of_key().ok_or(CodecError::Invalid)?;
            if !part.has_shape(ids.db(), &ty) {
                return Err(CodecError::Invalid);
            }
            out.byte(1)?;
            value(ids, out, part)
        }
        None | Some(Evaluated::Failed(_)) => Err(CodecError::Invalid),
    }
}

pub(super) fn value(
    ids: &StdIds<'_>,
    out: &mut Encoder,
    part: &ConstValue,
) -> Result<(), CodecError> {
    match part {
        ConstValue::Scalar(scalar) => {
            out.byte(0)?;
            write_const(out, scalar)
        }
        ConstValue::Aggregate(aggregate) => {
            match aggregate.kind() {
                AggregateKind::Tuple => out.byte(1)?,
                AggregateKind::Struct(item) => {
                    out.byte(2)?;
                    ids.write_type(out, &Ty::Struct(item))?;
                }
            }
            out.sequence(aggregate.parts(), |out, part| value(ids, out, part))
        }
    }
}

pub(super) fn mir(
    owner: &Owner<'_>,
    shapes: &[Shape<'_>],
    out: &mut Encoder,
    mir: &Mir,
) -> Result<(), CodecError> {
    out.count::<Body>(mir.bodies.len())?;
    for (body, shape) in mir.bodies.iter().zip(shapes) {
        out.optional(shape.local, |out, (local, parent)| {
            StdIds::write_local(out, owner.hir, local)?;
            out.optional(parent, Encoder::index)
        })?;
        out.text(&body.name)?;
        out.index(body.params)?;
        owner.ids.write_span(out, body.span)?;
        out.sequence(&body.locals, |out, local| write_local(owner, out, local))?;
        out.sequence(&body.blocks, |out, block| {
            write_block(owner.ids, out, block)
        })?;
    }
    Ok(())
}

fn write_local(owner: &Owner<'_>, out: &mut Encoder, local: &LocalDecl) -> Result<(), CodecError> {
    match &local.ty {
        LocalTy::Value(ty) => {
            out.byte(0)?;
            owner.ids.write_type(out, ty)?;
        }
        LocalTy::Borrow(mode, ty) => {
            out.byte(1)?;
            borrow_mode(out, *mode)?;
            owner.ids.write_type(out, ty)?;
        }
    }
    out.boolean(local.mutable)?;
    out.optional(local.source.as_ref(), |out, source| {
        out.text(&source.name)?;
        out.optional(source.hir, |out, local| {
            StdIds::write_local(out, owner.hir, local)
        })
    })
}

fn write_block(ids: &StdIds<'_>, out: &mut Encoder, block: &Block) -> Result<(), CodecError> {
    out.sequence(&block.statements, |out, statement| {
        write_statement(ids, out, statement)
    })?;
    write_terminator(ids, out, &block.terminator)
}

fn write_statement(
    ids: &StdIds<'_>,
    out: &mut Encoder,
    statement: &Statement,
) -> Result<(), CodecError> {
    ids.write_span(out, statement.span)?;
    match &statement.kind {
        StatementKind::Assign(place, value) => {
            out.byte(0)?;
            write_place(out, place)?;
            write_rvalue(ids, out, value)
        }
        StatementKind::StorageLive(local) => {
            out.byte(1)?;
            local_id(out, *local)
        }
        StatementKind::StorageDead(local) => {
            out.byte(2)?;
            local_id(out, *local)
        }
        StatementKind::Nop => out.byte(3),
    }
}

fn write_terminator(
    ids: &StdIds<'_>,
    out: &mut Encoder,
    term: &Terminator,
) -> Result<(), CodecError> {
    ids.write_span(out, term.span)?;
    match &term.kind {
        TerminatorKind::Goto(block) => {
            out.byte(0)?;
            block_id(out, *block)
        }
        TerminatorKind::Switch {
            discr,
            targets,
            otherwise,
        } => {
            out.byte(1)?;
            write_operand(ids, out, discr)?;
            out.sequence(targets, |out, (constant, block)| {
                write_const(out, constant)?;
                block_id(out, *block)
            })?;
            block_id(out, *otherwise)
        }
        TerminatorKind::Return => out.byte(2),
        TerminatorKind::Call {
            callee,
            args,
            dest,
            next,
        } => {
            out.byte(3)?;
            write_callee(ids, out, callee)?;
            out.sequence(args, |out, operand| write_operand(ids, out, operand))?;
            out.optional(dest.as_ref(), write_place)?;
            out.optional(*next, block_id)
        }
        TerminatorKind::Unreachable => out.byte(4),
    }
}

fn write_rvalue(ids: &StdIds<'_>, out: &mut Encoder, value: &Rvalue) -> Result<(), CodecError> {
    match value {
        Rvalue::Use(operand) => {
            out.byte(0)?;
            write_operand(ids, out, operand)
        }
        Rvalue::Borrow(mode, place) => {
            out.byte(1)?;
            borrow_mode(out, *mode)?;
            write_place(out, place)
        }
        Rvalue::Binary(op, lhs, rhs) => {
            out.byte(2)?;
            bin_op(out, *op)?;
            write_operand(ids, out, lhs)?;
            write_operand(ids, out, rhs)
        }
        Rvalue::Unary(op, operand) => {
            out.byte(3)?;
            un_op(out, *op)?;
            write_operand(ids, out, operand)
        }
        Rvalue::Cast(kind, operand, ty) => {
            out.byte(4)?;
            cast_kind(out, *kind)?;
            write_operand(ids, out, operand)?;
            ids.write_type(out, ty)
        }
        Rvalue::Aggregate(kind, values) => {
            out.byte(5)?;
            match kind {
                AggregateKind::Struct(item) => {
                    out.byte(0)?;
                    if ids.item_kind(*item)? != ItemKind::Struct {
                        return Err(CodecError::Invalid);
                    }
                    ids.write_item(out, *item)?;
                }
                AggregateKind::Tuple => out.byte(1)?,
            }
            out.sequence(values, |out, operand| write_operand(ids, out, operand))
        }
        Rvalue::Concat(values) => {
            out.byte(6)?;
            out.sequence(values, |out, operand| write_operand(ids, out, operand))
        }
    }
}

fn write_operand(ids: &StdIds<'_>, out: &mut Encoder, value: &Operand) -> Result<(), CodecError> {
    match value {
        Operand::Copy(place) => {
            out.byte(0)?;
            write_place(out, place)
        }
        Operand::Move(place) => {
            out.byte(1)?;
            write_place(out, place)
        }
        Operand::Const(constant) => {
            out.byte(2)?;
            write_const(out, constant)
        }
        Operand::ConstRead(read) => {
            if read.project != ids.project()
                || !crate::validate::program_read_allowed(ids.db(), read)
            {
                return Err(CodecError::Invalid);
            }
            out.byte(3)?;
            out.boolean(matches!(read.key, crate::ConstKey::Default { .. }))?;
            let file = read.key.file();
            ids.write_file(out, file)?;
            let owner = read.key.owner(ids.db());
            StdIds::write_owner(out, owner)?;
            if let crate::ConstKey::Default { default, .. } = read.key {
                StdIds::write_expr(out, mora_hir::body(ids.db(), file, owner), default)?;
            }
            ids.write_type(out, &read.ty)
        }
    }
}

fn write_const(out: &mut Encoder, constant: &Const) -> Result<(), CodecError> {
    match constant {
        Const::Int(value, primitive) => {
            out.byte(0)?;
            out.i128(*value)?;
            write_primitive(out, *primitive)
        }
        Const::Real(bits, primitive) => {
            out.byte(1)?;
            out.u64(*bits)?;
            write_primitive(out, *primitive)
        }
        Const::Bool(value) => {
            out.byte(2)?;
            out.boolean(*value)
        }
        Const::Char(value) => {
            out.byte(3)?;
            out.u32(u32::from(*value))
        }
        Const::String(value) => {
            out.byte(4)?;
            out.text(value)
        }
        Const::Unit => out.byte(5),
    }
}

fn write_place(out: &mut Encoder, place: &Place) -> Result<(), CodecError> {
    local_id(out, place.local)?;
    out.sequence(&place.projections, |out, projection| match projection {
        Projection::Field(field) => {
            out.byte(0)?;
            out.u32(*field)
        }
        Projection::Deref => out.byte(1),
    })
}

fn write_callee(ids: &StdIds<'_>, out: &mut Encoder, callee: &Callee) -> Result<(), CodecError> {
    match callee {
        Callee::Item(item) => {
            out.byte(0)?;
            if ids.item_kind(*item)? != ItemKind::Function {
                return Err(CodecError::Invalid);
            }
            ids.write_item(out, *item)
        }
        Callee::Local(local) => {
            out.byte(1)?;
            out.index(*local)
        }
        Callee::Initializer(item, field) => {
            out.byte(2)?;
            if ids.item_kind(*item)? != ItemKind::Struct {
                return Err(CodecError::Invalid);
            }
            ids.write_item(out, *item)?;
            out.u32(*field)
        }
        Callee::Extension(member) => {
            out.byte(3)?;
            ids.write_extension(out, *member)
        }
    }
}

fn local_id(out: &mut Encoder, local: LocalId) -> Result<(), CodecError> {
    out.u32(local.0)
}

fn block_id(out: &mut Encoder, block: BlockId) -> Result<(), CodecError> {
    out.u32(block.0)
}

fn borrow_mode(out: &mut Encoder, mode: BorrowMode) -> Result<(), CodecError> {
    out.byte(match mode {
        BorrowMode::In => 0,
        BorrowMode::Ref => 1,
    })
}

fn cast_kind(out: &mut Encoder, kind: CastKind) -> Result<(), CodecError> {
    out.byte(match kind {
        CastKind::Implicit => 0,
        CastKind::Numeric => 1,
    })
}

fn un_op(out: &mut Encoder, op: UnOp) -> Result<(), CodecError> {
    out.byte(match op {
        UnOp::Neg => 0,
        UnOp::Not => 1,
        UnOp::BitNot => 2,
    })
}

fn bin_op(out: &mut Encoder, op: BinOp) -> Result<(), CodecError> {
    out.byte(match op {
        BinOp::Add => 0,
        BinOp::Sub => 1,
        BinOp::Mul => 2,
        BinOp::Div => 3,
        BinOp::Rem => 4,
        BinOp::WrappingAdd => 5,
        BinOp::WrappingSub => 6,
        BinOp::WrappingMul => 7,
        BinOp::Shl => 8,
        BinOp::Shr => 9,
        BinOp::UShr => 10,
        BinOp::BitAnd => 11,
        BinOp::BitOr => 12,
        BinOp::BitXor => 13,
        BinOp::Eq => 14,
        BinOp::Ne => 15,
        BinOp::Lt => 16,
        BinOp::Le => 17,
        BinOp::Gt => 18,
        BinOp::Ge => 19,
    })
}
