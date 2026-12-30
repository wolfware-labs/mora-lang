//! Values computed at compile time (§14.6).

use std::sync::Arc;

use mora_hir::{Ty, instance_fields};
use mora_span::Db;

use super::arith::MAX_STRING_BYTES;
use crate::{AggregateKind, Const};

/// A value that constant evaluation computes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstValue {
    /// A scalar.
    Scalar(Const),
    /// A struct or tuple whose fields or elements can be shared.
    Aggregate(Arc<ConstAggregate>),
}

/// An immutable struct or tuple in declaration order.
#[derive(Debug, PartialEq, Eq)]
pub struct ConstAggregate {
    kind: AggregateKind,
    parts: Box<[ConstValue]>,
    size: ValueSize,
}

/// The size of a constant value, counting every occurrence of a shared part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValueSize {
    parts: u32,
    depth: u32,
    bytes: u64,
}

/// Why a value exceeds a limit of §14.6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValueError {
    /// The number of values the creation would hold, including itself.
    Parts(u64),
    /// The number of nested structs and tuples the creation would hold.
    Depth(u32),
    /// The total length of the strings the creation would hold.
    Bytes(u64),
    /// A string read from a literal longer than a constant can hold.
    String(u64),
}

/// The most values a constant can hold, counting itself.
const MAX_VALUE_PARTS: u64 = 1 << 16;

/// The most levels of structs and tuples in a constant.
pub(crate) const MAX_VALUE_DEPTH: u32 = 256;

/// A constant value must be able to hold one string of the maximum length.
const MAX_VALUE_STRING_BYTES: u64 = MAX_STRING_BYTES as u64;

impl ConstValue {
    /// Whether every scalar, struct and tuple matches its declared type,
    /// including the identity of a struct and the number and order of parts.
    pub fn has_shape(&self, db: &dyn Db, ty: &Ty) -> bool {
        let aggregate = match self {
            Self::Scalar(scalar) => return scalar.ty() == *ty,
            Self::Aggregate(aggregate) => aggregate,
        };
        let mut parts = aggregate.parts().iter();
        let mut matches = |ty: &Ty| parts.next().is_some_and(|part| part.has_shape(db, ty));
        let matched = match (aggregate.kind(), ty) {
            (AggregateKind::Struct(item), Ty::Struct(expected)) if item == *expected => {
                instance_fields(db, item).all(|(_, field)| matches(&field.ty))
            }
            (AggregateKind::Tuple, Ty::Tuple(elements)) => {
                !elements.is_empty() && elements.iter().all(|element| matches(&element.ty))
            }
            _ => false,
        };
        matched && parts.next().is_none()
    }

    /// Checks a scalar read from MIR against the string byte limit.
    pub(crate) fn scalar(value: Const) -> Result<Self, ValueError> {
        if let Const::String(text) = &value
            && text.len() as u64 > MAX_VALUE_STRING_BYTES
        {
            return Err(ValueError::String(text.len() as u64));
        }
        Ok(Self::Scalar(value))
    }

    /// The size of this value, including itself.
    pub fn size(&self) -> ValueSize {
        match self {
            Self::Scalar(value) => ValueSize {
                parts: 1,
                depth: 0,
                bytes: match value {
                    Const::String(text) => text.len() as u64,
                    _ => 0,
                },
            },
            Self::Aggregate(value) => value.size(),
        }
    }
}

impl ValueSize {
    /// The number of values, counting each copy even when it shares storage.
    pub fn parts(self) -> u32 {
        self.parts
    }

    /// The longest chain of nested structs and tuples. A scalar, including
    /// `()`, has depth zero.
    pub fn depth(self) -> u32 {
        self.depth
    }

    /// The string bytes in this value, counting each copy.
    pub fn bytes(self) -> u64 {
        self.bytes
    }
}

impl ConstAggregate {
    /// Checks the sizes of the immediate parts before building the aggregate.
    pub(crate) fn new(kind: AggregateKind, parts: Vec<ConstValue>) -> Result<Self, ValueError> {
        let mut count = 1_u64;
        let mut depth = 1;
        let mut bytes = 0_u64;
        for part in &parts {
            let size = part.size();
            depth = depth.max(size.depth() + 1);
            count = count
                .checked_add(u64::from(size.parts()))
                .ok_or(ValueError::Parts(u64::MAX))?;
            bytes = bytes
                .checked_add(size.bytes())
                .ok_or(ValueError::Bytes(u64::MAX))?;
        }
        if count > MAX_VALUE_PARTS {
            return Err(ValueError::Parts(count));
        }
        if depth > MAX_VALUE_DEPTH {
            return Err(ValueError::Depth(depth));
        }
        if bytes > MAX_VALUE_STRING_BYTES {
            return Err(ValueError::Bytes(bytes));
        }
        let parts_count = u32::try_from(count).map_err(|_| ValueError::Parts(count))?;
        Ok(Self {
            kind,
            parts: parts.into_boxed_slice(),
            size: ValueSize {
                parts: parts_count,
                depth,
                bytes,
            },
        })
    }

    /// The struct or tuple this value represents.
    pub fn kind(&self) -> AggregateKind {
        self.kind
    }

    /// The fields or elements in order.
    pub fn parts(&self) -> &[ConstValue] {
        &self.parts
    }

    /// The size computed at creation.
    pub fn size(&self) -> ValueSize {
        self.size
    }
}
