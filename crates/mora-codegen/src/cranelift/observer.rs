//! The hook through which code generation tells an interested party about
//! each function it compiles (§14.13): once before Cranelift compiles it,
//! with its IR, and once after, with the compiled code, while the compiler's
//! context still holds it. The JIT ignores both; an object keeps what its
//! unwind tables and, on request, its debug information and its Cranelift
//! IR text need.

use cranelift_codegen::CompiledCode;
use cranelift_codegen::ir;
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::isa::unwind::UnwindInfo;
use cranelift_module::FuncId;

use super::cranelift_error;
use crate::error::CodegenError;

/// What [`define_program`](super::define_program) tells about each function
/// it compiles: every function of the program, in definition order, and then
/// `__mora_main`.
pub(super) trait Observer {
    /// The function with the symbol `symbol`, lowered and about to be
    /// compiled; `function` is its IR as the code generator built it, before
    /// Cranelift optimizes it.
    fn before_compile(&mut self, symbol: &str, function: &ir::Function);

    /// The function `id`, compiled: `code` holds its machine code, its size
    /// and its unwind information for `isa`.
    ///
    /// # Errors
    ///
    /// [`CodegenError::Cranelift`] when Cranelift cannot give the unwind
    /// information the observer asks for.
    fn after_compile(
        &mut self,
        id: FuncId,
        symbol: &str,
        code: &CompiledCode,
        isa: &dyn TargetIsa,
    ) -> Result<(), CodegenError>;
}

/// The observer of the JIT, which wants nothing.
pub(super) struct NoObserver;

impl Observer for NoObserver {
    fn before_compile(&mut self, _symbol: &str, _function: &ir::Function) {}

    fn after_compile(
        &mut self,
        _id: FuncId,
        _symbol: &str,
        _code: &CompiledCode,
        _isa: &dyn TargetIsa,
    ) -> Result<(), CodegenError> {
        Ok(())
    }
}

/// What the observer of an object keeps of one function.
pub(super) struct Compiled {
    /// The function's id in the module, which names its symbol in the object.
    pub(super) id: FuncId,
    /// Its System V unwind information, when the object has unwind tables.
    pub(super) unwind: Option<UnwindInfo>,
}

/// The observer of an object: it keeps, for each function in the order it was
/// compiled, what the object's unwind tables need, and optionally the text of
/// the Cranelift IR each function was compiled from.
pub(super) struct ObjectObserver {
    unwind: bool,
    clif: Option<String>,
    functions: Vec<Compiled>,
}

impl ObjectObserver {
    /// An observer that keeps the unwind information of each function when
    /// `unwind` is set, and the text of its IR when `clif` is.
    pub(super) fn new(unwind: bool, clif: bool) -> Self {
        Self {
            unwind,
            clif: clif.then(String::new),
            functions: Vec::new(),
        }
    }

    /// What it kept: each function, and the text of the IR of all of them,
    /// one function after the other, when it was asked to keep it.
    pub(super) fn finish(self) -> (Vec<Compiled>, Option<String>) {
        (self.functions, self.clif)
    }
}

impl Observer for ObjectObserver {
    fn before_compile(&mut self, _symbol: &str, function: &ir::Function) {
        if let Some(text) = &mut self.clif {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&function.display().to_string());
        }
    }

    fn after_compile(
        &mut self,
        id: FuncId,
        _symbol: &str,
        code: &CompiledCode,
        isa: &dyn TargetIsa,
    ) -> Result<(), CodegenError> {
        let unwind = if self.unwind {
            code.create_unwind_info(isa).map_err(cranelift_error)?
        } else {
            None
        };
        self.functions.push(Compiled { id, unwind });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use cranelift_codegen::CompiledCode;
    use cranelift_codegen::ir;
    use cranelift_codegen::isa::TargetIsa;
    use cranelift_module::FuncId;
    use cranelift_object::{ObjectBuilder, ObjectModule};
    use mora_hir::test_support::TestDb;

    use super::*;
    use crate::cranelift::{MAIN, cranelift_error, define_program, isa};
    use crate::error::CodegenError;
    use crate::layout::Layouts;
    use crate::program::Program;
    use crate::test_util::{CHECKED_SETTINGS, app_of, x86_64};

    /// What an observer was told, in order.
    #[derive(Default)]
    struct Recording {
        calls: Vec<String>,
    }

    impl Observer for Recording {
        fn before_compile(&mut self, symbol: &str, function: &ir::Function) {
            self.calls
                .push(format!("before {symbol}: {}", function.dfg.num_insts() > 0));
        }

        fn after_compile(
            &mut self,
            _id: FuncId,
            symbol: &str,
            code: &CompiledCode,
            _isa: &dyn TargetIsa,
        ) -> Result<(), CodegenError> {
            self.calls.push(format!(
                "after {symbol}: {}",
                !code.buffer.data().is_empty()
            ));
            Ok(())
        }
    }

    /// Defines the program of `text` in an object module for x86_64 with
    /// `observer`.
    fn define(text: &str, observer: &mut dyn Observer) -> Vec<String> {
        let db = TestDb::default();
        let project = app_of(&db, text);
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let target = x86_64();
        let isa = isa(&target, CHECKED_SETTINGS, true).unwrap();
        let builder = ObjectBuilder::new(isa, "mora", cranelift_module::default_libcall_names())
            .map_err(cranelift_error)
            .unwrap();
        let mut module = ObjectModule::new(builder);
        let layouts = Layouts::new(program.db(), &target);
        define_program(&mut module, &program, &layouts, CHECKED_SETTINGS, observer).unwrap();
        program
            .functions()
            .iter()
            .map(|f| f.symbol.clone())
            .collect()
    }

    #[test]
    fn an_observer_sees_each_function_and_then_the_entry_once_in_definition_order() {
        let mut recording = Recording::default();
        let symbols = define(
            "G(): int => 2;\nMain(): int { return G(); }\n",
            &mut recording,
        );
        let mut expected = Vec::new();
        for symbol in symbols.iter().chain([&MAIN.to_owned()]) {
            expected.push(format!("before {symbol}: true"));
            // The compiled code is there when the observer is told.
            expected.push(format!("after {symbol}: true"));
        }
        assert_eq!(recording.calls, expected);
        assert_eq!(symbols.len(), 2);
    }

    #[test]
    fn the_jit_observer_does_nothing() {
        let mut none = NoObserver;
        let symbols = define("Main(): int { return 3; }\n", &mut none);
        assert_eq!(symbols.len(), 1);
    }
}
