//! The bodies that constant evaluation runs (§14.6), lowered with each
//! read of a constant left for the interpreter: the initializer of a
//! constant or of a field, and the default value of a parameter, lowered
//! as a body of its own. And the values that evaluation computes, as the
//! operands of the bodies that read them.

use mora_hir::{BodyOwner, ExprId, Inference, ItemId, Ty, infer, signature, struct_field};
use mora_span::{Db, Project, SourceFile};

use super::{BodyShape, Lowerer, Owner};
use crate::eval::{ConstKey, ConstValue, constant_value};
use crate::validate::debug_validate_evaluation;
use crate::{ConstRead, Mir, Operand};

/// The type a default value is passed as: the conversion inference records
/// on it, or its own type.
pub(crate) fn default_ty(inference: &Inference, default: ExprId) -> Option<Ty> {
    match inference.conversion(default) {
        Some(conversion) => Some(conversion.to.clone()),
        None => inference.expr(default).cloned(),
    }
}

/// The declared type of the value the body of `owner` of `file` computes:
/// a constant or a static at namespace level, or a field or a constant of
/// a type; `None` for another owner.
pub(crate) fn value_ty(
    db: &dyn Db,
    project: Project,
    file: SourceFile,
    owner: BodyOwner,
) -> Option<Ty> {
    let item = |item| ItemId {
        project,
        file,
        item,
    };
    match owner {
        BodyOwner::Item(index) => signature(db, item(index)).as_value().cloned(),
        BodyOwner::Value(ty, index) => {
            struct_field(db, item(ty), index).map(|(_, field)| field.ty.clone())
        }
        BodyOwner::TopLevel | BodyOwner::Member(..) | BodyOwner::Extension(..) => None,
    }
}

/// The type of the value `key`, a key of `project`, gives: the declared
/// type of a constant or of a field, or the type a default value is passed
/// as ([`default_ty`]). `None` for a key without one.
pub(crate) fn key_ty(db: &dyn Db, project: Project, key: ConstKey) -> Option<Ty> {
    let (file, owner) = (key.file(), key.owner(db));
    match key {
        ConstKey::Constant { .. } | ConstKey::Initializer { .. } => {
            value_ty(db, project, file, owner)
        }
        ConstKey::Default { default, .. } => default_ty(infer(db, project, file, owner), default),
    }
}

/// The MIR that constant evaluation runs for `key`, a key of `project`:
/// for a constant or a field initializer, the body of its owner, as
/// [`super::mir`] lowers it; for a default value, one body without
/// parameters that returns it, converted to [`default_ty`], named
/// `<owner name>: a default value`. A read of another constant is an
/// [`Operand::ConstRead`], so the MIR does not depend on the values of the
/// constants it reads. It is checked by [`debug_validate_evaluation`]
/// before it is returned.
///
/// Unlike [`super::mir`], it does not check that this milestone lowers the
/// body: constant evaluation does, with
/// [`evaluation_later`](super::later::evaluation_later) or
/// [`exprs_later`](super::later::exprs_later), before it asks for it.
///
/// # Panics
///
/// When the body holds what lowering cannot handle, as [`super::mir`]
/// does, a body that a later milestone lowers among them.
#[salsa::tracked(returns(ref))]
pub(crate) fn eval_mir(db: &dyn Db, project: Project, key: ConstKey) -> Mir {
    let file = key.file();
    let owner = key.owner(db);
    let mut shared = Owner::new(db, project, file, owner);
    shared.evaluation = true;
    let shape = match key {
        ConstKey::Constant { .. } | ConstKey::Initializer { .. } => shared.shape(owner),
        ConstKey::Default { default, .. } => BodyShape {
            name: format!("{}: a default value", shared.name),
            ret: shared.expect(key_ty(db, project, key), "the default value has no type"),
            this: None,
            params: Vec::new(),
            root: default,
        },
    };
    let mir = Mir {
        bodies: vec![Lowerer::lower(&shared, &shape)],
    };
    debug_validate_evaluation(db, &mir);
    mir
}

impl Lowerer<'_> {
    /// Program bodies take scalars directly and read aggregates by key.
    /// The interpreter resolves all keys itself.
    ///
    /// # Panics
    ///
    /// When a program body reads a key without a value. A failure or
    /// deferral should have stopped lowering that body.
    pub(super) fn const_operand(
        &self,
        expr: ExprId,
        project: Project,
        key: ConstKey,
        ty: Ty,
    ) -> Operand {
        let read = ConstRead { project, key, ty };
        if !self.owner.evaluation {
            match constant_value(self.owner.db, &read) {
                Some(ConstValue::Scalar(value)) => return Operand::Const(value.clone()),
                Some(ConstValue::Aggregate(_)) => {}
                None => {
                    let what = match key {
                        ConstKey::Default { .. } => "a left out default value without a value",
                        _ => "a read of a constant without a value",
                    };
                    self.ice(expr, what);
                }
            }
        }
        Operand::ConstRead(Box::new(read))
    }
}
