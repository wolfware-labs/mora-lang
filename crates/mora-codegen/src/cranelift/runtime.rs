//! What generated code reaches outside its own functions: the runtime's
//! entry points, and the read-only data a panic names its location and
//! message with.

use std::collections::HashMap;
use std::sync::Arc;

use cranelift_codegen::ir::Endianness;
use cranelift_codegen::ir::{
    ExternalName, FuncRef, Function, GlobalValue, GlobalValueData, Signature, Type,
    UserExternalName,
};
use cranelift_codegen::isa::CallConv;
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module};
use mora_span::{Db, LineIndex, SourceFile, Span, line_index};

use super::cranelift_error;
use super::function::export_signature;
use super::strings::{define_literal, long_literals};
use crate::Profile;
use crate::error::CodegenError;
use crate::layout::Layout;
use crate::program::{Function as ProgramFunction, Program};

/// The message of a division or remainder by zero.
pub(super) const DIVISION_BY_ZERO: &str = "division by zero";

/// A runtime entry point generated code calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuntimeFn {
    /// `mora_rt_panic`: stops with a message at a source location.
    Panic,
    /// `mora_rt_panic_overflow`: stops with an arithmetic overflow.
    PanicOverflow,
    /// `mora_rt_fmod`: `%` on `double`.
    Fmod,
    /// `mora_rt_fmodf`: `%` on `float`.
    Fmodf,
    /// `mora_rt_string_concat`: `a + b` on `string`.
    StringConcat,
    /// `mora_rt_string_eq`: `==` on `string`.
    StringEq,
}

impl RuntimeFn {
    /// Every entry point, in the order of [`RuntimeFn::index`].
    pub(crate) const ALL: &[RuntimeFn] = &[
        RuntimeFn::Panic,
        RuntimeFn::PanicOverflow,
        RuntimeFn::Fmod,
        RuntimeFn::Fmodf,
        RuntimeFn::StringConcat,
        RuntimeFn::StringEq,
    ];

    /// The position of the entry point in [`RuntimeFn::ALL`].
    pub(crate) fn index(self) -> usize {
        let known = Self::ALL.iter().position(|known| *known == self);
        known.unwrap_or_else(|| panic!("`{self:?}` is not a runtime entry point"))
    }

    /// The symbol the runtime defines.
    pub(crate) fn name(self) -> &'static str {
        match self {
            RuntimeFn::Panic => "mora_rt_panic",
            RuntimeFn::PanicOverflow => "mora_rt_panic_overflow",
            RuntimeFn::Fmod => "mora_rt_fmod",
            RuntimeFn::Fmodf => "mora_rt_fmodf",
            RuntimeFn::StringConcat => "mora_rt_string_concat",
            RuntimeFn::StringEq => "mora_rt_string_eq",
        }
    }

    /// The Cranelift signature, in the C convention `call_conv` of a target
    /// whose pointers have the type `pointer`: the signature of its export
    /// in the runtime's table ([`mora_rt::exports`]).
    ///
    /// # Panics
    ///
    /// With an internal error when the runtime does not export it.
    pub(crate) fn signature(self, pointer: Type, call_conv: CallConv) -> Signature {
        let exports = mora_rt::exports();
        let Some(export) = exports.iter().find(|export| export.name == self.name()) else {
            panic!("codegen: the runtime does not export `{}`", self.name());
        };
        export_signature(export, call_conv, pointer)
    }
}

/// A source file's path in read-only data, and its line starts.
struct FileData {
    path: DataId,
    path_len: usize,
    lines: LineIndex,
}

/// What a module holds for the runtime: the imports, and the data of every
/// file of the program.
pub(super) struct Runtime {
    functions: Vec<FuncId>,
    zero_message: DataId,
    files: HashMap<SourceFile, FileData>,
    // The object of each string literal longer than an inline string holds.
    strings: HashMap<Arc<str>, DataId>,
    big_endian: bool,
}

impl Runtime {
    /// Declares the imports and defines the data `program` needs in `module`.
    ///
    /// # Errors
    ///
    /// [`CodegenError::Cranelift`] when the module rejects a declaration.
    pub(super) fn define<M: Module>(
        module: &mut M,
        program: &Program<'_>,
    ) -> Result<Runtime, CodegenError> {
        let pointer = module.isa().pointer_type();
        let call_conv = module.isa().default_call_conv();
        let functions = RuntimeFn::ALL
            .iter()
            .map(|function| {
                module
                    .declare_function(
                        function.name(),
                        Linkage::Import,
                        &function.signature(pointer, call_conv),
                    )
                    .map_err(cranelift_error)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let zero_message = define_bytes(module, DIVISION_BY_ZERO.as_bytes())?;
        let mut files = HashMap::new();
        // In the order of the functions, so that the object does not depend
        // on the order a hash table iterates in.
        for function in program.functions() {
            let file = function.key.file;
            if files.contains_key(&file) {
                continue;
            }
            let path = file.path(program.db());
            let data = FileData {
                path: define_bytes(module, path.as_bytes())?,
                path_len: path.len(),
                lines: line_index(program.db(), file).clone(),
            };
            files.insert(file, data);
        }
        let big_endian = module.isa().endianness() == Endianness::Big;
        let mut strings = HashMap::new();
        // In the order the literals first appear in, as the files are.
        for text in long_literals(program) {
            let id = define_literal(module, &text, big_endian)?;
            strings.insert(text, id);
        }
        Ok(Runtime {
            functions,
            zero_message,
            files,
            strings,
            big_endian,
        })
    }

    /// What the lowering of `function`, which `func` holds, reaches. `calls`
    /// is the function each block of it calls.
    ///
    /// # Panics
    ///
    /// When `function` is not one of the functions of the program given to
    /// [`Runtime::define`].
    pub(super) fn env<'a, M: Module>(
        &'a self,
        module: &mut M,
        program: &Program<'a>,
        function: &ProgramFunction<'_>,
        func: &mut Function,
        profile: Profile,
        calls: Vec<Option<Call>>,
    ) -> Env<'a> {
        let file = &self.files[&function.key.file];
        let pic = module.isa().flags().is_pic();
        Env {
            profile,
            calls,
            functions: self
                .functions
                .iter()
                .map(|id| {
                    let reference = module.declare_func_in_func(*id, func);
                    // See `data_symbol` for what `colocated` asks of the linker.
                    func.dfg.ext_funcs[reference].colocated = pic;
                    reference
                })
                .collect(),
            zero_message: data_symbol(func, self.zero_message, pic),
            path: data_symbol(func, file.path, pic),
            path_len: file.path_len,
            strings: &self.strings,
            colocated: pic,
            big_endian: self.big_endian,
            file: function.key.file,
            lines: &file.lines,
            db: program.db(),
        }
    }
}

/// Defines `bytes` as anonymous read-only data of `module`.
fn define_bytes<M: Module>(module: &mut M, bytes: &[u8]) -> Result<DataId, CodegenError> {
    let id = module
        .declare_anonymous_data(false, false)
        .map_err(cranelift_error)?;
    let mut data = DataDescription::new();
    data.define(bytes.into());
    module.define_data(id, &data).map_err(cranelift_error)?;
    Ok(id)
}

/// The address of the data `id`, as a global value of `func`.
///
/// Position-independent code, which objects for ELF and Mach-O hold, reaches
/// it as a colocated symbol: the linker resolves the reference, through a
/// stub when the target is far. Other code, which is the JIT's and COFF's
/// (the linker applies base relocations to an absolute address there), asks
/// for an absolute address: Cranelift's position-independent sequences on Arm
/// use relocations that its object writer has for ELF and Mach-O only. The
/// same holds for a call of the runtime, `colocated` on its import.
pub(super) fn data_symbol(func: &mut Function, id: DataId, colocated: bool) -> GlobalValue {
    // The namespace of data (cranelift-module).
    let name = func.declare_imported_user_function(UserExternalName::new(1, id.as_u32()));
    func.create_global_value(GlobalValueData::Symbol {
        name: ExternalName::user(name),
        offset: 0.into(),
        colocated,
        tls: false,
    })
}

/// A function a call terminator reaches.
pub(super) struct Call {
    /// The function, declared in the caller.
    pub(super) func: FuncRef,
    /// The layout of its result, which says how the result comes back even
    /// when the call drops it.
    pub(super) result: Layout,
    /// Whether the call passes its place first: the file, its length, the
    /// line and the column, as a `@NoReturn` import of `mora_rt` takes them
    /// (§13.7).
    pub(super) site: bool,
}

/// What the lowering of one function reaches.
pub(super) struct Env<'a> {
    /// How the code is generated.
    pub(super) profile: Profile,
    /// The function each block calls, `None` for a block that ends in no
    /// call, or calls a function of the standard library or one outside the
    /// program.
    pub(super) calls: Vec<Option<Call>>,
    /// The runtime entry points, in the order of [`RuntimeFn::ALL`].
    pub(super) functions: Vec<FuncRef>,
    /// The bytes of [`DIVISION_BY_ZERO`].
    pub(super) zero_message: GlobalValue,
    /// The bytes of the file's path.
    pub(super) path: GlobalValue,
    /// The length of the file's path.
    pub(super) path_len: usize,
    /// The object of each string literal that does not fit in a string
    /// value, by its text.
    pub(super) strings: &'a HashMap<Arc<str>, DataId>,
    /// Whether the data symbols of the module are colocated (see
    /// [`data_symbol`]).
    pub(super) colocated: bool,
    /// Whether the target stores a multi-byte integer with its most
    /// significant byte first.
    pub(super) big_endian: bool,
    /// The file the function is in.
    pub(super) file: SourceFile,
    /// The line starts of the file.
    pub(super) lines: &'a LineIndex,
    /// The database of the file.
    pub(super) db: &'a dyn Db,
}

impl Env<'_> {
    /// The import of `function`.
    pub(super) fn function(&self, function: RuntimeFn) -> FuncRef {
        self.functions[function.index()]
    }

    /// The line and column, counting from 1, where `span` starts; `None`
    /// when it starts outside the file.
    pub(super) fn location(&self, span: Span) -> Option<(u32, u32)> {
        let start = usize::from(span.range.start());
        mora_diag::line_column(self.file.text(self.db), self.lines, start)
    }
}

#[cfg(test)]
mod tests {
    use cranelift_codegen::ir::{AbiParam, types};

    use super::*;

    #[test]
    fn the_data_of_each_file_is_defined_in_function_order() {
        use cranelift_jit::JITModule;
        use mora_hir::test_support::{TestDb, app};
        use mora_target::Target;

        use crate::cranelift::{isa, jit_builder};
        let text = [
            (
                "src/Program.mr",
                "Main(): int { return F() + G(); }\nG(): int => 2;\n",
            ),
            ("src/Lib.mr", "F(): int => 1;\n"),
            ("src/Other.mr", "H(): int => 3;\n"),
        ];
        // A hash table iterates in another order each time it is made.
        for _ in 0..20 {
            let db = TestDb::default();
            let project = app(&db, &text);
            let program = Program::collect(&db, project).unwrap();
            let target = Target::host().unwrap();
            let mut module =
                JITModule::new(jit_builder(isa(&target, Profile::Debug, false).unwrap()));
            let runtime = Runtime::define(&mut module, &program).unwrap();
            let mut seen: Vec<SourceFile> = Vec::new();
            for function in program.functions() {
                if !seen.contains(&function.key.file) {
                    seen.push(function.key.file);
                }
            }
            let ids: Vec<u32> = seen
                .iter()
                .map(|file| runtime.files[file].path.as_u32())
                .collect();
            // After the runtime's message, one object per file, in order.
            // Nothing calls `H`, so `Other.mr` has no function in the
            // program and no object.
            let first = runtime.zero_message.as_u32() + 1;
            assert_eq!(seen.len(), 2);
            assert!(
                program
                    .functions()
                    .iter()
                    .all(|function| function.key.file.path(&db) != "src/Other.mr")
            );
            assert_eq!(ids, [first, first + 1]);
        }
    }

    #[test]
    fn the_index_is_the_position() {
        for (index, function) in RuntimeFn::ALL.iter().enumerate() {
            assert_eq!(function.index(), index);
        }
    }

    /// The runtime's exports, by name.
    fn exports() -> HashMap<&'static str, mora_rt::Export> {
        mora_rt::exports()
            .into_iter()
            .map(|export| (export.name, export))
            .collect()
    }

    /// Every function of the embedded standard library that imports one of
    /// the runtime's exports (§13.9), whether a program reaches it or not.
    fn std_runtime_imports(db: &mora_hir::test_support::TestDb) -> Vec<mora_hir::ItemId> {
        let std = db.embedded_std();
        let mut imports = Vec::new();
        for &file in std.files(db) {
            for (item, declared) in mora_hir::item_tree(db, file).items() {
                let library = declared.import.as_ref().map(|import| import.lib.as_str());
                if declared.is_extern && library == Some(super::super::RUNTIME_LIBRARY) {
                    imports.push(mora_hir::ItemId {
                        project: std,
                        file,
                        item,
                    });
                }
            }
        }
        imports
    }

    #[test]
    fn std_declares_each_runtime_import_as_the_runtime_exports_it() {
        use mora_hir::test_support::TestDb;
        use mora_target::Target;

        let db = TestDb::default();
        let target = Target::host().unwrap();
        let layouts = crate::layout::Layouts::new(&db, &target);
        let (pointer, call_conv) = (types::I64, CallConv::SystemV);
        let exports = exports();
        let imports = std_runtime_imports(&db);
        assert!(!imports.is_empty());
        let mut wrong = Vec::new();
        for item in imports {
            let declared = mora_hir::item_tree(&db, item.file).item(item.item);
            let name = &declared.import.as_ref().unwrap().name;
            let Some(export) = exports.get(name.as_str()) else {
                wrong.push(format!("`{name}`: the runtime exports no such function"));
                continue;
            };
            // As `declare_imports` declares it.
            let imported = super::super::import_abi(&db, item, &layouts, call_conv, pointer);
            let exported = export_signature(export, call_conv, pointer);
            if imported.signature != exported {
                wrong.push(format!(
                    "`{name}`: Std declares {}, the runtime exports {exported}",
                    imported.signature
                ));
            }
            let never = export.returns == mora_rt::AbiReturn::Never;
            if declared.no_return != never {
                wrong.push(format!(
                    "`{name}`: `@NoReturn` is {}, the export returns {:?}",
                    declared.no_return, export.returns
                ));
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    }

    #[test]
    fn every_runtime_function_is_exported() {
        let exports = exports();
        for &function in RuntimeFn::ALL {
            assert!(exports.contains_key(function.name()), "{function:?}");
        }
    }

    /// The name of each `#[no_mangle]` function named `mora_rt_*` in the
    /// sources under `dir`.
    fn no_mangle_exports(dir: &std::path::Path, names: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                no_mangle_exports(&path, names);
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let mut lines = text.lines();
            while let Some(line) = lines.next() {
                if !line.contains("no_mangle") {
                    continue;
                }
                // The first line after the attribute that declares a function.
                let Some(declaration) = lines.find(|line| line.contains("fn ")) else {
                    panic!("{}: no function after `no_mangle`", path.display());
                };
                let after = &declaration[declaration.find("fn ").unwrap() + 3..];
                let name: String = after
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if name.starts_with("mora_rt_") {
                    names.push(name);
                }
            }
        }
    }

    #[test]
    fn the_export_table_holds_every_no_mangle_runtime_function() {
        // The runtime crates sit next to this one.
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut defined = Vec::new();
        for runtime in ["mora-rt", "mora-rt-core"] {
            no_mangle_exports(&crates.join(runtime).join("src"), &mut defined);
        }
        defined.sort_unstable();
        let mut listed: Vec<String> = mora_rt::exports()
            .iter()
            .map(|export| export.name.to_owned())
            .collect();
        listed.sort_unstable();
        assert!(defined.contains(&"mora_rt_alloc".to_owned()), "{defined:?}");
        assert_eq!(defined, listed);
    }

    #[test]
    fn every_export_has_a_caller_or_the_milestone_it_waits_for() {
        let db = mora_hir::test_support::TestDb::default();
        let mut called: Vec<String> = std_runtime_imports(&db)
            .into_iter()
            .map(|item| {
                let declared = mora_hir::item_tree(&db, item.file).item(item.item);
                declared.import.as_ref().unwrap().name.clone()
            })
            .collect();
        called.extend(
            RuntimeFn::ALL
                .iter()
                .map(|function| function.name().to_owned()),
        );
        // An export kept for a milestone has no caller yet, and one with a
        // caller is kept for nothing.
        let wrong: Vec<(&str, Option<(u8, u8)>)> = mora_rt::exports()
            .iter()
            .filter(|export| {
                called.iter().any(|name| name == export.name) == export.kept_for.is_some()
            })
            .map(|export| (export.name, export.kept_for))
            .collect();
        assert_eq!(wrong, Vec::new());
    }

    #[test]
    fn every_milestone_an_export_is_kept_for_is_a_deliverable_of_the_roadmap() {
        // The runtime cannot depend on mora-hir, so its milestones are plain
        // pairs, checked here as the lowering's are in mora-mir.
        let roadmap = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ROADMAP.md");
        let deliverables =
            mora_test_support::roadmap_ids(&std::fs::read_to_string(roadmap).unwrap());
        let missing: Vec<String> = mora_rt::exports()
            .iter()
            .filter_map(|export| {
                let (phase, number) = export.kept_for?;
                let milestone = mora_hir::Milestone::new(phase, number).to_string();
                if deliverables.contains(&milestone) {
                    None
                } else {
                    Some(format!("{}: {milestone}", export.name))
                }
            })
            .collect();
        assert_eq!(missing, Vec::<String>::new());
    }

    #[test]
    fn an_export_signature_extends_as_the_c_convention_expects() {
        use cranelift_codegen::ir::ArgumentExtension;

        let exports = exports();
        let signature = |name: &str, pointer: Type| {
            export_signature(&exports[name], CallConv::SystemV, pointer)
        };
        let param = |ty: Type, extension: ArgumentExtension| AbiParam {
            extension,
            ..AbiParam::new(ty)
        };
        let none = ArgumentExtension::None;
        // A pointer and a `usize` are as wide as a pointer, and a 32-bit
        // integer, signed or not, is sign-extended; a panic returns nothing.
        let panic = signature("mora_rt_panic", types::I64);
        let (p, n) = (
            param(types::I64, none),
            param(types::I32, ArgumentExtension::Sext),
        );
        assert_eq!(panic.params, [p, p, n, n, p, p]);
        assert_eq!(panic.returns, []);
        let narrow = signature("mora_rt_panic", types::I32);
        assert_eq!(narrow.params[0].value_type, types::I32);
        // A `bool` result is zero-extended.
        let equal = signature("mora_rt_string_eq", types::I64);
        assert_eq!(equal.returns, [param(types::I8, ArgumentExtension::Uext)]);
        // An `isize` is as wide as a pointer, and floats pass as themselves.
        let begin = signature("mora_rt_format_begin", types::I64);
        assert_eq!(begin.params, [p]);
        assert_eq!(begin.returns, [p]);
        let fmodf = signature("mora_rt_fmodf", types::I64);
        assert_eq!(fmodf.params, [param(types::F32, none); 2]);
        assert_eq!(fmodf.returns, [param(types::F32, none)]);
        let fmod = signature("mora_rt_fmod", types::I64);
        assert_eq!(fmod.returns, [param(types::F64, none)]);
        let long = signature("mora_rt_format_i64", types::I64);
        assert_eq!(long.params[1], param(types::I64, none));
    }
}
