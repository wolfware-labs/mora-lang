//! Live declarations and bounded validation work for decoded MIR.

use std::collections::HashMap;

use mora_hir::{
    Body as HirBody, BodyOwner, CodecError, LocalId as HirLocal, ParamMode, StdIds, Ty, body,
    body_source_map, instance_fields, item_tree, local_declarations, owner_name, signature,
};
use mora_span::{Db, Project, SourceFile, Span};

use crate::lower::consts::value_ty;
use crate::validate::{CallShape, extension_shape, function_shape};
use crate::{
    AggregateKind, BlockId, Body, BorrowMode, Callee, Const, LocalId, LocalTy, Mir, Operand, Place,
    Rvalue, StatementKind, TerminatorKind, validate,
};

const MAX_VALIDATION_WORK: usize = 4 * 1024 * 1024;
const MAX_NAME: usize = 512;

pub(super) struct Owner<'db> {
    pub ids: &'db StdIds<'db>,
    pub hir: &'db HirBody,
    db: &'db dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
}

impl<'db> Owner<'db> {
    pub(super) fn new(
        db: &'db dyn Db,
        ids: &'db StdIds<'db>,
        project: Project,
        file: SourceFile,
        owner: BodyOwner,
    ) -> Self {
        Self {
            db,
            ids,
            hir: body(db, file, owner),
            project,
            file,
            owner,
        }
    }

    pub(super) fn shapes(&self) -> Result<Vec<Shape<'db>>, CodecError> {
        let map = body_source_map(self.db, self.file, self.owner);
        let span = |root| Span::new(self.file.id(self.db), map.expr(root));
        let has_receiver = match self.owner {
            BodyOwner::Item(item) => signature(
                self.db,
                mora_hir::ItemId {
                    project: self.project,
                    file: self.file,
                    item,
                },
            )
            .as_function()
            .is_some_and(|function| function.receiver.is_some()),
            _ => false,
        };
        // What the owner's declaration says the body takes and returns, as
        // lowering reads it; every query here is of declarations, none of
        // the bodies whose work the cache saves.
        let declared = match (
            self.owner,
            value_ty(self.db, self.project, self.file, self.owner),
        ) {
            (_, Some(ty)) => Some(Ok((Vec::new(), ty))),
            (BodyOwner::Item(item), None) => Some(function_shape(
                self.db,
                mora_hir::ItemId {
                    project: self.project,
                    file: self.file,
                    item,
                },
            )),
            (BodyOwner::Extension(block, member @ 1..), None) => Some(extension_shape(
                self.db,
                mora_hir::ExtensionMemberId {
                    project: self.project,
                    file: self.file,
                    block,
                    member,
                },
            )),
            // The top-level statements return what inferring them finds,
            // which the cache saves; they take nothing, which is checked.
            (BodyOwner::TopLevel, None) => None,
            // Lowering gives no other owner a body.
            _ => return Err(CodecError::Invalid),
        }
        .transpose()
        .map_err(|_| CodecError::Invalid)?;
        let root = self.hir.root.ok_or(CodecError::Invalid)?;
        let name = owner_name(self.db, self.project, self.file, self.owner);
        if name.len() > MAX_NAME {
            return Err(CodecError::Limit);
        }
        let mut shapes = vec![Shape {
            name,
            span: span(root),
            local: None,
            params: &self.hir.params,
            modes: &self.hir.modes,
            has_receiver,
            declared,
        }];
        let mut names = HashMap::new();
        for declared in local_declarations(self.hir) {
            let function = declared.function;
            let prefix = &shapes[declared.parent.map_or(0, |index| index + 1)].name;
            let name = &self.hir.locals[function.local].name;
            if prefix.len() + name.len() >= MAX_NAME {
                return Err(CodecError::Limit);
            }
            let base = format!("{prefix}.{name}");
            let seen = names.entry(base.clone()).or_insert(0);
            *seen += 1;
            let name = if *seen == 1 {
                base
            } else {
                format!("{base}#{seen}")
            };
            if name.len() > MAX_NAME {
                return Err(CodecError::Limit);
            }
            let root = function.body.ok_or(CodecError::Invalid)?;
            shapes.push(Shape {
                name,
                span: span(root),
                local: Some((function.local, declared.parent)),
                params: &function.params,
                modes: &function.modes,
                has_receiver,
                // A local function's parameter types come from inferring
                // the owner's body; the compiler's validator checks its own
                // code and each call of it against its locals.
                declared: None,
            });
        }
        Ok(shapes)
    }
}

pub(super) struct Shape<'a> {
    pub name: String,
    pub span: Span,
    pub local: Option<(HirLocal, Option<usize>)>,
    params: &'a [HirLocal],
    modes: &'a [ParamMode],
    has_receiver: bool,
    /// The parameter types, `this` first, and the return type the owner's
    /// declaration gives its own body.
    declared: Option<CallShape>,
}

impl Shape<'_> {
    pub(super) fn check_params(&self, owner: &Owner<'_>, body: &Body) -> Result<(), CodecError> {
        let params = body
            .locals
            .get(1..=body.params)
            .ok_or(CodecError::Invalid)?;
        let receiver = |local: &crate::LocalDecl| {
            local
                .source
                .as_ref()
                .is_some_and(|source| source.hir.is_none() && source.name == "this")
        };
        if let Some((types, ret)) = &self.declared
            && (!matches!(&body.locals[0].ty, LocalTy::Value(ty) if ty == ret)
                || !params.iter().map(|local| &local.ty).eq(types))
        {
            return Err(CodecError::Invalid);
        }
        let has_this = params.first().is_some_and(receiver);
        if (!self.has_receiver && has_this)
            || (self.local.is_none() && self.has_receiver != has_this)
        {
            return Err(CodecError::Invalid);
        }
        let params = &params[usize::from(has_this)..];
        if params.len() < self.params.len()
            || (self.local.is_none() && params.len() != self.params.len())
        {
            return Err(CodecError::Invalid);
        }
        for ((&id, &mode), actual) in self.params.iter().zip(self.modes).zip(params) {
            if actual.source.as_ref().and_then(|source| source.hir) != Some(id)
                || local_mode(&actual.ty) != BorrowMode::of(mode)
            {
                return Err(CodecError::Invalid);
            }
        }
        for (index, local) in body.locals.iter().enumerate() {
            let Some(source) = &local.source else {
                continue;
            };
            match source.hir {
                Some(id)
                    if mora_hir::arena_index(id) < owner.hir.locals.len()
                        && owner.hir.locals[id].name == source.name => {}
                None if index == 1 && has_this => {}
                _ => return Err(CodecError::Invalid),
            }
        }
        Ok(())
    }
}

fn local_mode(ty: &LocalTy) -> Option<BorrowMode> {
    match ty {
        LocalTy::Value(_) => None,
        LocalTy::Borrow(mode, _) => Some(*mode),
    }
}

/// Work the compiler's MIR validator may spend materializing types, names and
/// storage states. Charged across every owner before calling that validator.
pub(super) struct Budget(usize);

impl Budget {
    pub(super) fn new() -> Self {
        Self::with_limit(MAX_VALIDATION_WORK)
    }

    pub(super) fn with_limit(limit: usize) -> Self {
        Self(limit)
    }

    fn charge(&mut self, count: usize, unit: usize) -> Result<(), CodecError> {
        let cost = count.checked_mul(unit).ok_or(CodecError::Limit)?;
        self.0 = self.0.checked_sub(cost).ok_or(CodecError::Limit)?;
        Ok(())
    }

    pub(super) fn check(
        &mut self,
        owner: &Owner<'_>,
        shapes: &[Shape<'_>],
        mir: &Mir,
    ) -> Result<(), CodecError> {
        if mir.bodies.len() != shapes.len() {
            return Err(CodecError::Invalid);
        }
        for (body, shape) in mir.bodies.iter().zip(shapes) {
            if body.name != shape.name || body.span != shape.span || body.blocks.is_empty() {
                return Err(CodecError::Invalid);
            }
            shape.check_params(owner, body)?;
            let mut type_weight = 1;
            for local in &body.locals {
                type_weight = type_weight.max(ty_weight(local.ty.ty(), 0)?);
            }
            let refs = References {
                db: owner.db,
                body,
                file: shape.span.file,
                body_count: mir.bodies.len(),
                type_weight,
            };
            self.charge(body.locals.len(), type_weight + body.name.len())?;
            self.charge(body.blocks.len(), body.locals.len() + body.name.len())?;
            for block in &body.blocks {
                self.charge(block.statements.len(), body.locals.len() + body.name.len())?;
                for statement in &block.statements {
                    refs.span(statement.span)?;
                    match &statement.kind {
                        StatementKind::StorageLive(id) | StatementKind::StorageDead(id) => {
                            refs.local(*id)?
                        }
                        StatementKind::Assign(place, value) => {
                            refs.place(place, self)?;
                            refs.rvalue(value, self)?;
                        }
                        StatementKind::Nop => {}
                    }
                }
                refs.span(block.terminator.span)?;
                refs.terminator(&block.terminator.kind, self)?;
            }
        }
        validate(owner.db, mir).map_err(|_| CodecError::Invalid)
    }
}

fn ty_weight(ty: &Ty, depth: usize) -> Result<usize, CodecError> {
    if depth >= 32 {
        return Err(CodecError::Limit);
    }
    let mut total = 1;
    match ty {
        Ty::Tuple(elems) => {
            if elems.len() > 1024 {
                return Err(CodecError::Limit);
            }
            for elem in elems {
                total +=
                    elem.name.as_ref().map_or(0, String::len) + ty_weight(&elem.ty, depth + 1)?;
                if total > 1024 {
                    return Err(CodecError::Limit);
                }
            }
        }
        Ty::Unsupported(ty) => {
            if ty.parts.len() > 1024 {
                return Err(CodecError::Limit);
            }
            for part in &ty.parts {
                total += ty_weight(part, depth + 1)?;
                if total > 1024 {
                    return Err(CodecError::Limit);
                }
            }
        }
        Ty::Primitive(_) | Ty::String | Ty::Struct(_) | Ty::Error | Ty::Never => {}
    }
    Ok(total)
}

struct References<'a> {
    db: &'a dyn Db,
    body: &'a Body,
    file: mora_span::FileId,
    body_count: usize,
    type_weight: usize,
}

impl References<'_> {
    fn span(&self, span: Span) -> Result<(), CodecError> {
        if span.file == self.file {
            Ok(())
        } else {
            Err(CodecError::Invalid)
        }
    }

    fn local(&self, id: LocalId) -> Result<(), CodecError> {
        if id.index() < self.body.locals.len() {
            Ok(())
        } else {
            Err(CodecError::Invalid)
        }
    }

    fn block(&self, id: BlockId) -> Result<(), CodecError> {
        if id.index() < self.body.blocks.len() {
            Ok(())
        } else {
            Err(CodecError::Invalid)
        }
    }

    fn place(&self, place: &Place, budget: &mut Budget) -> Result<(), CodecError> {
        if place.projections.len() > 32 {
            return Err(CodecError::Limit);
        }
        budget.charge(
            place.projections.len() + 1,
            self.type_weight + self.body.name.len(),
        )?;
        self.local(place.local)
    }

    fn operand(&self, operand: &Operand, budget: &mut Budget) -> Result<(), CodecError> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.place(place, budget),
            Operand::Const(value) => self.constant(value, budget),
            Operand::ConstRead(_) => Err(CodecError::Invalid),
        }
    }

    fn constant(&self, value: &Const, budget: &mut Budget) -> Result<(), CodecError> {
        match value {
            Const::Int(value, primitive)
                if !primitive
                    .integer_range()
                    .is_some_and(|(min, max)| (min..=max).contains(value)) =>
            {
                Err(CodecError::Invalid)
            }
            Const::Real(_, primitive) if !primitive.is_floating_point() => Err(CodecError::Invalid),
            Const::String(text) => budget.charge(text.len() + 1, 1),
            _ => budget.charge(1, self.body.name.len()),
        }
    }

    fn rvalue(&self, value: &Rvalue, budget: &mut Budget) -> Result<(), CodecError> {
        match value {
            Rvalue::Use(operand) | Rvalue::Unary(_, operand) => self.operand(operand, budget),
            Rvalue::Borrow(_, place) => self.place(place, budget),
            Rvalue::Binary(_, lhs, rhs) => {
                self.operand(lhs, budget)?;
                self.operand(rhs, budget)
            }
            Rvalue::Cast(_, operand, ty) => {
                self.operand(operand, budget)?;
                budget.charge(1, ty_weight(ty, 0)?)
            }
            Rvalue::Aggregate(kind, operands) => {
                if let AggregateKind::Struct(item) = kind
                    && (item_tree(self.db, item.file).item(item.item).is_positional
                        || instance_fields(self.db, *item).count() != operands.len())
                {
                    return Err(CodecError::Invalid);
                }
                self.operands(operands, budget)
            }
            Rvalue::Concat(operands) => self.operands(operands, budget),
        }
    }

    fn operands(&self, operands: &[Operand], budget: &mut Budget) -> Result<(), CodecError> {
        for operand in operands {
            self.operand(operand, budget)?;
        }
        Ok(())
    }

    fn terminator(&self, term: &TerminatorKind, budget: &mut Budget) -> Result<(), CodecError> {
        let edge_cost = self.body.locals.len() + self.body.name.len();
        match term {
            TerminatorKind::Return | TerminatorKind::Unreachable => Ok(()),
            TerminatorKind::Goto(block) => {
                budget.charge(1, edge_cost)?;
                self.block(*block)
            }
            TerminatorKind::Switch {
                discr,
                targets,
                otherwise,
            } => {
                budget.charge(targets.len() + 1, edge_cost)?;
                self.operand(discr, budget)?;
                self.block(*otherwise)?;
                for (value, block) in targets {
                    self.block(*block)?;
                    self.constant(value, budget)?;
                }
                Ok(())
            }
            TerminatorKind::Call {
                callee,
                args,
                dest,
                next,
            } => {
                budget.charge(1, edge_cost)?;
                self.callee(callee)?;
                self.operands(args, budget)?;
                if let Some(dest) = dest {
                    self.place(dest, budget)?;
                }
                if let Some(next) = next {
                    self.block(*next)?;
                }
                Ok(())
            }
        }
    }

    fn callee(&self, callee: &Callee) -> Result<(), CodecError> {
        match *callee {
            Callee::Local(id) if id == 0 || id >= self.body_count => Err(CodecError::Invalid),
            Callee::Initializer(item, field) => {
                let (member, _) = instance_fields(self.db, item)
                    .nth(field as usize)
                    .ok_or(CodecError::Invalid)?;
                let owner = BodyOwner::Value(item.item, member);
                if body(self.db, item.file, owner).root.is_none() {
                    return Err(CodecError::Invalid);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
