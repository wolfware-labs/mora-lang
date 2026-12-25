//! What generated code reaches outside its own functions: the runtime's
//! entry points, and the read-only data a panic names its location and
//! message with.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::Endianness;
use cranelift_codegen::ir::{
    ExternalName, FuncRef, Function, GlobalValue, GlobalValueData, Signature, Type,
    UserExternalName,
};
use cranelift_codegen::isa::CallConv;
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module};
use mora_span::{Db, FileId, Project, SourceFile, Span, line_index};

use super::constants::{Constants, Strings, constant_data, literals};
use super::cranelift_error;
use super::function::export_signature;
use super::strings::define_literal;
use crate::Settings;
use crate::error::CodegenError;
use crate::layout::{Layout, Layouts};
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
        let (exports, name) = (mora_rt::exports(), self.name());
        let export = exports.iter().find(|export| export.name == name);
        // `every_runtime_function_is_exported` checks that each one is.
        let export = export.unwrap_or_else(|| panic!("codegen: the runtime lacks `{name}`"));
        export_signature(export, call_conv, pointer)
    }
}

/// A source file's path in read-only data.
struct FileData {
    path: DataId,
    path_len: usize,
}

/// The source files of the projects of a program, by id: what a span's file
/// id says, found again as the file whose text and line starts the span's
/// range is read in.
pub(super) struct Files {
    by_id: HashMap<FileId, SourceFile>,
    /// The files of the standard library, named apart in the output.
    std: HashSet<SourceFile>,
}

impl Files {
    /// The files of `projects`.
    pub(super) fn of(db: &dyn Db, projects: impl IntoIterator<Item = Project>) -> Self {
        let mut by_id = HashMap::new();
        let mut std = HashSet::new();
        for project in projects {
            for file in project.files(db) {
                by_id.insert(file.id(db), *file);
                if project.is_std(db) {
                    std.insert(*file);
                }
            }
        }
        Self { by_id, std }
    }

    /// The files of the projects `program` has functions of.
    pub(super) fn for_program(program: &Program<'_>) -> Self {
        let mut projects: Vec<Project> = Vec::new();
        for function in program.functions() {
            if !projects.contains(&function.key.project) {
                projects.push(function.key.project);
            }
        }
        Self::of(program.db(), projects)
    }

    /// The name of `file` in the debug information and in a panic's place:
    /// its path in its project, `src/Program.mr`, and for a file of the
    /// standard library `<std>/` before it, a prefix no project's path can
    /// have, so a library file and a project file of one path stay two files.
    pub(super) fn name(&self, db: &dyn Db, file: SourceFile) -> String {
        let path = file.path(db);
        if self.std.contains(&file) {
            format!("<std>/{path}")
        } else {
            path.to_owned()
        }
    }

    /// The file `span` is in and the line and column, counting from 1, where
    /// it starts; `None` when the file is not one of the program's or the
    /// span starts outside it.
    ///
    /// Code starts before the end of the file, at offset 4294967294 at
    /// most (§3.1). Neither number can exceed the offset plus one. Only
    /// a span at the end of the largest file can need the clamp to
    /// 4294967295 for the runtime and debug information.
    pub(super) fn location(&self, db: &dyn Db, span: Span) -> Option<(SourceFile, u32, u32)> {
        let file = *self.by_id.get(&span.file)?;
        let start = usize::from(span.range.start());
        let (line, column) = mora_diag::line_column(file.text(db), line_index(db, file), start)?;
        Some((
            file,
            u32::try_from(line).unwrap_or(u32::MAX),
            u32::try_from(column).unwrap_or(u32::MAX),
        ))
    }
}

/// What a module holds for the runtime: the imports, and the data of every
/// file of the program.
pub(super) struct Runtime<'f> {
    functions: Vec<FuncId>,
    zero_message: DataId,
    files: HashMap<SourceFile, FileData>,
    /// The files of the program, built once by the caller.
    all_files: &'f Files,
    // The object of each string literal longer than an inline string holds.
    strings: Strings<'f>,
    constants: Constants,
    big_endian: bool,
}

impl<'f> Runtime<'f> {
    /// Declares the imports and defines the data `program` needs in `module`.
    ///
    /// # Errors
    ///
    /// [`CodegenError::Cranelift`] when the module rejects a declaration.
    pub(super) fn define<M: Module>(
        module: &mut M,
        program: &Program<'f>,
        all_files: &'f Files,
        layouts: &Layouts<'_>,
    ) -> Result<Runtime<'f>, CodegenError> {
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
            let path = all_files.name(program.db(), file);
            let data = FileData {
                path: define_bytes(module, path.as_bytes())?,
                path_len: path.len(),
            };
            files.insert(file, data);
        }
        let big_endian = module.isa().endianness() == Endianness::Big;
        let literals = literals(program);
        let mut objects = Vec::with_capacity(literals.strings.len());
        for text in literals.strings {
            objects.push(define_literal(module, text, big_endian)?);
        }
        let strings = literals
            .aliases
            .into_iter()
            .map(|(address, index)| (address, objects[index]))
            .collect();
        let constants = constant_data(module, layouts, &literals.aggregates, &strings, big_endian)?;
        Ok(Runtime {
            constants,
            functions,
            zero_message,
            files,
            all_files,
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
        settings: Settings,
        calls: Vec<Option<Call>>,
    ) -> Env<'a> {
        let file = &self.files[&function.key.file];
        let pic = module.isa().flags().is_pic();
        Env {
            settings,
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
            constants: &self.constants,
            colocated: pic,
            big_endian: self.big_endian,
            file: function.key.file,
            files: self.all_files,
            db: program.db(),
        }
    }

    /// The file `span` is in, and its line and column; see
    /// [`Files::location`].
    pub(super) fn source_location(
        &self,
        db: &dyn Db,
        span: Span,
    ) -> Option<(SourceFile, u32, u32)> {
        self.all_files.location(db, span)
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
    pub(super) settings: Settings,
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
    /// value, by its text's address.
    pub(super) strings: &'a Strings<'a>,
    /// The read-only data of each aggregate constant and default.
    pub(super) constants: &'a Constants,
    /// Whether the data symbols of the module are colocated (see
    /// [`data_symbol`]).
    pub(super) colocated: bool,
    /// Whether the target stores a multi-byte integer with its most
    /// significant byte first.
    pub(super) big_endian: bool,
    /// The file the function is in.
    pub(super) file: SourceFile,
    /// The files of the program, which a place is read in.
    pub(super) files: &'a Files,
    /// The database of the file.
    pub(super) db: &'a dyn Db,
}

impl Env<'_> {
    /// The import of `function`.
    pub(super) fn function(&self, function: RuntimeFn) -> FuncRef {
        self.functions[function.index()]
    }

    /// The file `span` is in, and the line and column, counting from 1,
    /// where it starts; `None` when it starts outside its file.
    pub(super) fn source_location(&self, span: Span) -> Option<(SourceFile, u32, u32)> {
        self.files.location(self.db, span)
    }
}

#[cfg(test)]
mod tests {
    use cranelift_codegen::ir::{AbiParam, types};
    use mora_hir::test_support::TestDb;
    use mora_target::Target;

    use super::*;
    use crate::program::ExternFunction;
    use crate::test_util::{CHECKED_SETTINGS, x86_64};

    #[test]
    fn the_data_of_each_file_is_defined_in_function_order() {
        use cranelift_jit::JITModule;
        use mora_hir::test_support::app;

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
            let program = Program::collect(&db, project, &crate::MirSource).unwrap();
            let target = Target::host().unwrap();
            let mut module =
                JITModule::new(jit_builder(isa(&target, CHECKED_SETTINGS, false).unwrap()));
            let files = Files::for_program(&program);
            let runtime =
                Runtime::define(&mut module, &program, &files, &Layouts::new(&db, &target))
                    .unwrap();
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
    fn a_source_location_is_read_in_the_file_the_span_names() {
        use cranelift_jit::JITModule;
        use mora_hir::test_support::{app, file_named};
        use mora_span::TextRange;

        use crate::cranelift::{isa, jit_builder};
        let db = TestDb::default();
        let project = app(
            &db,
            &[
                ("src/Program.mr", "Main(): int { return F(); }\n"),
                ("src/Lib.mr", "\n\nF(): int => 1;\n"),
            ],
        );
        let program = Program::collect(&db, project, &crate::MirSource).unwrap();
        let target = Target::host().unwrap();
        let mut module =
            JITModule::new(jit_builder(isa(&target, CHECKED_SETTINGS, false).unwrap()));
        let files = Files::for_program(&program);
        let runtime =
            Runtime::define(&mut module, &program, &files, &Layouts::new(&db, &target)).unwrap();
        let (main, lib) = (
            file_named(&db, project, "src/Program.mr"),
            file_named(&db, project, "src/Lib.mr"),
        );
        let at = |file: SourceFile, offset: u32| {
            Span::new(file.id(&db), TextRange::empty(offset.into()))
        };
        // `F` starts the third line of `Lib.mr`, at its second byte.
        assert_eq!(runtime.source_location(&db, at(lib, 2)), Some((lib, 3, 1)));
        assert_eq!(runtime.source_location(&db, at(lib, 5)), Some((lib, 3, 4)));
        assert_eq!(
            runtime.source_location(&db, at(main, 7)),
            Some((main, 1, 8))
        );
        // Past the end of the file, and in a file the program's project does
        // not hold.
        assert_eq!(runtime.source_location(&db, at(lib, 1000)), None);
        let stray = db.file("src/Stray.mr", "x\n");
        assert_eq!(runtime.source_location(&db, at(stray, 0)), None);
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
    fn std_runtime_imports(db: &TestDb) -> Vec<ExternFunction<'_>> {
        let std = db.embedded_std();
        let mut imports = Vec::new();
        for &file in std.files(db) {
            for (item, declared) in mora_hir::item_tree(db, file).items() {
                let Some(import) = &declared.import else {
                    continue;
                };
                if declared.is_extern && import.lib == super::super::RUNTIME_LIBRARY {
                    let item = mora_hir::ItemId {
                        project: std,
                        file,
                        item,
                    };
                    imports.push(ExternFunction {
                        item,
                        name: import.name.clone(),
                        function: mora_hir::signature(db, item).as_function().unwrap(),
                    });
                }
            }
        }
        imports
    }

    /// The layouts of the 32-bit target `tests/targets/test32.toml`.
    fn layouts_32(db: &TestDb) -> Layouts<'_> {
        let path = mora_test_support::repo_root().join("tests/targets/test32.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        Layouts::new(db, &Target::parse(&text).unwrap())
    }

    /// How each runtime import of Std, `imports`, differs from its export in
    /// `exports` on a target of `layouts` whose pointers have the type
    /// `pointer`: an import of a function the runtime does not export, a C
    /// signature that differs, or `@NoReturn` on one side only.
    fn import_mismatches(
        db: &TestDb,
        imports: &[ExternFunction<'_>],
        exports: &HashMap<&str, mora_rt::Export>,
        layouts: &Layouts<'_>,
        pointer: Type,
    ) -> Vec<String> {
        let call_conv = CallConv::SystemV;
        let mut wrong = Vec::new();
        for import in imports {
            let name = &import.name;
            let Some(export) = exports.get(name.as_str()) else {
                wrong.push(format!("`{name}`: the runtime exports no such function"));
                continue;
            };
            // As `declare_imports` declares it.
            let imported = super::super::import_abi(db, import, layouts, call_conv, pointer);
            let exported = export_signature(export, call_conv, pointer);
            if imported.signature != exported {
                wrong.push(format!(
                    "`{name}`: Std declares {}, the runtime exports {exported}",
                    imported.signature
                ));
            }
            let never = export.returns == mora_rt::AbiReturn::Never;
            if import.function.no_return != never {
                wrong.push(format!(
                    "`{name}`: `@NoReturn` is {}, the export returns {:?}",
                    import.function.no_return, export.returns
                ));
            }
        }
        wrong
    }

    #[test]
    fn std_declares_each_runtime_import_as_the_runtime_exports_it() {
        let db = TestDb::default();
        let exports = exports();
        let imports = std_runtime_imports(&db);
        assert!(!imports.is_empty());
        // On a 64-bit target a `long` and an `nint` cross alike, as do an
        // `i64` and an `isize`; on a 32-bit one they differ.
        let widths = [
            (Layouts::new(&db, &x86_64()), types::I64),
            (layouts_32(&db), types::I32),
        ];
        for (layouts, pointer) in widths {
            let wrong = import_mismatches(&db, &imports, &exports, &layouts, pointer);
            assert_eq!(wrong, Vec::<String>::new(), "{pointer}");
        }
    }

    #[test]
    fn a_pointer_sized_parameter_exported_as_a_64_bit_integer_differs_on_32_bits() {
        let db = TestDb::default();
        let imports = std_runtime_imports(&db);
        let mut exports = exports();
        // Std passes the handle as an `nint`.
        const HANDLE_AS_I64: &[mora_rt::AbiKind] = &[
            mora_rt::AbiKind::Int {
                bytes: 8,
                signed: true,
            },
            mora_rt::AbiKind::Int {
                bytes: 4,
                signed: true,
            },
        ];
        exports.get_mut("mora_rt_format_print").unwrap().params = HANDLE_AS_I64;
        let wide = Layouts::new(&db, &x86_64());
        let wrong = import_mismatches(&db, &imports, &exports, &wide, types::I64);
        assert_eq!(wrong, Vec::<String>::new());
        let narrow = layouts_32(&db);
        assert_eq!(
            import_mismatches(&db, &imports, &exports, &narrow, types::I32),
            [
                "`mora_rt_format_print`: Std declares (i32 sext, i32 sext) system_v, \
                 the runtime exports (i64, i32 sext) system_v"
            ]
        );
    }

    #[test]
    fn a_runtime_import_with_no_export_or_another_end_is_named() {
        let db = TestDb::default();
        let imports = std_runtime_imports(&db);
        let mut exports = exports();
        exports.remove("mora_rt_string_length");
        exports.get_mut("mora_rt_format_end").unwrap().returns = mora_rt::AbiReturn::Never;
        let layouts = Layouts::new(&db, &x86_64());
        let mut wrong = import_mismatches(&db, &imports, &exports, &layouts, types::I64);
        wrong.sort_unstable();
        assert_eq!(
            wrong,
            [
                "`mora_rt_format_end`: `@NoReturn` is false, the export returns Never",
                "`mora_rt_string_length`: the runtime exports no such function",
            ]
        );
    }

    #[test]
    fn every_runtime_function_is_exported() {
        let exports = exports();
        for &function in RuntimeFn::ALL {
            assert!(exports.contains_key(function.name()), "{function:?}");
        }
    }

    #[test]
    fn every_export_has_a_caller_or_the_milestone_it_waits_for() {
        let db = TestDb::default();
        let mut called: Vec<String> = std_runtime_imports(&db)
            .into_iter()
            .map(|import| import.name)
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

    /// Each export of `exports` kept for a milestone that `deliverables`
    /// does not list, as `<name>: <milestone>`. The runtime cannot depend on
    /// mora-hir, so its milestones are plain pairs, checked here as the
    /// lowering's are in mora-mir.
    fn milestones_off_the_roadmap(
        exports: &[mora_rt::Export],
        deliverables: &[String],
    ) -> Vec<String> {
        exports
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
            .collect()
    }

    #[test]
    fn every_milestone_an_export_is_kept_for_is_a_deliverable_of_the_roadmap() {
        let deliverables = mora_test_support::workspace_roadmap_ids();
        let missing = milestones_off_the_roadmap(&mora_rt::exports(), &deliverables);
        assert_eq!(missing, Vec::<String>::new());
    }

    #[test]
    fn an_export_kept_for_a_milestone_off_the_roadmap_is_named() {
        // `mora_rt_alloc` waits for M2.3, the console exports for M5.8.
        let missing = milestones_off_the_roadmap(&mora_rt::exports(), &["M5.8".to_owned()]);
        assert_eq!(missing, ["mora_rt_alloc: M2.3"]);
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
