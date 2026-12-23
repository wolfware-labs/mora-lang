//! Values computed at compile time (§14.6).

use std::sync::Arc;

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
}

/// Why a creation exceeds a limit of §14.6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValueError {
    /// The number of values the creation would hold, including itself.
    TooManyParts(u64),
    /// The number of nested structs and tuples the creation would hold.
    TooDeep(u32),
}

/// The most values a constant can hold, counting itself.
const MAX_VALUE_PARTS: u64 = 1 << 16;

/// The most levels of structs and tuples in a constant.
const MAX_VALUE_DEPTH: u32 = 256;

impl ConstValue {
    /// The size of this value, including itself.
    pub fn size(&self) -> ValueSize {
        match self {
            Self::Scalar(_) => ValueSize { parts: 1, depth: 0 },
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
}

impl ConstAggregate {
    /// Checks the sizes of the immediate parts before allocating their storage.
    /// Both passes read the same operands from the unchanged machine.
    pub(crate) fn new(
        kind: AggregateKind,
        parts: impl Iterator<Item = ConstValue> + Clone,
    ) -> Result<Self, ValueError> {
        let mut count = 1_u64;
        let mut depth = 1;
        for part in parts.clone() {
            let size = part.size();
            depth = depth.max(size.depth() + 1);
            count = count
                .checked_add(u64::from(size.parts()))
                .ok_or(ValueError::TooManyParts(u64::MAX))?;
        }
        if count > MAX_VALUE_PARTS {
            return Err(ValueError::TooManyParts(count));
        }
        if depth > MAX_VALUE_DEPTH {
            return Err(ValueError::TooDeep(depth));
        }
        let parts_count = u32::try_from(count).map_err(|_| ValueError::TooManyParts(count))?;
        Ok(Self {
            kind,
            parts: parts.collect(),
            size: ValueSize {
                parts: parts_count,
                depth,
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
