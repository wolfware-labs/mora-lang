//! Read-only copies of the aggregate constants and defaults a program reads.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use cranelift_codegen::ir::{InstBuilder, Value};
use cranelift_module::{DataDescription, DataId, Module};
use mora_hir::{Primitive, Ty};
use mora_mir::{
    AggregateKind, Body, Const, ConstAggregate, ConstRead, ConstReadId, ConstValue, Operand,
    Rvalue, StatementKind, TerminatorKind, constant_value,
};
use mora_rt_core::string::{INLINE_MAX, MoraString, heap_template};

use super::cranelift_error;
use super::function::{Lowering, broken};
use super::runtime::data_symbol;
use crate::error::CodegenError;
use crate::layout::Layouts;
use crate::program::Program;

/// The read-only data object of each aggregate constant or default.
pub(super) type Constants = HashMap<ConstReadId, DataId>;

/// What a walk of a body reports to.
struct Walker<'f, 'db> {
    /// Called for every operand the body reads.
    operand: &'f mut dyn FnMut(&'db Operand),
}

impl<'db> Walker<'_, 'db> {
    fn operand(&mut self, operand: &'db Operand) {
        (self.operand)(operand);
    }

    fn operands(&mut self, operands: &'db [Operand]) {
        for operand in operands {
            self.operand(operand);
        }
    }

    fn rvalue(&mut self, rvalue: &'db Rvalue) {
        match rvalue {
            Rvalue::Use(value) | Rvalue::Unary(_, value) | Rvalue::Cast(_, value, _) => {
                self.operand(value);
            }
            Rvalue::Binary(_, left, right) => {
                self.operand(left);
                self.operand(right);
            }
            Rvalue::Aggregate(_, values) => self.operands(values),
            Rvalue::Borrow(..) => {}
            Rvalue::Concat(values) => self.operands(values),
        }
    }

    /// Walks `body`. The cases of a switch are constants that are never
    /// strings, so they are not operands. Nothing here has a catch-all arm:
    /// a new kind of statement or terminator must say what it mentions.
    fn body(&mut self, body: &'db Body) {
        for block in &body.blocks {
            for statement in &block.statements {
                match &statement.kind {
                    StatementKind::Assign(_, rvalue) => self.rvalue(rvalue),
                    StatementKind::StorageLive(_)
                    | StatementKind::StorageDead(_)
                    | StatementKind::Nop => {}
                }
            }
            match &block.terminator.kind {
                TerminatorKind::Switch { discr, .. } => self.operand(discr),
                TerminatorKind::Call { args, .. } => self.operands(args),
                TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable => {}
            }
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static AGGREGATE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TEXT_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A long literal borrowed from the MIR or an evaluated constant.
/// Equal text in separate allocations has separate addresses.
pub(super) struct LiteralAddress<'db>(pub(super) &'db str);

impl PartialEq for LiteralAddress<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_ptr() == other.0.as_ptr()
    }
}

impl Eq for LiteralAddress<'_> {}

impl Hash for LiteralAddress<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_ptr().hash(state);
    }
}

/// The object of each long literal by the address of its text.
pub(super) type Strings<'db> = HashMap<LiteralAddress<'db>, DataId>;

/// An aggregate and the first body that reads it.
pub(super) struct Aggregate<'db> {
    body: &'db Body,
    read: &'db ConstRead,
    value: &'db ConstValue,
}

/// Objects in order of first use, including strings inside aggregates.
#[derive(Default)]
pub(super) struct Literals<'db> {
    pub(super) strings: Vec<&'db str>,
    pub(super) aliases: HashMap<LiteralAddress<'db>, usize>,
    pub(super) aggregates: Vec<Aggregate<'db>>,
}

/// Collects each long string and each aggregate key once in order of
/// first appearance so object files are reproducible. Functions and
/// their blocks are visited in order. Strings inside an aggregate
/// appear at the first read of that aggregate.
pub(super) fn literals<'db>(program: &Program<'db>) -> Literals<'db> {
    let mut found = Literals::default();
    let mut texts = HashMap::new();
    let mut keys = HashSet::new();
    let mut visited = HashSet::new();
    let mut string = |text: &'db Arc<str>| {
        if text.len() <= INLINE_MAX {
            return;
        }
        found
            .aliases
            .entry(LiteralAddress(text))
            .or_insert_with(|| {
                #[cfg(test)]
                TEXT_HASHES.set(TEXT_HASHES.get() + 1);
                *texts.entry(text.as_ref()).or_insert_with(|| {
                    let index = found.strings.len();
                    found.strings.push(text);
                    index
                })
            });
    };
    for function in program.functions() {
        Walker {
            operand: &mut |operand| match operand {
                Operand::Const(Const::String(text)) => string(text),
                Operand::ConstRead(read) if keys.insert(read.id()) => {
                    let value = constant_value(program.db(), read).unwrap_or_else(|| {
                        broken(function.body, "a read without a constant value")
                    });
                    found.aggregates.push(Aggregate {
                        body: function.body,
                        read,
                        value,
                    });
                    let mut stack = vec![value];
                    while let Some(part) = stack.pop() {
                        match part {
                            ConstValue::Scalar(Const::String(text)) => string(text),
                            ConstValue::Aggregate(value) => {
                                if !visited.insert(Arc::as_ptr(value)) {
                                    continue;
                                }
                                #[cfg(test)]
                                AGGREGATE_VISITS.set(AGGREGATE_VISITS.get() + 1);
                                stack.extend(value.parts().iter().rev())
                            }
                            ConstValue::Scalar(_) => {}
                        }
                    }
                }
                _ => {}
            },
        }
        .body(function.body);
    }
    found
}

/// Defines each aggregate once. Every offset comes from the layout of the
/// target, and all padding stays zero.
pub(super) fn constant_data<M: Module>(
    module: &mut M,
    layouts: &Layouts<'_>,
    aggregates: &[Aggregate<'_>],
    strings: &Strings<'_>,
    big_endian: bool,
) -> Result<Constants, CodegenError> {
    let mut ids = Constants::new();
    for &Aggregate { body, read, value } in aggregates {
        let layout = layouts.of(&read.ty);
        let mut data = DataDescription::new();
        let mut bytes = vec![0; layout.size as usize];
        let mut stack = vec![(0u32, read.ty.clone(), value)];
        while let Some((offset, ty, value)) = stack.pop() {
            match value {
                ConstValue::Aggregate(aggregate) => {
                    let fields = layouts.fields(&ty);
                    if !shape_matches(&ty, aggregate, fields.len()) {
                        broken(body, "a constant value whose shape is not its type's");
                    }
                    for ((at, field), part) in fields.into_iter().zip(aggregate.parts()).rev() {
                        stack.push((offset + at, field, part));
                    }
                }
                ConstValue::Scalar(scalar) => {
                    let start = offset as usize;
                    let field = &mut bytes[start..start + layouts.of(&ty).size as usize];
                    if let Const::String(text) = scalar {
                        if let Some(inline) = MoraString::inline(text.as_bytes()) {
                            field.copy_from_slice(&inline.raw());
                        } else {
                            field.copy_from_slice(&heap_template(text.len() as u32, big_endian));
                            let symbol = module
                                .declare_data_in_data(strings[&LiteralAddress(text)], &mut data);
                            data.write_data_addr(offset, symbol, 0);
                        }
                    } else {
                        write_scalar(field, scalar, big_endian);
                    }
                }
            }
        }
        if layout.size == 0 {
            continue;
        }
        data.define(bytes.into_boxed_slice());
        data.set_align(u64::from(layout.align));
        let id = module
            .declare_anonymous_data(false, false)
            .map_err(cranelift_error)?;
        module.define_data(id, &data).map_err(cranelift_error)?;
        ids.insert(read.id(), id);
    }
    Ok(ids)
}

fn shape_matches(ty: &Ty, aggregate: &ConstAggregate, fields: usize) -> bool {
    let kind = match ty {
        Ty::Struct(item) => AggregateKind::Struct(*item),
        Ty::Tuple(_) => AggregateKind::Tuple,
        _ => return false,
    };
    aggregate.kind() == kind && aggregate.parts().len() == fields
}

/// The low bits written by a scalar store, also used by immediate operands.
pub(super) fn scalar_bits(value: &Const) -> Option<u64> {
    match value {
        Const::Int(n, _) => Some(*n as u64),
        Const::Real(bits, Primitive::Float) => {
            Some(u64::from((f64::from_bits(*bits) as f32).to_bits()))
        }
        Const::Real(bits, _) => Some(*bits),
        Const::Char(c) => Some(u64::from(*c)),
        Const::Bool(b) => Some(u64::from(*b)),
        Const::Unit | Const::String(_) => None,
    }
}

/// Writes a scalar's low bits in the target's byte order.
fn write_scalar(bytes: &mut [u8], value: &Const, big_endian: bool) {
    if let Some(bits) = scalar_bits(value) {
        let len = bytes.len();
        if big_endian {
            bytes.copy_from_slice(&bits.to_be_bytes()[8 - len..]);
        } else {
            bytes.copy_from_slice(&bits.to_le_bytes()[..len]);
        }
    }
}

impl Lowering<'_, '_> {
    /// The address of the read-only data for this aggregate.
    pub(super) fn constant_address(&mut self, read: &ConstRead) -> Value {
        let id = self.env.constants[&read.id()];
        let symbol = data_symbol(self.builder.func, id, self.env.colocated);
        self.builder.ins().symbol_value(self.pointer, symbol)
    }
}

#[cfg(test)]
mod tests {
    use mora_hir::test_support::TestDb;
    use mora_hir::{Primitive, Ty};
    use mora_mir::Const;
    use mora_span::Project;

    use super::{Layouts, Program, constant_data, literals, write_scalar};
    use crate::test_util::{app_of, tuple};

    #[test]
    fn constant_strings_keep_both_addresses_of_equal_text() {
        use std::hash::{BuildHasher, RandomState};

        let db = TestDb::default();
        let text = "const Pair: (string, string) = (\"a long string in a pair\", \"a long string in a pair\");\n\
                    let x = Pair;\n";
        let project = app_of(&db, text);
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let found = literals(&program);
        assert_eq!(found.strings.len(), 1);
        let addresses: Vec<_> = found.aliases.keys().collect();
        assert_eq!(addresses.len(), 2);
        assert_eq!(addresses[0].0, addresses[1].0);
        assert!(addresses[0] != addresses[1]);

        let state = RandomState::new();
        for (address, &index) in &found.aliases {
            assert_eq!(index, 0);
            assert_eq!(state.hash_one(address), state.hash_one(address.0.as_ptr()));
        }
    }

    #[test]
    fn constant_strings_are_collected_once_per_allocation() {
        use super::{AGGREGATE_VISITS, TEXT_HASHES};

        let db = TestDb::default();
        let text = "const S: string = \"a long string with many copies\";\n\
                    const Pair: (string, string) = (S, S);\n\
                    const Both: ((string, string), (string, string)) = (Pair, Pair);\n\
                    let x = Both;\nlet y = Pair;\nlet s = S;\n";
        let project = app_of(&db, text);
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        AGGREGATE_VISITS.set(0);
        TEXT_HASHES.set(0);
        let found = literals(&program);
        assert_eq!(found.aggregates.len(), 2);
        assert_eq!(found.strings.len(), 1);
        assert_eq!((AGGREGATE_VISITS.get(), TEXT_HASHES.get()), (2, 1));
    }

    const STRUCT_PAIR: &str = "struct S { public A: int; public B: int; }\n\
                              struct T { public A: int; public B: int; }\n\
                              const P: S = new S { A = 1, B = 2 };\nlet p = P;\n";

    #[test]
    #[should_panic(expected = "a constant value whose shape is not its type's")]
    fn a_constant_with_the_wrong_number_of_parts_is_an_internal_error() {
        write_constant_as("const P: (int, int) = (1, 2);\nlet p = P;\n", |_, _| {
            tuple(vec![Ty::Primitive(Primitive::Int); 3])
        });
    }

    #[test]
    #[should_panic(expected = "a constant value whose shape is not its type's")]
    fn a_struct_value_under_a_tuple_type_is_an_internal_error() {
        write_constant_as(STRUCT_PAIR, |_, _| {
            tuple(vec![Ty::Primitive(Primitive::Int); 2])
        });
    }

    #[test]
    #[should_panic(expected = "a constant value whose shape is not its type's")]
    fn a_value_of_another_struct_is_an_internal_error() {
        use mora_hir::test_support::{file_named, item_named};

        write_constant_as(STRUCT_PAIR, |db, project| {
            let file = file_named(db, project, "src/Program.mr");
            Ty::Struct(item_named(db, project, file, "T"))
        });
    }

    #[test]
    #[should_panic(expected = "a constant value whose shape is not its type's")]
    fn an_empty_struct_value_under_never_is_an_internal_error() {
        write_constant_as(
            "struct E {}\nconst P: E = new E {};\nlet p = P;\n",
            |_, _| Ty::Never,
        );
    }

    fn write_constant_as(text: &str, ty: impl FnOnce(&TestDb, Project) -> Ty) {
        use cranelift_jit::JITModule;
        use mora_target::Target;

        use crate::cranelift::{isa, jit_builder};
        use crate::test_util::CHECKED_SETTINGS;

        let db = TestDb::default();
        let project = app_of(&db, text);
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let mut found = literals(&program);
        let mut wrong = found.aggregates[0].read.clone();
        wrong.ty = ty(&db, project);
        found.aggregates[0].read = &wrong;
        let target = Target::host().unwrap();
        let mut module =
            JITModule::new(jit_builder(isa(&target, CHECKED_SETTINGS, false).unwrap()));
        constant_data(
            &mut module,
            &Layouts::new(&db, &target),
            &found.aggregates,
            &Default::default(),
            false,
        )
        .unwrap();
    }

    #[test]
    fn constant_data_preserves_zero_signs_and_nan_payloads_in_each_byte_order() {
        for bits in [0x8000_0000_u32, 0x7fc0_4321] {
            let value = Const::Real(f64::from(f32::from_bits(bits)).to_bits(), Primitive::Float);
            let mut bytes = [0; 4];
            write_scalar(&mut bytes, &value, false);
            assert_eq!(bytes, bits.to_le_bytes());
            write_scalar(&mut bytes, &value, true);
            assert_eq!(bytes, bits.to_be_bytes());
        }
        for bits in [0x8000_0000_0000_0000_u64, 0x7ff8_0000_1234_5678] {
            let value = Const::Real(bits, Primitive::Double);
            let mut bytes = [0; 8];
            write_scalar(&mut bytes, &value, false);
            assert_eq!(bytes, bits.to_le_bytes());
            write_scalar(&mut bytes, &value, true);
            assert_eq!(bytes, bits.to_be_bytes());
        }
    }
}
