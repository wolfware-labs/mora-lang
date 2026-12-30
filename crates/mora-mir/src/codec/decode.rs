//! Decoding from the checked standard library payload.

use std::sync::Arc;

use mora_hir::{
    CodecError, Decoder, ItemKind, Milestone, StdIds, Ty, instance_fields, read_primitive,
};
use mora_span::FileId;

use super::MAX_WAITING_WHAT;
use super::validate::{Owner, Shape};
use crate::eval::{Evaluated, MAX_VALUE_DEPTH};
use crate::lower::later::Later;
use crate::{
    AggregateKind, BinOp, Block, BlockId, Body, BorrowMode, Callee, CastKind, Const,
    ConstAggregate, ConstValue, LocalDecl, LocalId, LocalSource, LocalTy, Mir, Operand, Place,
    Projection, Rvalue, Statement, StatementKind, Terminator, TerminatorKind, UnOp, Waiting,
};

pub(super) fn waiting(
    ids: &StdIds<'_>,
    input: &mut Decoder<'_>,
    file: FileId,
) -> Result<Waiting, CodecError> {
    let Later { what, milestone } = later(input)?;
    let span = ids.read_span(input)?;
    if span.file != file {
        return Err(CodecError::Invalid);
    }
    Ok(Waiting {
        what,
        milestone,
        span,
    })
}

fn later(input: &mut Decoder<'_>) -> Result<Later, CodecError> {
    let what = input.text()?;
    if what.is_empty() || what.len() > MAX_WAITING_WHAT {
        return Err(CodecError::Invalid);
    }
    Ok(Later {
        what: what.to_owned(),
        milestone: Milestone::new(input.byte()?, input.byte()?),
    })
}

pub(super) fn constant(
    ids: &StdIds<'_>,
    input: &mut Decoder<'_>,
    ty_of_key: impl FnOnce() -> Option<Ty>,
) -> Result<Evaluated, CodecError> {
    match input.byte()? {
        0 => later(input).map(Evaluated::Later),
        1 => {
            let ty = ty_of_key().ok_or(CodecError::Invalid)?;
            value(ids, input, &ty, MAX_VALUE_DEPTH).map(Evaluated::Value)
        }
        _ => Err(CodecError::Invalid),
    }
}

/// Decodes a constant with at most `levels` more layers of tuples or structs.
pub(super) fn value(
    ids: &StdIds<'_>,
    input: &mut Decoder<'_>,
    ty: &Ty,
    levels: u32,
) -> Result<ConstValue, CodecError> {
    let tag = input.byte()?;
    if tag == 0 {
        let scalar = read_const(input)?;
        let valid = match scalar {
            Const::Int(n, primitive) => primitive
                .integer_range()
                .is_some_and(|(min, max)| (min..=max).contains(&n)),
            Const::Real(_, primitive) => primitive.is_floating_point(),
            _ => true,
        };
        if !valid || scalar.ty() != *ty {
            return Err(CodecError::Invalid);
        }
        return ConstValue::scalar(scalar).map_err(|_| CodecError::Invalid);
    }
    let Some(inner) = levels.checked_sub(1) else {
        return Err(CodecError::Invalid);
    };
    let mut parts = Vec::new();
    let kind = match (tag, ty) {
        (1, Ty::Tuple(elements)) if !elements.is_empty() => {
            if input.count::<ConstValue>(2)? != elements.len() {
                return Err(CodecError::Invalid);
            }
            for element in elements.iter() {
                parts.push(value(ids, input, &element.ty, inner)?);
            }
            AggregateKind::Tuple
        }
        (2, Ty::Struct(item)) => {
            if ids.read_type(input)? != *ty {
                return Err(CodecError::Invalid);
            }
            let count = input.count::<ConstValue>(2)?;
            let mut fields = instance_fields(ids.db(), *item);
            for _ in 0..count {
                let (_, field) = fields.next().ok_or(CodecError::Invalid)?;
                parts.push(value(ids, input, &field.ty, inner)?);
            }
            if fields.next().is_some() {
                return Err(CodecError::Invalid);
            }
            AggregateKind::Struct(*item)
        }
        _ => return Err(CodecError::Invalid),
    };
    ConstAggregate::new(kind, parts)
        .map(|aggregate| ConstValue::Aggregate(Arc::new(aggregate)))
        .map_err(|_| CodecError::Invalid)
}

pub(super) fn mir(
    owner: &Owner<'_>,
    shapes: &[Shape<'_>],
    input: &mut Decoder<'_>,
) -> Result<Mir, CodecError> {
    if input.count::<Body>(1)? != shapes.len() {
        return Err(CodecError::Invalid);
    }
    let mut bodies = Vec::with_capacity(shapes.len());
    for shape in shapes {
        let local = input.optional(|input| {
            let local = StdIds::read_local(input, owner.hir)?;
            let parent = input.optional(Decoder::index)?;
            Ok((local, parent))
        })?;
        let name = input.text()?;
        let params = input.index()?;
        let span = owner.ids.read_span(input)?;
        // The name and span are held to the shape by `Budget::check`.
        if local != shape.local {
            return Err(CodecError::Invalid);
        }
        let locals = input.sequence(1, |input| read_local(owner, input))?;
        let blocks = input.sequence(1, |input| read_block(owner.ids, input))?;
        let body = Body {
            name: name.to_owned(),
            params,
            locals,
            blocks,
            span,
        };
        bodies.push(body);
    }
    Ok(Mir { bodies })
}

fn read_local(owner: &Owner<'_>, input: &mut Decoder<'_>) -> Result<LocalDecl, CodecError> {
    let ty = match input.byte()? {
        0 => LocalTy::Value(owner.ids.read_type(input)?),
        1 => LocalTy::Borrow(borrow_mode(input)?, owner.ids.read_type(input)?),
        _ => return Err(CodecError::Invalid),
    };
    let mutable = input.boolean()?;
    let source = input.optional(|input| {
        let name = input.text()?;
        let hir = input.optional(|input| StdIds::read_local(input, owner.hir))?;
        if name != hir.map_or("this", |id| owner.hir.locals[id].name.as_str()) {
            return Err(CodecError::Invalid);
        }
        Ok(LocalSource {
            name: name.to_owned(),
            hir,
        })
    })?;
    Ok(LocalDecl {
        ty,
        mutable,
        source,
    })
}

fn read_block(ids: &StdIds<'_>, input: &mut Decoder<'_>) -> Result<Block, CodecError> {
    let statements = input.sequence(13, |input| read_statement(ids, input))?;
    let terminator = read_terminator(ids, input)?;
    Ok(Block {
        statements,
        terminator,
    })
}

fn read_statement(ids: &StdIds<'_>, input: &mut Decoder<'_>) -> Result<Statement, CodecError> {
    let span = ids.read_span(input)?;
    let kind = match input.byte()? {
        0 => StatementKind::Assign(read_place(input)?, read_rvalue(ids, input)?),
        1 => StatementKind::StorageLive(local_id(input)?),
        2 => StatementKind::StorageDead(local_id(input)?),
        3 => StatementKind::Nop,
        _ => return Err(CodecError::Invalid),
    };
    Ok(Statement { kind, span })
}

fn read_terminator(ids: &StdIds<'_>, input: &mut Decoder<'_>) -> Result<Terminator, CodecError> {
    let span = ids.read_span(input)?;
    let kind = match input.byte()? {
        0 => TerminatorKind::Goto(block_id(input)?),
        1 => TerminatorKind::Switch {
            discr: read_operand(ids, input)?,
            targets: input.sequence(5, |input| Ok((read_const(input)?, block_id(input)?)))?,
            otherwise: block_id(input)?,
        },
        2 => TerminatorKind::Return,
        3 => TerminatorKind::Call {
            callee: read_callee(ids, input)?,
            args: input.sequence(1, |input| read_operand(ids, input))?,
            dest: input.optional(read_place)?,
            next: input.optional(block_id)?,
        },
        4 => TerminatorKind::Unreachable,
        _ => return Err(CodecError::Invalid),
    };
    Ok(Terminator { kind, span })
}

fn read_rvalue(ids: &StdIds<'_>, input: &mut Decoder<'_>) -> Result<Rvalue, CodecError> {
    match input.byte()? {
        0 => Ok(Rvalue::Use(read_operand(ids, input)?)),
        1 => Ok(Rvalue::Borrow(borrow_mode(input)?, read_place(input)?)),
        2 => Ok(Rvalue::Binary(
            bin_op(input)?,
            read_operand(ids, input)?,
            read_operand(ids, input)?,
        )),
        3 => Ok(Rvalue::Unary(un_op(input)?, read_operand(ids, input)?)),
        4 => Ok(Rvalue::Cast(
            cast_kind(input)?,
            read_operand(ids, input)?,
            ids.read_type(input)?,
        )),
        5 => {
            let kind = match input.byte()? {
                0 => {
                    let item = ids.read_item(input)?;
                    if ids.item_kind(item)? != ItemKind::Struct {
                        return Err(CodecError::Invalid);
                    }
                    AggregateKind::Struct(item)
                }
                1 => AggregateKind::Tuple,
                _ => return Err(CodecError::Invalid),
            };
            Ok(Rvalue::Aggregate(
                kind,
                input.sequence(1, |input| read_operand(ids, input))?,
            ))
        }
        6 => Ok(Rvalue::Concat(
            input.sequence(1, |input| read_operand(ids, input))?,
        )),
        _ => Err(CodecError::Invalid),
    }
}

/// Rejects invalid program reads early. [`crate::validate()`] checks every
/// decoded body and has the final say on which operands it may use.
fn read_operand(ids: &StdIds<'_>, input: &mut Decoder<'_>) -> Result<Operand, CodecError> {
    match input.byte()? {
        0 => read_place(input).map(Operand::Copy),
        1 => read_place(input).map(Operand::Move),
        2 => read_const(input).map(Operand::Const),
        3 => {
            let is_default = input.boolean()?;
            let file = ids.read_file(input)?;
            let owner = ids.read_body_owner(input, file)?;
            let key = if is_default {
                let hir = mora_hir::body(ids.db(), file, owner);
                let default = StdIds::read_expr(input, hir)?;
                crate::ConstKey::Default {
                    file,
                    owner,
                    default,
                }
            } else {
                crate::ConstKey::Constant { file, owner }
            };
            let read = crate::ConstRead {
                project: ids.project(),
                key,
                ty: ids.read_type(input)?,
            };
            if !crate::validate::program_read_allowed(ids.db(), &read) {
                return Err(CodecError::Invalid);
            }
            Ok(Operand::ConstRead(Box::new(read)))
        }
        _ => Err(CodecError::Invalid),
    }
}

fn read_const(input: &mut Decoder<'_>) -> Result<Const, CodecError> {
    match input.byte()? {
        0 => Ok(Const::Int(input.i128()?, read_primitive(input)?)),
        1 => Ok(Const::Real(input.u64()?, read_primitive(input)?)),
        2 => input.boolean().map(Const::Bool),
        3 => char::from_u32(input.u32()?)
            .map(Const::Char)
            .ok_or(CodecError::Invalid),
        4 => input.text().map(|text| Const::String(Arc::from(text))),
        5 => Ok(Const::Unit),
        _ => Err(CodecError::Invalid),
    }
}

fn read_place(input: &mut Decoder<'_>) -> Result<Place, CodecError> {
    let local = local_id(input)?;
    let projections = input.sequence(1, |input| match input.byte()? {
        0 => input.u32().map(Projection::Field),
        1 => Ok(Projection::Deref),
        _ => Err(CodecError::Invalid),
    })?;
    Ok(Place { local, projections })
}

fn read_callee(ids: &StdIds<'_>, input: &mut Decoder<'_>) -> Result<Callee, CodecError> {
    match input.byte()? {
        0 => {
            let item = ids.read_item(input)?;
            if ids.item_kind(item)? != ItemKind::Function {
                return Err(CodecError::Invalid);
            }
            Ok(Callee::Item(item))
        }
        1 => input.index().map(Callee::Local),
        2 => {
            let item = ids.read_item(input)?;
            if ids.item_kind(item)? != ItemKind::Struct {
                return Err(CodecError::Invalid);
            }
            Ok(Callee::Initializer(item, input.u32()?))
        }
        3 => ids.read_extension(input).map(Callee::Extension),
        _ => Err(CodecError::Invalid),
    }
}

fn local_id(input: &mut Decoder<'_>) -> Result<LocalId, CodecError> {
    input.u32().map(LocalId)
}

fn block_id(input: &mut Decoder<'_>) -> Result<BlockId, CodecError> {
    input.u32().map(BlockId)
}

fn borrow_mode(input: &mut Decoder<'_>) -> Result<BorrowMode, CodecError> {
    match input.byte()? {
        0 => Ok(BorrowMode::In),
        1 => Ok(BorrowMode::Ref),
        _ => Err(CodecError::Invalid),
    }
}

fn cast_kind(input: &mut Decoder<'_>) -> Result<CastKind, CodecError> {
    match input.byte()? {
        0 => Ok(CastKind::Implicit),
        1 => Ok(CastKind::Numeric),
        _ => Err(CodecError::Invalid),
    }
}

fn un_op(input: &mut Decoder<'_>) -> Result<UnOp, CodecError> {
    match input.byte()? {
        0 => Ok(UnOp::Neg),
        1 => Ok(UnOp::Not),
        2 => Ok(UnOp::BitNot),
        _ => Err(CodecError::Invalid),
    }
}

fn bin_op(input: &mut Decoder<'_>) -> Result<BinOp, CodecError> {
    match input.byte()? {
        0 => Ok(BinOp::Add),
        1 => Ok(BinOp::Sub),
        2 => Ok(BinOp::Mul),
        3 => Ok(BinOp::Div),
        4 => Ok(BinOp::Rem),
        5 => Ok(BinOp::WrappingAdd),
        6 => Ok(BinOp::WrappingSub),
        7 => Ok(BinOp::WrappingMul),
        8 => Ok(BinOp::Shl),
        9 => Ok(BinOp::Shr),
        10 => Ok(BinOp::UShr),
        11 => Ok(BinOp::BitAnd),
        12 => Ok(BinOp::BitOr),
        13 => Ok(BinOp::BitXor),
        14 => Ok(BinOp::Eq),
        15 => Ok(BinOp::Ne),
        16 => Ok(BinOp::Lt),
        17 => Ok(BinOp::Le),
        18 => Ok(BinOp::Gt),
        19 => Ok(BinOp::Ge),
        _ => Err(CodecError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use mora_hir::test_support::{TestDb, item_named};
    use mora_hir::{Encoder, ItemId};
    use mora_span::{Span, TextRange, TextSize};

    use super::*;

    #[test]
    fn program_operands_reject_tags_outside_their_wire_format() {
        let db = TestDb::isolated();
        let ids = StdIds::new(&db, db.embedded_std()).unwrap();
        for tag in [4, u8::MAX] {
            let bytes = [tag];
            let mut input = Decoder::new(&bytes, 16).unwrap();
            assert_eq!(read_operand(&ids, &mut input), Err(CodecError::Invalid));
        }
    }

    fn encoded_item(ids: &StdIds<'_>, item: ItemId) -> Vec<u8> {
        let mut out = Encoder::new(64);
        ids.write_item(&mut out, item).unwrap();
        out.finish()
    }

    #[test]
    fn rvalues_callees_and_operators_reject_what_their_tags_do_not_allow() {
        let db = TestDb::isolated();
        let source = "public struct S { public A: int; } public F(): int => 1;";
        let project = db.std_project(&[("src/Fixture.mr", source)]);
        let ids = StdIds::new(&db, project).unwrap();
        let file = project.files(&db)[0];
        let function = encoded_item(&ids, item_named(&db, project, file, "F"));
        let strukt = encoded_item(&ids, item_named(&db, project, file, "S"));
        let with = |head: &[u8], tail: &[u8]| [head, tail].concat();

        let rvalue = |bytes: Vec<u8>| read_rvalue(&ids, &mut Decoder::new(&bytes, 64).unwrap());
        assert_eq!(rvalue(with(&[5, 0], &function)), Err(CodecError::Invalid));
        assert_eq!(rvalue(vec![5, 2]), Err(CodecError::Invalid));
        assert_eq!(rvalue(vec![7]), Err(CodecError::Invalid));
        assert_eq!(
            rvalue(with(&[5, 0], &strukt)),
            Err(CodecError::Invalid),
            "an aggregate with no operand count is cut short"
        );

        let callee = |bytes: Vec<u8>| read_callee(&ids, &mut Decoder::new(&bytes, 64).unwrap());
        assert_eq!(callee(with(&[0], &strukt)), Err(CodecError::Invalid));
        assert_eq!(callee(with(&[2], &function)), Err(CodecError::Invalid));
        assert_eq!(callee(vec![4]), Err(CodecError::Invalid));
        assert!(callee(with(&[0], &function)).is_ok());
        assert!(callee(with(&[2], &[strukt.clone(), vec![0; 4]].concat())).is_ok());

        for bad in [2, u8::MAX] {
            let bytes = [bad];
            assert_eq!(
                cast_kind(&mut Decoder::new(&bytes, 4).unwrap()),
                Err(CodecError::Invalid)
            );
            assert_eq!(
                borrow_mode(&mut Decoder::new(&bytes, 4).unwrap()),
                Err(CodecError::Invalid)
            );
        }
        for bad in [3, u8::MAX] {
            let bytes = [bad];
            assert_eq!(
                un_op(&mut Decoder::new(&bytes, 4).unwrap()),
                Err(CodecError::Invalid)
            );
        }
        for bad in [20, u8::MAX] {
            let bytes = [bad];
            assert_eq!(
                bin_op(&mut Decoder::new(&bytes, 4).unwrap()),
                Err(CodecError::Invalid)
            );
        }
    }

    #[test]
    fn waiting_records_of_another_file_or_without_text_are_rejected() {
        let db = TestDb::isolated();
        let project = db.std_project(&[
            ("src/Fixture.mr", "public F(): int => 1;"),
            ("src/Other.mr", "public G(): int => 1;"),
        ]);
        let ids = StdIds::new(&db, project).unwrap();
        let [file, other] = [project.files(&db)[0], project.files(&db)[1]];
        let span = |file: mora_span::SourceFile| {
            Span::new(file.id(&db), TextRange::empty(TextSize::new(0)))
        };
        let record = |what: &str, file| {
            let mut out = Encoder::new(4096);
            out.text(what).unwrap();
            out.byte(1).unwrap();
            out.byte(2).unwrap();
            ids.write_span(&mut out, span(file)).unwrap();
            out.finish()
        };
        let read =
            |bytes: &[u8]| waiting(&ids, &mut Decoder::new(bytes, 4096).unwrap(), file.id(&db));
        assert!(read(&record("later", file)).is_ok());
        assert_eq!(read(&record("later", other)), Err(CodecError::Invalid));
        assert_eq!(read(&record("", file)), Err(CodecError::Invalid));
        let longest = "x".repeat(MAX_WAITING_WHAT);
        assert!(read(&record(&longest, file)).is_ok());
        let long = "x".repeat(MAX_WAITING_WHAT + 1);
        assert_eq!(read(&record(&long, file)), Err(CodecError::Invalid));
    }
}
